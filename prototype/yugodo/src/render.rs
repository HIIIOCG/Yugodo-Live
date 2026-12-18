//! wgpu renderer: offscreen images and window frames from the same code.
//!
//! The scene is always drawn into a 4x MSAA colour target and resolved into a
//! single-sample texture. An offscreen render copies that texture back to
//! memory; a window frame copies it onto the window's surface with one
//! full-screen pass ([`Presenter`]). Both paths therefore produce the same
//! pixels, and nothing here depends on a particular windowing library or
//! operating system.
//!
//! Draw order: opaque and cut-out (MASK) materials first with depth writes,
//! then blended materials sorted by render queue and, within a queue, back to
//! front. Colour textures and the render target are sRGB, so sampling,
//! shading and blending happen in linear space and the bytes that come back
//! are sRGB-encoded.

use crate::Res;
use crate::camera::{self, Subject, View};
use crate::light::Lighting;
use crate::model::{Model, SamplerDesc, Vertex};
use crate::vrm::AlphaMode;
use bytemuck::{Pod, Zeroable};
use glam::{Mat4, Vec3};
use std::collections::HashMap;
use std::ops::Range;
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use wgpu::util::DeviceExt;

/// Scenes with physically based shading (see that file).
#[path = "scene_pbr.rs"]
pub mod scene_pbr;
#[path = "crowd.rs"]
pub mod crowd;
/// Street traffic outside the room (see that file).
#[path = "traffic.rs"]
pub mod traffic;
/// Screen-space ambient occlusion and bounced light (see that file).
#[path = "screen_gi.rs"]
mod screen_gi;
/// Moving props with their own baked AO field, at most.
pub use screen_gi::AO_MOVERS;
/// The baked irradiance volume of the feature props (see that file).
#[path = "gi_volume.rs"]
pub mod gi_volume;
/// Reflections of glossy props: room probe and screen-space (see that file).
#[path = "reflection.rs"]
pub mod reflection;
/// The optional deferred renderer: G-buffer, motion vectors, half-res ray
/// tracing with a denoiser, TAA and temporal upscaling (see that file).
#[path = "deferred.rs"]
pub mod deferred;

pub const SAMPLE_COUNT: u32 = 4;
pub const MAX_IMAGE_SIZE: u32 = 4096;
/// The finished picture (after post-processing): what is read back and
/// copied to the window.
const COLOR_FORMAT: wgpu::TextureFormat = wgpu::TextureFormat::Rgba8UnormSrgb;
/// The scene itself is drawn in linear HDR; `fx` turns it into the picture.
const SCENE_FORMAT: wgpu::TextureFormat = fx::HDR_FORMAT;
/// Part ID colour and character mask, for the post-processing style.
const PART_FORMAT: wgpu::TextureFormat = wgpu::TextureFormat::Rgba8Unorm;
/// View distance in metres, for the post-processing style.
const DISTANCE_FORMAT: wgpu::TextureFormat = wgpu::TextureFormat::R16Float;
/// View distance written where nothing is drawn.
const FAR_DISTANCE: f64 = 1.0e4;

/// Post-processing settings that leave the picture as it was before
/// post-processing existed: no tone curve, no bloom, no FXAA, no style.
pub fn plain_fx() -> fx::Settings {
    let mut settings = fx::Settings::default();
    settings.set("tonemap", 0.0);
    // Nor screen-space ambient occlusion and bounced light.
    settings.ssao = false;
    settings.gi = false;
    // Nor the lamps' glow, halos and light cones.
    settings.glow = false;
    settings.lamp_effects = false;
    // Nor reflections (room probe, screen-space).
    settings.reflections = false;
    settings.ssr = false;
    // Nor the props' ray tracing (rt_props.rs).
    settings.rt_shadows = false;
    settings.rt_reflections = false;
    // Nor the ray-traced bounced light (rt_gi.rs).
    settings.rt_gi = false;
    // Nor a camera's automatic exposure and white balance (fx::grade).
    settings.auto_grade_off();
    settings
}

/// The window's baseline (what a workspace's `fx` values are stored against):
/// the quality card's own defaults, so occlusion, bounced light, reflections,
/// ray tracing, glow and the neutral tone curve are on unless switched off.
/// Single pictures and tests keep [`plain_fx`].
pub fn window_fx() -> fx::Settings {
    fx::Settings::default()
}

/// A distinct colour per mesh node for the style's part boundaries. Yugo's
/// Blender setup uses Cryptomatte *Object* IDs, one per object; one per
/// material would split a VRoid face into skin, eye white, iris, lashes and
/// brows, and the separated rim would light up the eye sockets.
fn part_color(node: usize) -> [f32; 4] {
    let hue = (node as f32 * 0.618_034).fract();
    let channel = |offset: f32| {
        let x = ((hue + offset).fract() * 6.0 - 3.0).abs() - 1.0;
        x.clamp(0.0, 1.0) * 0.8 + 0.1
    };
    [channel(0.0), channel(1.0 / 3.0), channel(2.0 / 3.0), 1.0]
}
const DEPTH_FORMAT: wgpu::TextureFormat = wgpu::TextureFormat::Depth32Float;
/// Base colour and shade textures hold sRGB colour data.
const TEXTURE_FORMAT: wgpu::TextureFormat = wgpu::TextureFormat::Rgba8UnormSrgb;
/// Default background, sRGB.
pub const DEFAULT_BACKGROUND: [u8; 3] = [0x26, 0x2a, 0x33];
/// Texture memory (RGBA8 with mipmaps) one model may use on the GPU. Thirty
/// 4096 px textures fit; a file that asks for more gets placeholders.
const MAX_TEXTURE_BYTES: u64 = 3 << 30;
/// Images decoded concurrently, which bounds the decoded pixels held in RAM.
const DECODE_BATCH: usize = 8;


#[repr(C)]
#[derive(Clone, Copy, Pod, Zeroable)]
struct GlobalsUniform {
    view_proj: [f32; 16],
    light_dir: [f32; 4],
    light_color: [f32; 4],
    eye: [f32; 4],
    /// The main light's view of the characters (their shadow map).
    light_view_proj: [f32; 16],
    /// The main light's view of the city (the static map).
    city_view_proj: [f32; 16],
    /// Render debug view (`debug` in shader.wgsl): view, depth range,
    /// 2^exposure, the crowd's full-detail distance.
    debug: [f32; 4],
}

/// How the main light's shadows are made.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum ShadowMode {
    /// No shadows.
    Off,
    /// Shadow maps: a static one for the scene, redrawn only when the light
    /// or the scene changes, and a dynamic one for the characters.
    #[default]
    Map,
}

impl ShadowMode {
    /// The default, or  (until the quality card has
    /// the choice).
    fn from_env() -> ShadowMode {
        match std::env::var("YUGODO_SHADOWS").as_deref() {
            Ok("off" | "0") => ShadowMode::Off,
            _ => ShadowMode::default(),
        }
    }
}

/// Lamps of feature props live at once (the weakest beyond are dropped).
pub const MAX_LAMPS: usize = 32;

// Lamp shadows, halos and light cones (see lamp_fx.rs).
#[path = "lamp_fx.rs"]
mod lamp_fx;
pub use lamp_fx::{Halo, Lamp, MAX_SHADOW_LAMPS};

// Sky, distance haze and light shafts over the city (see atmosphere.rs).
#[path = "atmosphere.rs"]
mod atmosphere;
#[path = "stage.rs"]
pub mod stage;

// Ray-traced sunlight on the feature props (see rt_props.rs).
#[path = "rt_props.rs"]
pub mod rt_props;
#[path = "rt_gi.rs"]
mod rt_gi;
// Body parts for contact occlusion (screen_gi.rs).
pub use screen_gi::{Capsule, MAX_CAPSULES};

#[repr(C)]
#[derive(Clone, Copy, Pod, Zeroable)]
struct DrawUniform {
    base_color: [f32; 4],
    shade_color: [f32; 4],
    uv_row0: [f32; 4],
    uv_row1: [f32; 4],
    params: [f32; 4],
    joint_offset: u32,
    alpha_mode: u32,
    /// Index of the draw's stream in the active-morph table; `NO_MORPH` when
    /// the stream has no morph targets.
    morph_slot: u32,
    vertex_count: u32,
    /// First delta (in `vec4`s) of the stream's targets in the delta buffer.
    morph_base: u32,
    /// 1: fs_main adds `emissive` (non-character uploads: feature props).
    emissive_mtoon: u32,
    pad: [u32; 2],
    part: [f32; 4],
    /// "PBR 寫實": metallic, roughness, normal scale, occlusion strength.
    pbr: [f32; 4],
    emissive: [f32; 4],
    /// Which PBR textures exist: metallic-roughness, normal, occlusion, emissive.
    has: [f32; 4],
    /// x: first vec4 of this draw's stream's per-vertex occlusion in the
    /// delta buffer (vertex_ao.rs), y: 1 when it has one.
    ao: [u32; 4],
}

/// Per model: which character it is and how it is shaded (`Character` in
/// shader.wgsl).
#[repr(C)]
#[derive(Clone, Copy, Pod, Zeroable, PartialEq, Debug)]
struct CharacterUniform {
    a: [f32; 4],
    b: [f32; 4],
    c: [f32; 3],
    palette_stride: u32,
    d: [f32; 4],
    /// MToon lit by the scene (`mtoon_scene` in shader.wgsl): x on, y
    /// environment fill, z shade from the environment, w minimum fill.
    e: [f32; 4],
    /// x key light mode, y environment rim, z highlight limit, w exposure.
    f: [f32; 4],
    /// Scene-lit MToon: where the character's one light / shade direction
    /// is worked out (xyz world metres, about chest height; w 1 when set).
    g: [f32; 4],
    /// Scene-lit MToon: x how much darker the second shade layer is (0 off).
    h: [f32; 4],
}

impl CharacterUniform {
    /// Character `slot` drawn with classic MToon (the light's colour on
    /// both sides; what uploads start with).
    fn mtoon(slot: usize) -> CharacterUniform {
        CharacterUniform {
            a: [fx::shaders::slot_code(slot), 0.0, 1.0, 1.0],
            b: [0.0, 0.0, 1.0, 1.0],
            c: [0.0; 3],
            palette_stride: 0,
            d: [0.0; 4],
            e: [0.0; 4],
            f: [0.0, 0.0, 0.0, 1.0],
            g: [0.0; 4],
            h: [0.0; 4],
        }
    }

    /// Character `slot` drawn with MToon lit by the scene: its TOON layer
    /// (the TOON card's "場景光照"; classic MToon when that is off).
    fn mtoon_lit(slot: usize, light: &fx::toon::ToonLight) -> CharacterUniform {
        let mut u = CharacterUniform::mtoon(slot);
        if light.on {
            let f = |v: f64| v as f32;
            u.e = [1.0, f(light.environment).max(0.0), f(light.shade_from_environment).clamp(0.0, 1.0), f(light.minimum_fill).clamp(0.0, 1.0)];
            u.f = [light.key as f32, f(light.rim).max(0.0), f(light.highlight_limit).max(0.5), f(light.exposure).clamp(-10.0, 10.0).exp2()];
            u.h = [f(light.second_shade).clamp(0.0, 1.0), 0.0, 0.0, 0.0];
        }
        u
    }

    /// Character `slot` drawn with "PBR 寫實" and these values.
    fn pbr(slot: usize, look: &fx::pbr_realistic::PbrRealistic) -> CharacterUniform {
        let ev = look.exposure.clamp(-10.0, 10.0).exp2();
        CharacterUniform {
            a: [fx::shaders::slot_code(slot), 1.0, pbr::pre_exposure(1.0) * ev, look.ambient.max(0.0)],
            b: [look.roughness_offset, look.metallic_offset, look.normal_strength.max(0.0), ev],
            c: [look.fill.max(0.0), look.rim.max(0.0), 0.0],
            palette_stride: 0,
            d: [0.0; 4],
            e: [0.0; 4],
            f: [0.0, 0.0, 0.0, 1.0],
            g: [0.0; 4],
            h: [0.0; 4],
        }
    }

    fn uses_pbr(&self) -> bool {
        self.a[1] > 0.5
    }

    /// Light from baked probes: c.z = 1, d = (sun visibility, ambient
    /// relative to the open sky).
    fn with_probe(mut self, probe: Option<ProbeLight>) -> CharacterUniform {
        if let Some(p) = probe {
            self.c[2] = 1.0;
            self.d = [p.sun_visibility.clamp(0.0, 1.0), p.ambient.x.max(0.0), p.ambient.y.max(0.0), p.ambient.z.max(0.0)];
        }
        self
    }
}

/// Debug / cost measurement: `YUGODO_NO_CHAR_ANCHOR=1` (read once, or
/// set with [`set_character_anchor_disabled`]) leaves the character's light
/// anchor unset, so `mtoon_scene` sums the lights per pixel instead of once
/// per character (tests/multi_light_toon.rs `anchor_cost`).
static NO_CHAR_ANCHOR: std::sync::atomic::AtomicU8 = std::sync::atomic::AtomicU8::new(2);

fn character_anchor_disabled() -> bool {
    use std::sync::atomic::Ordering;
    match NO_CHAR_ANCHOR.load(Ordering::Relaxed) {
        2 => {
            let off = std::env::var("YUGODO_NO_CHAR_ANCHOR").is_ok_and(|v| v == "1");
            NO_CHAR_ANCHOR.store(off as u8, Ordering::Relaxed);
            off
        }
        v => v == 1,
    }
}

/// Turn the character light anchor off (true) or on (cost measurement).
pub fn set_character_anchor_disabled(off: bool) {
    NO_CHAR_ANCHOR.store(off as u8, std::sync::atomic::Ordering::Relaxed);
}

/// A character's light from the scene's baked light probes (`bake`): how
/// much of the sun reaches it, and its ambient light relative to the open
/// sky (1 = outdoors in the open, lower in rooms and corners). `None` in
/// [`Gpu::set_character`]: live lighting.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ProbeLight {
    pub sun_visibility: f32,
    pub ambient: Vec3,
}

/// `morph_slot` of a draw without morph targets.
const NO_MORPH: u32 = u32::MAX;
/// Morph targets applied at once per stream; the strongest win.
pub const MAX_ACTIVE_MORPHS: usize = 32;
/// `u32`s per stream in the active-morph table: count, then target / weight pairs.
const ACTIVE_STRIDE: usize = 1 + 2 * MAX_ACTIVE_MORPHS;

#[derive(Debug, Clone)]
pub struct AdapterSummary {
    pub name: String,
    pub backend: String,
    pub device_type: String,
    pub driver: String,
}

impl AdapterSummary {
    pub fn describe(&self) -> String {
        format!(
            "{} ({}, {}; driver {})",
            self.name, self.backend, self.device_type, self.driver
        )
    }
}

/// One rendered image: tightly packed 8-bit sRGB RGB, top row first.
pub struct Frame {
    pub width: u32,
    pub height: u32,
    pub rgb: Vec<u8>,
    /// Coverage per pixel (255 opaque); meaningful only when
    /// `transparent` (the colour is then premultiplied by it).
    pub alpha: Vec<u8>,
    /// Drawn on a transparent background: the PNG keeps the alpha.
    pub transparent: bool,
}

#[derive(Debug, Clone, Copy, Default)]
pub struct UploadStats {
    pub textures: usize,
    pub texture_decode_ms: f64,
    pub total_ms: f64,
    pub draw_calls: usize,
    /// Triangles drawn per frame (all draws together).
    pub triangles: u64,
    /// Estimated GPU memory of the textures (RGBA8 with mipmaps), in bytes.
    pub texture_bytes: u64,
    /// GPU memory of the vertex, index, joint and uniform buffers, in bytes.
    pub buffer_bytes: u64,
}

struct Targets {
    width: u32,
    height: u32,
    samples: u32,
    /// Size of the scene attachments (HDR, part ID, distance, depth): the
    /// output size, or smaller for the deferred renderer's `render_scale`.
    /// The finished picture (`resolve`) is always width × height.
    scene_size: (u32, u32),
    /// Multisampled scene targets (HDR colour, part ID, distance); absent
    /// with one sample, when the scene is drawn straight into the singles.
    msaa_views: Option<[wgpu::TextureView; 3]>,
    /// Single-sample scene targets, the input of post-processing.
    hdr_view: wgpu::TextureView,
    part_view: wgpu::TextureView,
    distance_view: wgpu::TextureView,
    depth_view: wgpu::TextureView,
    resolve: wgpu::Texture,
    resolve_view: wgpu::TextureView,
    /// Samples `resolve`; used to copy the image onto a window surface.
    blit_group: wgpu::BindGroup,
    /// With MSAA: reads the multisampled distance target, to copy sample 0
    /// into `distance_view`.
    sample0_group: Option<wgpu::BindGroup>,
    readback: wgpu::Buffer,
    padded_row: u32,
}

/// One step of the scene pass (see `Gpu::encode_scene`).
#[derive(Clone, Copy)]
enum Step {
    /// A character draw: model, draw.
    Mesh(usize, usize),
    /// The PBR scene's opaque and cut-out draws.
    SceneSolid,
    /// The sky, where nothing was drawn.
    Sky,
    /// One blended draw of the PBR scene: model, draw.
    SceneBlended(usize, usize),
}

/// Which set of render targets a frame uses. The window keeps its own set, so
/// an offscreen request of another size does not make the window re-allocate
/// its targets on every frame.
#[derive(Clone, Copy)]
enum Slot {
    Offscreen = 0,
    Window = 1,
    /// A prop's live screen (feature pack `screen` parts), see
    /// [`Gpu::draw_screen`].
    Screen = 2,
    /// A face of the reflection probe (see `reflection`).
    Probe = 3,
}

/// Name of the material a feature pack gives the picture side of a `screen`
/// part; [`Gpu::bind_screen_draws`] shows the live screen texture there.
pub const SCREEN_MATERIAL: &str = "yugodo-screen";

/// The texture prop screens show: what [`Gpu::draw_screen`] drew last.
struct ScreenTexture {
    texture: wgpu::Texture,
    view: wgpu::TextureView,
    width: u32,
    height: u32,
}

struct GpuDraw {
    stream: usize,
    indices: Range<u32>,
    group: wgpu::BindGroup,
    pipeline: usize,
    blended: bool,
    queue: i32,
    order: usize,
    center: Vec3,
    /// Unique id (the object ID debug view) and its material's name.
    uid: u32,
    label: String,
}

impl GpuModel {
    /// The material name and draw index of the draw with debug-view id
    /// `uid` (the object ID view's pick), when this model has it.
    pub fn debug_draw(&self, uid: u32) -> Option<(usize, &str)> {
        self.draws.iter().position(|d| d.uid == uid).map(|i| (i, self.draws[i].label.as_str()))
    }

    fn draw_instances(&self, pass: &mut wgpu::RenderPass<'_>, draw: &GpuDraw) {
        for start in (0..self.instance_count).step_by(self.instance_batch as usize) {
            let end = start.saturating_add(self.instance_batch).min(self.instance_count);
            pass.draw_indexed(draw.indices.clone(), 0, start..end);
            crate::perf::draws::add(1);
        }
    }

    /// Record where the model stands (the palette carries the move itself).
    pub fn set_offset(&self, offset: Vec3) {
        self.set_placement(Mat4::from_translation(offset));
    }

    /// Record the whole placement (move, turn, scale) of a static model.
    pub fn set_placement(&self, placement: Mat4) {
        if let Ok(mut at) = self.placement.lock() {
            *at = placement;
        }
    }

    /// Where the model stands, from its file position.
    pub fn offset(&self) -> Vec3 {
        self.placement().w_axis.truncate()
    }

    /// Its placement: file space to world.
    pub fn placement(&self) -> Mat4 {
        self.placement.lock().map(|at| *at).unwrap_or(Mat4::IDENTITY)
    }

    /// Drawn with the "PBR 寫實" shader (see [`Gpu::set_character`]).
    pub fn uses_pbr(&self) -> bool {
        self.character.lock().is_ok_and(|c| c.uses_pbr())
    }

    /// Hide draws (one flag per draw, in upload order; missing = shown).
    /// Hidden draws are skipped, not drawn transparent.
    pub fn set_hidden(&self, hidden: Vec<bool>) {
        if let Ok(mut mask) = self.hidden.lock() {
            *mask = hidden;
        }
    }

    /// Call after writing this model's palette buffer (its first half).
    pub fn palette_written(&self) {
        self.palette_writes.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    }

    /// Whether the palette changed since the last call that returned true
    /// (the deferred renderer then copies it into the second half).
    pub(crate) fn take_palette_change(&self) -> bool {
        use std::sync::atomic::Ordering::Relaxed;
        let now = self.palette_writes.load(Relaxed);
        self.palette_copied.swap(now, Relaxed) != now
    }

    /// The instances in the window camera's view, as runs (`None`: all);
    /// see [`GpuModel::draw_visible_instances`].
    pub fn set_visible_instances(&self, runs: Option<Vec<std::ops::Range<u32>>>) {
        if let Ok(mut v) = self.visible_instances.lock() {
            *v = runs;
        }
    }

    /// Like `draw_instances`, only the runs set by
    /// [`GpuModel::set_visible_instances`] (`instance_index` starts at each
    /// run's first instance, so the palette lookup is unchanged).
    fn draw_visible_instances(&self, pass: &mut wgpu::RenderPass<'_>, draw: &GpuDraw) {
        let runs = self.visible_instances.lock().ok().and_then(|v| v.clone());
        let Some(runs) = runs else {
            self.draw_instances(pass, draw);
            return;
        };
        for run in runs {
            let end = run.end.min(self.instance_count);
            let mut start = run.start;
            while start < end {
                let stop = start.saturating_add(self.instance_batch).min(end);
                pass.draw_indexed(draw.indices.clone(), 0, start..stop);
                crate::perf::draws::add(1);
                start = stop;
            }
        }
    }

    /// Draws that cast no shadow (one flag per draw, in upload order;
    /// missing = casts).
    pub fn set_shadowless(&self, shadowless: Vec<bool>) {
        if let Ok(mut mask) = self.shadowless.lock() {
            *mask = shadowless;
        }
    }

    fn shadowless_mask(&self) -> Vec<bool> {
        self.shadowless.lock().map(|m| m.clone()).unwrap_or_default()
    }

    pub(crate) fn hidden_mask(&self) -> Vec<bool> {
        self.hidden.lock().map(|m| m.clone()).unwrap_or_default()
    }

    /// Draws left out of the camera's picture (feature parts with
    /// `camera: false`; one flag per draw, missing = drawn). Shadow maps,
    /// ray tracing and the reflection probe still have them.
    pub fn set_offstage(&self, offstage: Vec<bool>) {
        if let Ok(mut mask) = self.offstage.lock() {
            *mask = offstage;
        }
    }

    /// [`GpuModel::hidden_mask`] plus the `camera: false` draws: what a
    /// camera view (window, picture, prop screen) skips.
    /// Draws a merged proxy draws instead (one flag per draw, missing =
    /// drawn here); see [`Gpu::set_merged_props`].
    pub fn set_main_hidden(&self, hidden: Vec<bool>) {
        if let Ok(mut mask) = self.main_hidden.lock() {
            *mask = hidden;
        }
    }

    fn camera_mask(&self) -> Vec<bool> {
        let mut mask = self.hidden_mask();
        if let Ok(offstage) = self.offstage.lock() {
            if mask.len() < offstage.len() {
                mask.resize(offstage.len(), false);
            }
            for (m, o) in mask.iter_mut().zip(offstage.iter()) {
                *m |= *o;
            }
        }
        mask
    }

    /// Draw calls this model issues now (hidden draws left out).
    pub fn visible_draws(&self) -> usize {
        if let Some(scene) = &self.pbr {
            return scene.drawn() as usize;
        }
        let mask = self.hidden_mask();
        (0..self.draws.len()).filter(|&i| !mask.get(i).copied().unwrap_or(false)).count()
    }

    /// The framing subject at its current place.
    pub fn placed_subject(&self) -> Subject {
        self.subject.moved(self.offset())
    }
}

/// A model's GPU resources.
pub struct GpuModel {
    streams: Vec<wgpu::Buffer>,
    instance_count: u32,
    instance_batch: u32,
    /// Not a character (a feature prop, scenery): part of what the grade
    /// meters its exposure and white balance from (fx::grade).
    scenery: bool,
    /// Not in the style's character mask (props, glass, sheers; the crowd
    /// and riders unless `Gpu::crowd_in_style`): drawn with the "occluder"
    /// mesh pipelines, which clear / attenuate the mask where they cover a
    /// character (shader.wgsl `style_part`).
    style_occluder: bool,
    /// Joint palette, rewritten every frame when the model is posed. The
    /// buffer is twice as long: its second half holds last frame's palette
    /// (copied by the deferred renderer, for motion vectors).
    palette_buffer: wgpu::Buffer,
    /// Bytes of one half of `palette_buffer` (0: no second half).
    palette_half: u64,
    palette_len: usize,
    /// The palette as uploaded (rest pose), for placing an unposed model.
    rest_palette: Vec<Mat4>,
    /// Where the model stands (world metres from its file position), as
    /// last placed or posed.
    placement: Mutex<Mat4>,
    /// Per draw: hidden in the object list.
    hidden: Mutex<Vec<bool>>,
    /// Per draw: casts no shadow (a feature part with `cast_shadow: false`).
    shadowless: Mutex<Vec<bool>>,
    /// Per draw: not in the camera's picture (a feature part with
    /// `camera: false`), see [`GpuModel::set_offstage`].
    offstage: Mutex<Vec<bool>>,
    /// Instanced models (the crowd): the runs of instances in the window
    /// camera's view; `None` draws them all. Only the window's main pass
    /// uses it (shadows, screens and probes draw everyone).
    visible_instances: Mutex<Option<Vec<std::ops::Range<u32>>>>,
    /// Per draw: drawn by a merged proxy instead (merge.rs
    /// `merge_still_groups`), so left out of the window's G-buffer and scene
    /// passes while proxies are in use; everything else still has it.
    main_hidden: Mutex<Vec<bool>>,
    /// Palette writes so far ([`GpuModel::palette_written`]) and the count
    /// at the deferred renderer's last copy into the buffer's second half:
    /// a palette that did not change since needs no copy.
    palette_writes: std::sync::atomic::AtomicU64,
    palette_copied: std::sync::atomic::AtomicU64,
    /// The deferred G-buffer draws of this (non-instanced) model recorded
    /// once, with the key of what they reference (deferred.rs).
    gbuffer_bundle: Mutex<Option<(u64, wgpu::RenderBundle)>>,
    /// What each palette entry is (see [`crate::model::PaletteSlot`]).
    pub palette_layout: Vec<crate::model::PaletteSlot>,
    /// The 0.x half turn, applied to posed matrices.
    pub root_transform: Mat4,
    /// Active morph targets per stream (see `ACTIVE_STRIDE`).
    morph_active: wgpu::Buffer,
    /// Per stream: the glTF mesh and how many targets it has, when it has any.
    pub stream_morphs: Vec<Option<(usize, u32)>>,
    index_buffer: wgpu::Buffer,
    draws: Vec<GpuDraw>,
    /// Draw indices of the opaque + cut-out pass, already in order.
    solid_order: Vec<usize>,
    scene_group: wgpu::BindGroup,
    pub subject: Subject,
    pub stats: UploadStats,
    pub warnings: Vec<String>,
    /// A scene drawn with PBR (the model has no meshes of its own).
    pub pbr: Option<scene_pbr::SceneGpu>,
    /// Which character row this is and how it is shaded (see
    /// [`Gpu::set_character`]), and the buffer the shader reads it from.
    character: Mutex<CharacterUniform>,
    character_buffer: wgpu::Buffer,
    /// A feature prop's BLAS (devices with ray query, see rt_props.rs).
    pub(crate) rt: Option<std::sync::Arc<rt_props::PropMesh>>,
}

pub struct Gpu {
    /// Picture output for streaming software (output.rs, Spout).
    pub output: crate::output::Output,
    /// The chat panel's live picture (panel_direct.rs).
    pub panel_tap: crate::panel_direct::Tap,
    raw_adapter: wgpu::Adapter,
    device: wgpu::Device,
    queue: wgpu::Queue,
    pub adapter: AdapterSummary,
    errors: Arc<Mutex<Vec<String>>>,
    scene_layout: wgpu::BindGroupLayout,
    draw_layout: wgpu::BindGroupLayout,
    mesh_layout: wgpu::PipelineLayout,
    mesh_shader: wgpu::ShaderModule,
    /// "PBR 寫實" characters: pipeline layout (with the lighting group),
    /// shader (shader.wgsl + pbr shading + character_pbr.wgsl), lighting
    /// group layout, and the pipelines per sample count.
    pbr_layout: wgpu::PipelineLayout,
    pbr_shader: wgpu::ShaderModule,
    lighting_layout: wgpu::BindGroupLayout,
    pbr_pipelines: HashMap<u32, Vec<wgpu::RenderPipeline>>,
    /// Feature-pack `material` textures by image name (`crate::texgen`):
    /// (sRGB view, linear view, bytes). Uploaded once, shared by every prop.
    proc_textures: HashMap<String, (wgpu::TextureView, wgpu::TextureView, u64)>,
    /// Group 2 of the MToon pipelines (shadows only).
    shadow_layout: wgpu::BindGroupLayout,
    /// The feature props' lamps for MToon (`Lamps` in shader.wgsl, group 2
    /// binding 10), and the lamps as last set (world space, radiance
    /// relative to the main light), with a counter bumped on every change.
    lamps: wgpu::Buffer,
    prop_lamps: Vec<pbr::PunctualLight>,
    lamps_version: u64,
    /// Lamp shadows, halos and light cones (see lamp_fx.rs).
    lamp_fx: lamp_fx::LampFx,
    shadow_mesh_layout: wgpu::PipelineLayout,
    /// Characters into the dynamic shadow map (built on first use).
    shadow_pipeline: Option<wgpu::RenderPipeline>,
    /// The city's props into the static map (`vs_shadow_city`), built with
    /// `shadow_pipeline`.
    city_shadow_pipeline: Option<wgpu::RenderPipeline>,
    /// Sky, distance haze and light shafts (see atmosphere.rs), made on
    /// first use.
    atmosphere: Option<atmosphere::Atmosphere>,
    /// The studio stage (backdrop gradient and grid floor, stage.rs), made
    /// on first use.
    stage: Option<stage::Stage>,
    /// The window's stage look: set by the window each frame (none: the
    /// plain background colour).
    pub stage_look: Option<stage::StageLook>,
    /// Draw the stage in offscreen pictures too: set by the window around
    /// its own still picture of the 3D area (`/api/window/frame.png` when
    /// the settings just changed), so that one matches the window.
    pub stage_offscreen: bool,
    /// The sun's colour this frame (golden hour), for the PBR lights.
    sun_color: Vec3,
    /// Which props stand still (they cast into the city shadow map).
    city_tracker: atmosphere::CityTracker,
    /// How the main light's shadows are made.
    pub shadow_mode: ShadowMode,
    /// The device can trace rays: the scene's shadows can be ray traced.
    pub ray_query: bool,
    /// The props' TLAS for ray-traced sunlight (rt_props.rs).
    rt_props: rt_props::RtProps,
    /// Ray-traced bounced light (rt_gi.rs), made on first use.
    rt_gi: Option<rt_gi::RtGi>,
    /// The deferred renderer (deferred.rs), made on first use.
    deferred: Option<deferred::Deferred>,
    /// Mesh pipelines per MSAA sample count, each indexed by
    /// [`pipeline_index`]. Built the first time a sample count is used.
    pipelines: HashMap<u32, Vec<wgpu::RenderPipeline>>,
    /// Mesh pipelines built on a worker thread ([`Gpu::warm_debug_pipelines`]):
    /// (key, PBR, pipelines) waiting to be taken, and the keys under way.
    warmed: Arc<Mutex<Vec<(u32, bool, Vec<wgpu::RenderPipeline>)>>>,
    warming: std::collections::HashSet<(u32, bool)>,
    /// MSAA sample counts this adapter can draw the scene with, ascending.
    pub msaa_supported: Vec<u32>,
    /// GPU timing of each pass of window frames, when the device has
    /// timestamp queries.
    timer: Option<fx::GpuTimer>,
    /// Window frames get the frame span and GPU checkpoints (empty compute
    /// passes writing timestamps). Off on Vulkan unless
    /// `YUGODO_GPU_SEGMENTS=1`: there they made the GPU hang on the first
    /// frame and Windows reset the driver (TDR; RTX 2070 and 3060 Ti,
    /// driver 610.88, 2026-12-03). `YUGODO_GPU_SEGMENTS=0` turns them off
    /// everywhere.
    checkpoints: bool,
    /// Post-processing, one per slot (their buffers follow the slot's size).
    post: [Option<fx::PostFx>; 4],
    mip_layout: wgpu::BindGroupLayout,
    mip_plain: wgpu::RenderPipeline,
    mip_weighted: wgpu::RenderPipeline,
    globals: wgpu::Buffer,
    samplers: HashMap<SamplerKey, wgpu::Sampler>,
    white: wgpu::TextureView,
    magenta: wgpu::TextureView,
    blit_layout: wgpu::BindGroupLayout,
    blit_sampler: wgpu::Sampler,
    /// Copies sample 0 of the multisampled distance target (see
    /// `sample0.wgsl`).
    sample0_layout: wgpu::BindGroupLayout,
    sample0_pipeline: wgpu::RenderPipeline,
    /// Indexed by [`Slot`].
    targets: [Option<Targets>; 4],
    /// Live picture of prop screens (made on first use).
    screen: Option<ScreenTexture>,
    /// Models the last screen picture drew, of those it was given (the
    /// rest were outside its camera).
    pub screen_models: (usize, usize),
    /// Leave out models outside the screen camera (on; off for measuring).
    pub screen_cull: bool,
    /// Instanced characters (the crowd, the traffic's riders) uploaded from
    /// now on join the style's character mask: outlines, halos, drop
    /// shadows and the rest of the row-0 shader style around each of them.
    /// Off (the default): they are background, plain MToon in the picture,
    /// and occlude the mask like props.
    pub crowd_in_style: bool,
    /// Merged still props (merge.rs `merge_still_groups`): drawn in the
    /// window's G-buffer and scene passes in place of the draws their
    /// models mark `main_hidden`; nothing else draws them.
    merged_props: Vec<std::sync::Arc<GpuModel>>,
    /// The last window frame's shadow plan: the prop screen reuses it and
    /// the maps it drew (see `ShadowPlan::reused`).
    window_shadow_plan: Option<scene_pbr::ShadowPlan>,
    /// The last screen picture's CPU time: recording, then submitting (ms).
    pub screen_split: [f64; 2],
    /// Draw on a transparent background (alpha 0 where nothing is drawn;
    /// colours come out premultiplied).
    pub transparent: bool,
    /// One pixel of the window's picture read back (its alpha), for the
    /// click-through test of transparent mode. The answer arrives a frame
    /// later; nothing waits for it.
    probe_buffer: wgpu::Buffer,
    probe_state: Arc<std::sync::atomic::AtomicU8>,
    /// Alpha (0–255) of the pixel last probed.
    pub probe_alpha: Option<u8>,
    /// Render debug view of the window (`crate::debug_view`; 0 the final
    /// picture), set by the window every frame. Other slots stay final.
    pub debug_view: u32,
    /// Single pictures (`render_scene` and the like) meter their own
    /// exposure and white balance too (`fx::grade`), as the window always
    /// does. Off by default: single pictures are mostly measurements
    /// (tests comparing two renders), which a camera's automatics would
    /// level out. Captures that should look like the window switch it on.
    pub auto_grade: bool,
    /// Its full-screen pass, made on first use.
    debug_pass: Option<crate::debug_view::DebugPass>,
    /// ID views: the 3D-area pixel whose part target to read back; the
    /// answer (`debug_pick_value`, RGBA bytes) arrives a frame later.
    pub debug_pick: Option<(u32, u32)>,
    pub debug_pick_value: Option<[u8; 4]>,
    pick_buffer: wgpu::Buffer,
    pick_state: Arc<std::sync::atomic::AtomicU8>,
    /// PBR scene drawing, made when the first scene loads.
    scene_pbr: Option<scene_pbr::PbrState>,
    /// Screen-space ambient occlusion and bounced light (group 3 of the
    /// mesh pipelines), per slot.
    screen_gi: screen_gi::ScreenGi,
    /// The room's reflection probe and the SSR passes (see `reflection`).
    reflection: reflection::Reflection,
}

/// States of the probe buffer.
const PROBE_IDLE: u8 = 0;
const PROBE_COPIED: u8 = 1;
const PROBE_MAPPING: u8 = 2;
const PROBE_READY: u8 = 3;

/// shader.wgsl with the shared shading and the main light's visibility:
/// ray-traced scene shadows on devices with ray query (`pbr::shadow::
/// SUN_RAY_WGSL`, the scene's acceleration structure at group 2 binding 9),
/// the shadow maps otherwise.
fn character_shader_source(ray_query: bool) -> String {
    // Screen-space occlusion and bounced light (group 3, see `screen_gi`).
    // Render debug views (debug_view_mesh.wgsl, see crate::debug_view).
    // The deferred renderer's half-resolution results (deferred.rs).
    shader_patch(format!(
        "{}\n{}\n{}\n{}",
        character_shader_base(ray_query),
        include_str!("screen_gi_apply.wgsl"),
        deferred_apply_wgsl(),
        crate::debug_view::mesh_wgsl(ray_query)
    ))
}

/// Measurements only: `VRM_SHADER_PATCH="old=>new||old2=>new2"` (a literal
/// `\n` for a line break) replaces text in the mesh shaders when they are
/// built, to switch a part off and time the passes without editing files.
fn shader_patch(source: String) -> String {
    let Ok(patch) = std::env::var("VRM_SHADER_PATCH") else { return source };
    let mut out = source;
    for pair in patch.split("||") {
        if let Some((old, new)) = pair.split_once("=>") {
            out = out.replace(&old.replace("\\n", "\n"), &new.replace("\\n", "\n"));
        }
    }
    out
}

/// The "PBR 寫實" shader (characters and props): shader.wgsl with the shared
/// shading, the reflections and character_pbr.wgsl.
fn pbr_shader_source(ray_query: bool) -> String {
    shader_patch(format!(
        "{}\n{}\n{}\n{}\n{}\n{}",
        character_shader_source(ray_query),
        include_str!("reflection_apply.wgsl"),
        include_str!("probe_direction.wgsl"),
        include_str!("character_pbr.wgsl"),
        // Ray-traced reflections (rt_props.rs), used by prop_reflection.
        rt_props::reflect_wgsl(ray_query),
        // The deferred renderer's reflections (deferred.rs).
        if ray_query {
            include_str!("deferred_reflect.wgsl")
        } else {
            "fn deferred_rt_reflection(world: vec3<f32>, n: vec3<f32>, r: vec3<f32>, roughness: f32, pixel: vec2<f32>) -> vec4<f32> {\n    return rt_reflection(world, n, r, roughness);\n}\nfn deferred_prop_reflection(world: vec3<f32>, n: vec3<f32>, r: vec3<f32>, roughness: f32, sky: vec3<f32>, visibility: f32, pixel: vec2<f32>, gi: vec4<f32>, gi_whole: f32) -> vec3<f32> {\n    return prop_reflection(world, n, r, roughness, sky, visibility, pixel);\n}\n"
        }
    ))
}

/// deferred_apply.wgsl; with `VRM_DEFERRED_EDGE_RAYS=0` in the
/// environment (measurements) its full-resolution edge rays are off.
fn deferred_apply_wgsl() -> String {
    let source = include_str!("deferred_apply.wgsl");
    if std::env::var("VRM_DEFERRED_EDGE_RAYS").is_ok_and(|v| v == "0") {
        source
            .replace("const DEFERRED_EDGE_SUN: f32 = 0.08;", "const DEFERRED_EDGE_SUN: f32 = 2.0;")
            .replace("const DEFERRED_EDGE_LAMP: f32 = 0.25;", "const DEFERRED_EDGE_LAMP: f32 = 2.0;")
    } else {
        source.to_string()
    }
}

fn character_shader_base(ray_query: bool) -> String {
    if ray_query {
        format!(
            "enable wgpu_ray_query;\n{}\n{}\n@group(2) @binding(9) var scene_accel: acceleration_structure;\n{}\n{}",
            include_str!("shader.wgsl"),
            pbr::SHADING_WGSL,
            pbr::shadow::SUN_RAY_WGSL,
            // The deferred renderer's full-resolution lamp shadow edges.
            include_str!("deferred_lamp_ray.wgsl")
        )
    } else {
        format!(
            "{}\n{}\n{}\n{}",
            include_str!("shader.wgsl"),
            pbr::SHADING_WGSL,
            pbr::shadow::SUN_MAP_WGSL,
            "fn deferred_lamp_trace(slot: u32, world: vec3<f32>, n: vec3<f32>, pixel: vec2<f32>) -> f32 {\n    return -1.0;\n}\n"
        )
    }
}

/// Where a DXC compiler is already installed: `WGPU_DXC_PATH`,
/// `dxcompiler.dll` next to the executable, or the newest Windows SDK's
/// `bin\<version>\x64` (the same search as `prototype/rt`).
/// Set once DX12 with DXC failed in this process: FXC from then on.
static NO_DXC: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

/// The DXC to use, if any: none with `YUGODO_DXC=0` or after DXC failed.
fn dxc_path() -> Option<std::path::PathBuf> {
    if std::env::var("YUGODO_DXC").as_deref() == Ok("0") || NO_DXC.load(std::sync::atomic::Ordering::Relaxed) {
        return None;
    }
    find_dxc()
}

fn find_dxc() -> Option<std::path::PathBuf> {
    use std::path::PathBuf;
    if let Some(path) = std::env::var_os("WGPU_DXC_PATH").map(PathBuf::from)
        && path.is_file()
    {
        return Some(path);
    }
    if let Some(next) = std::env::current_exe().ok().and_then(|e| e.parent().map(|d| d.join("dxcompiler.dll")))
        && next.is_file()
    {
        return Some(next);
    }
    if !cfg!(windows) {
        return None;
    }
    let kits = PathBuf::from(std::env::var_os("ProgramFiles(x86)")?).join("Windows Kits/10/bin");
    let mut versions: Vec<PathBuf> = std::fs::read_dir(kits).ok()?.flatten().map(|e| e.path()).collect();
    versions.sort();
    versions.into_iter().rev().map(|v| v.join("x64/dxcompiler.dll")).find(|p| p.is_file())
}

/// A GPU shared between the window loop and the HTTP thread. Whoever holds the
/// lock renders; nobody holds it while waiting for the display.
pub type SharedGpu = Arc<Mutex<Gpu>>;

/// Lock a shared GPU. A panic inside a dependency is already turned into an
/// error by [`guarded`], so a poisoned lock is still safe to use.
pub fn lock_gpu(shared: &SharedGpu) -> std::sync::MutexGuard<'_, Gpu> {
    shared
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
}

type SamplerKey = (bool, bool, u8, u8);

/// Pipeline variant for a material: 4 alpha behaviours x 2 cull modes.
/// Added to a draw's pipeline index for the models that occlude the
/// style's character mask (`GpuModel::style_occluder`): the second half of
/// `Gpu::build_mesh_pipelines`.
const STYLE_OCCLUDER: usize = 8;

fn pipeline_index(mode: AlphaMode, z_write: bool, double_sided: bool) -> usize {
    let kind = match (mode, z_write) {
        (AlphaMode::Opaque, _) => 0,
        (AlphaMode::Mask, _) => 1,
        (AlphaMode::Blend, false) => 2,
        (AlphaMode::Blend, true) => 3,
    };
    kind * 2 + usize::from(double_sided)
}

fn srgb_to_linear(value: u8) -> f64 {
    let c = value as f64 / 255.0;
    if c <= 0.04045 {
        c / 12.92
    } else {
        ((c + 0.055) / 1.055).powf(2.4)
    }
}

fn lock(errors: &Mutex<Vec<String>>) -> std::sync::MutexGuard<'_, Vec<String>> {
    errors
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
}

/// Run `f`, turning a panic inside a dependency into an error message.
fn guarded<T>(what: &str, f: impl FnOnce() -> Res<T>) -> Res<T> {
    match catch_unwind(AssertUnwindSafe(f)) {
        Ok(result) => result,
        Err(payload) => {
            let detail = payload
                .downcast_ref::<String>()
                .cloned()
                .or_else(|| payload.downcast_ref::<&str>().map(|s| s.to_string()))
                .unwrap_or_else(|| "unknown panic".to_string());
            Err(format!("{what} failed: {detail}"))
        }
    }
}

struct Decoded {
    width: u32,
    height: u32,
    rgba: Vec<u8>,
}

/// Width and height from the image header, without decoding any pixels.
fn image_dimensions(bytes: &[u8]) -> Res<(u32, u32)> {
    image::ImageReader::new(std::io::Cursor::new(bytes))
        .with_guessed_format()
        .map_err(|e| format!("cannot identify image format: {e}"))?
        .into_dimensions()
        .map_err(|e| format!("cannot read image header: {e}"))
}

fn decode_image(bytes: &[u8], max_dimension: u32) -> Res<Decoded> {
    let mut reader = image::ImageReader::new(std::io::Cursor::new(bytes))
        .with_guessed_format()
        .map_err(|e| format!("cannot identify image format: {e}"))?;
    // Guard against decompression bombs in untrusted files.
    let mut limits = image::Limits::default();
    limits.max_image_width = Some(max_dimension);
    limits.max_image_height = Some(max_dimension);
    limits.max_alloc = Some(1 << 30);
    reader.limits(limits);
    let image = reader
        .decode()
        .map_err(|e| format!("cannot decode image: {e}"))?;
    let rgba = image.into_rgba8();
    let (width, height) = rgba.dimensions();
    if width == 0 || height == 0 {
        return Err("image has zero size".to_string());
    }
    Ok(Decoded {
        width,
        height,
        rgba: rgba.into_raw(),
    })
}

/// Decode several images on worker threads. Results come back in job order.
fn decode_parallel(jobs: &[&[u8]], max_dimension: u32) -> Vec<Res<Decoded>> {
    let threads = std::thread::available_parallelism()
        .map_or(4, usize::from)
        .min(12)
        .min(jobs.len());
    let next = AtomicUsize::new(0);
    let mut slots: Vec<Option<Res<Decoded>>> = (0..jobs.len()).map(|_| None).collect();
    std::thread::scope(|scope| {
        let handles: Vec<_> = (0..threads)
            .map(|_| {
                scope.spawn(|| {
                    let mut done = Vec::new();
                    loop {
                        let job = next.fetch_add(1, Ordering::Relaxed);
                        if job >= jobs.len() {
                            break;
                        }
                        done.push((
                            job,
                            guarded("image decoding", || decode_image(jobs[job], max_dimension)),
                        ));
                    }
                    done
                })
            })
            .collect();
        for handle in handles {
            if let Ok(done) = handle.join() {
                for (job, result) in done {
                    slots[job] = Some(result);
                }
            }
        }
    });
    slots
        .into_iter()
        .map(|slot| slot.unwrap_or_else(|| Err("image decoding thread failed".to_string())))
        .collect()
}

impl Gpu {
    /// Pick an adapter (discrete GPU preferred) and create every pipeline.
    /// `WGPU_BACKEND` (for example `vulkan` or `dx12`) overrides the backend.
    pub fn new() -> Res<Gpu> {
        guarded("GPU initialisation", || {
            Gpu::create(&Gpu::instance(None, false), None)
        })
    }

    /// Like [`Gpu::new`], for drawing into a window: also creates the window's
    /// surface and picks an adapter that can present to it.
    ///
    /// `target` is anything wgpu accepts as a window (for winit, an
    /// `Arc<Window>`). On macOS this must be called on the main thread.
    pub fn for_window<T>(target: T) -> Res<(Gpu, wgpu::Surface<'static>)>
    where
        T: Into<wgpu::SurfaceTarget<'static>> + Clone,
    {
        guarded("GPU initialisation", move || {
            let open = |backends: Option<wgpu::Backends>, target: T| {
                // `YUGODO_TRANSPARENT=0` keeps the plain swapchain (no
                // transparent mode).
                let composition = cfg!(target_os = "windows")
                    && std::env::var_os("YUGODO_TRANSPARENT").is_none_or(|v| v != "0");
                let instance = Gpu::instance(backends, composition);
                let surface = instance
                    .create_surface(target)
                    .map_err(|e| format!("cannot create a drawing surface for the window: {e}"))?;
                let gpu = Gpu::create(&instance, Some(&surface))?;
                Ok((gpu, surface))
            };
            // A DXC that is there but will not work (the Windows SDK 10.0.18362
            // one cannot make the IDxcCompiler3 wgpu asks for) takes the
            // whole DX12 backend down: try again with FXC before giving up
            // on DX12.
            match window_backends() {
                // Fall back to the other backends (never DX12 with FXC, see
                // `window_backends`), and say why.
                Some(preferred) => open(Some(preferred), target.clone()).or_else(|first: String| {
                    if preferred.contains(wgpu::Backends::DX12) {
                        NO_DXC.store(true, std::sync::atomic::Ordering::Relaxed);
                    }
                    let rest = wgpu::Backends::all() - wgpu::Backends::DX12 - wgpu::Backends::GL - wgpu::Backends::BROWSER_WEBGPU;
                    eprintln!("note: {preferred:?} failed ({first}); trying {rest:?}");
                    open(Some(rest), target).map_err(|second| format!("{first}; then, with {rest:?}: {second}"))
                }),
                None => open(None, target),
            }
        })
    }

    /// `backends` narrows the choice; `None` leaves it to wgpu and the
    /// `WGPU_BACKEND` environment variable.
    ///
    /// Vulkan, DirectX 12 and Metal do not need the display handle here; the
    /// window passes its own when the surface is created.
    fn instance(backends: Option<wgpu::Backends>, composition: bool) -> wgpu::Instance {
        let mut descriptor = wgpu::InstanceDescriptor::new_without_display_handle_from_env();
        if let Some(backends) = backends {
            descriptor.backends = backends;
        }
        // DX12: a swapchain on a DirectComposition visual, the only kind
        // that can show a transparent window (premultiplied alpha).
        if composition {
            descriptor.backend_options.dx12.presentation_system = wgpu::wgt::Dx12SwapchainKind::DxgiFromVisual;
        }
        // DX12 offers ray query only with the DXC shader compiler. Use it when
        // it is already installed (nothing is downloaded); `YUGODO_DXC=0`
        // keeps FXC.
        if descriptor.backends.contains(wgpu::Backends::DX12)
            && let Some(path) = dxc_path()
        {
            descriptor.backend_options.dx12.shader_compiler = wgpu::Dx12Compiler::DynamicDxc {
                dxc_path: path.to_string_lossy().into_owned(),
            };
        }
        wgpu::Instance::new(descriptor)
    }

    fn create(instance: &wgpu::Instance, surface: Option<&wgpu::Surface<'static>>) -> Res<Gpu> {
        let adapter = pollster::block_on(instance.request_adapter(&wgpu::RequestAdapterOptions {
            power_preference: wgpu::PowerPreference::HighPerformance,
            force_fallback_adapter: false,
            compatible_surface: surface,
            ..Default::default()
        }))
        .map_err(|e| format!("no usable GPU adapter: {e}"))?;
        let info = adapter.get_info();
        let summary = AdapterSummary {
            name: info.name.clone(),
            backend: format!("{:?}", info.backend),
            device_type: format!("{:?}", info.device_type),
            driver: if info.driver_info.is_empty() {
                info.driver.clone()
            } else {
                format!("{} {}", info.driver, info.driver_info)
            },
        };
        // Optional features: timestamp queries time the window's frames on
        // the GPU; adapter-specific format features allow the MSAA counts
        // beyond the 1 and 4 that every device has (2, 8, 16).
        let optional = wgpu::Features::TIMESTAMP_QUERY
            | wgpu::Features::TIMESTAMP_QUERY_INSIDE_PASSES
            | wgpu::Features::TEXTURE_ADAPTER_SPECIFIC_FORMAT_FEATURES;
        // Ray query (ray-traced scene shadows) when the adapter has it;
        // `YUGODO_RAYTRACE=0` leaves it off. On Vulkan only with
        // `YUGODO_RAYTRACE=1`: there the first start compiled for about two
        // minutes (RTX 2070 / 3060 Ti, a window with no picture meanwhile),
        // and Vulkan is the fallback for machines DX12 did not work on.
        let ray_query = adapter.features().contains(wgpu::Features::EXPERIMENTAL_RAY_QUERY)
            && match std::env::var("YUGODO_RAYTRACE").as_deref() {
                Ok("0") => false,
                Ok("1") => true,
                _ => info.backend != wgpu::Backend::Vulkan,
            };
        let open = |ray_query: bool| {
            let mut required_features = adapter.features() & optional;
            let mut required_limits = wgpu::Limits::default();
            if ray_query {
                required_features |= wgpu::Features::EXPERIMENTAL_RAY_QUERY;
                required_limits = required_limits.using_minimum_supported_acceleration_structure_values();
                let have = adapter.limits();
                required_limits.max_blas_geometry_count = have.max_blas_geometry_count;
                required_limits.max_blas_primitive_count = have.max_blas_primitive_count;
                required_limits.max_tlas_instance_count = have.max_tlas_instance_count;
            }
            // The mesh shaders bind many textures and buffers in the
            // fragment stage (material, shadows, lamps, reflections, screen
            // GI, deferred results, the baked GI volume): more than the
            // defaults (16 / 8) where the adapter allows it.
            let have = adapter.limits();
            required_limits.max_sampled_textures_per_shader_stage =
                required_limits.max_sampled_textures_per_shader_stage.max(have.max_sampled_textures_per_shader_stage.min(32));
            required_limits.max_storage_buffers_per_shader_stage =
                required_limits.max_storage_buffers_per_shader_stage.max(have.max_storage_buffers_per_shader_stage.min(16));
            pollster::block_on(adapter.request_device(&wgpu::DeviceDescriptor {
                label: Some("yugodo"),
                required_features,
                required_limits,
                // SAFETY: ray query is used only through wgpu's validated API.
                experimental_features: if ray_query {
                    unsafe { wgpu::ExperimentalFeatures::enabled() }
                } else {
                    wgpu::ExperimentalFeatures::disabled()
                },
                ..Default::default()
            }))
        };
        // A device with ray query that will not open is no reason for the
        // window not to: open one without it (shadow maps).
        let (device, queue, ray_query) = match open(ray_query) {
            Ok((device, queue)) => (device, queue, ray_query),
            Err(e) if ray_query => {
                eprintln!("note: GPU device with ray query failed ({e}); using shadow maps");
                let (device, queue) =
                    open(false).map_err(|e| format!("cannot open GPU device on {}: {e}", summary.name))?;
                (device, queue, false)
            }
            Err(e) => return Err(format!("cannot open GPU device on {}: {e}", summary.name)),
        };
        let compiler = match info.backend {
            wgpu::Backend::Dx12 if std::env::var("YUGODO_DXC").as_deref() == Ok("0") => "FXC (YUGODO_DXC=0)".to_string(),
            wgpu::Backend::Dx12 if NO_DXC.load(std::sync::atomic::Ordering::Relaxed) => "FXC (DXC failed)".to_string(),
            wgpu::Backend::Dx12 => match find_dxc() {
                Some(path) => format!("DXC ({})", path.display()),
                None => "FXC (no DXC found)".to_string(),
            },
            _ => "naga".to_string(),
        };
        eprintln!(
            "shaders: {compiler}; ray-traced shadows: {}",
            if ray_query { "available" } else { "not available (shadow maps)" }
        );

        // Validation errors are collected instead of panicking (the wgpu
        // default); callers check the list after each batch of work.
        let errors = Arc::new(Mutex::new(Vec::new()));
        let sink = errors.clone();
        device.on_uncaptured_error(Arc::new(move |error: wgpu::Error| {
            // The whole chain: "Validation Error" alone says nothing.
            let mut text = error.to_string();
            let mut source = std::error::Error::source(&error);
            while let Some(e) = source {
                text.push_str(": ");
                text.push_str(&e.to_string());
                source = e.source();
            }
            lock(&sink).push(text);
        }));

        let scene_layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("scene"),
            entries: &[
                wgpu::BindGroupLayoutEntry {
                    binding: 0,
                    visibility: wgpu::ShaderStages::VERTEX_FRAGMENT,
                    ty: wgpu::BindingType::Buffer {
                        ty: wgpu::BufferBindingType::Uniform,
                        has_dynamic_offset: false,
                        min_binding_size: None,
                    },
                    count: None,
                },
                wgpu::BindGroupLayoutEntry {
                    binding: 1,
                    visibility: wgpu::ShaderStages::VERTEX,
                    ty: wgpu::BindingType::Buffer {
                        ty: wgpu::BufferBindingType::Storage { read_only: true },
                        has_dynamic_offset: false,
                        min_binding_size: None,
                    },
                    count: None,
                },
                // Morph target deltas and the active targets per stream.
                wgpu::BindGroupLayoutEntry {
                    binding: 2,
                    visibility: wgpu::ShaderStages::VERTEX,
                    ty: wgpu::BindingType::Buffer {
                        ty: wgpu::BufferBindingType::Storage { read_only: true },
                        has_dynamic_offset: false,
                        min_binding_size: None,
                    },
                    count: None,
                },
                wgpu::BindGroupLayoutEntry {
                    binding: 3,
                    visibility: wgpu::ShaderStages::VERTEX,
                    ty: wgpu::BindingType::Buffer {
                        ty: wgpu::BufferBindingType::Storage { read_only: true },
                        has_dynamic_offset: false,
                        min_binding_size: None,
                    },
                    count: None,
                },
                // The character: its slot and "PBR 寫實" values.
                wgpu::BindGroupLayoutEntry {
                    binding: 4,
                    visibility: wgpu::ShaderStages::VERTEX_FRAGMENT,
                    ty: wgpu::BindingType::Buffer {
                        ty: wgpu::BufferBindingType::Uniform,
                        has_dynamic_offset: false,
                        min_binding_size: None,
                    },
                    count: None,
                },
            ],
        });
        let texture_entry = |binding: u32| wgpu::BindGroupLayoutEntry {
            binding,
            visibility: wgpu::ShaderStages::FRAGMENT,
            ty: wgpu::BindingType::Texture {
                sample_type: wgpu::TextureSampleType::Float { filterable: true },
                view_dimension: wgpu::TextureViewDimension::D2,
                multisampled: false,
            },
            count: None,
        };
        let sampler_entry = |binding: u32| wgpu::BindGroupLayoutEntry {
            binding,
            visibility: wgpu::ShaderStages::FRAGMENT,
            ty: wgpu::BindingType::Sampler(wgpu::SamplerBindingType::Filtering),
            count: None,
        };
        let draw_layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("draw"),
            entries: &[
                wgpu::BindGroupLayoutEntry {
                    binding: 0,
                    visibility: wgpu::ShaderStages::VERTEX_FRAGMENT,
                    ty: wgpu::BindingType::Buffer {
                        ty: wgpu::BufferBindingType::Uniform,
                        has_dynamic_offset: false,
                        min_binding_size: None,
                    },
                    count: None,
                },
                texture_entry(1),
                sampler_entry(2),
                texture_entry(3),
                sampler_entry(4),
                // "PBR 寫實": metallic-roughness, normal, occlusion, emissive.
                texture_entry(5),
                sampler_entry(6),
                texture_entry(7),
                sampler_entry(8),
                texture_entry(9),
                sampler_entry(10),
                texture_entry(11),
                sampler_entry(12),
            ],
        });
        // "PBR 寫實" characters: the shared light (environment and lights).
        let lighting_layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("character lighting"),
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
                sampler_entry(1),
                wgpu::BindGroupLayoutEntry {
                    binding: 2,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Buffer {
                        ty: wgpu::BufferBindingType::Uniform,
                        has_dynamic_offset: false,
                        min_binding_size: None,
                    },
                    count: None,
                },
                wgpu::BindGroupLayoutEntry {
                    binding: 3,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Buffer {
                        ty: wgpu::BufferBindingType::Storage { read_only: true },
                        has_dynamic_offset: false,
                        min_binding_size: None,
                    },
                    count: None,
                },
                wgpu::BindGroupLayoutEntry {
                    binding: 4,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Buffer {
                        ty: wgpu::BufferBindingType::Uniform,
                        has_dynamic_offset: false,
                        min_binding_size: None,
                    },
                    count: None,
                },
                // Main-light shadows: static map, dynamic map, comparison
                // sampler, `Shadow` (see shader.wgsl).
                pbr::renderer::depth_entry(5),
                pbr::renderer::depth_entry(6),
                wgpu::BindGroupLayoutEntry {
                    binding: 7,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Sampler(wgpu::SamplerBindingType::Comparison),
                    count: None,
                },
                wgpu::BindGroupLayoutEntry {
                    binding: 8,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Buffer {
                        ty: wgpu::BufferBindingType::Uniform,
                        has_dynamic_offset: false,
                        min_binding_size: None,
                    },
                    count: None,
                },
            ]
            .into_iter()
            // The lamps' shadow maps (11, 12).
            .chain(lamp_fx::layout_entries())
            // The reflection probe (20, 21).
            .chain(reflection::layout_entries())
            // Ray-traced reflections: the props' hit table (30, rt_props.rs).
            .chain(ray_query.then(rt_props::layout_entry))
            .chain(ray_query.then_some(wgpu::BindGroupLayoutEntry {
                binding: 9,
                visibility: wgpu::ShaderStages::FRAGMENT,
                ty: wgpu::BindingType::AccelerationStructure { vertex_return: false },
                count: None,
            }))
            .collect::<Vec<_>>(),
        });
        // MToon characters: group 2 holds only the shadows.
        let shadow_layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("character shadows"),
            entries: &[
                // Main-light shadows: static map, dynamic map, comparison
                // sampler, `Shadow` (see shader.wgsl).
                pbr::renderer::depth_entry(5),
                pbr::renderer::depth_entry(6),
                wgpu::BindGroupLayoutEntry {
                    binding: 7,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Sampler(wgpu::SamplerBindingType::Comparison),
                    count: None,
                },
                wgpu::BindGroupLayoutEntry {
                    binding: 8,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Buffer {
                        ty: wgpu::BufferBindingType::Uniform,
                        has_dynamic_offset: false,
                        min_binding_size: None,
                    },
                    count: None,
                },
                // The sky's SH (`env`): MToon characters' environment light.
                wgpu::BindGroupLayoutEntry {
                    binding: 2,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Buffer {
                        ty: wgpu::BufferBindingType::Uniform,
                        has_dynamic_offset: false,
                        min_binding_size: None,
                    },
                    count: None,
                },
                // The feature props' lamps (`Lamps`).
                wgpu::BindGroupLayoutEntry {
                    binding: 10,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Buffer {
                        ty: wgpu::BufferBindingType::Uniform,
                        has_dynamic_offset: false,
                        min_binding_size: None,
                    },
                    count: None,
                },
            ]
            .into_iter()
            // The lamps' shadow maps (11, 12).
            .chain(lamp_fx::layout_entries())
            .chain(ray_query.then_some(wgpu::BindGroupLayoutEntry {
                binding: 9,
                visibility: wgpu::ShaderStages::FRAGMENT,
                ty: wgpu::BindingType::AccelerationStructure { vertex_return: false },
                count: None,
            }))
            .collect::<Vec<_>>(),
        });
        let screen_gi = screen_gi::ScreenGi::new(&device, &queue);
        let reflection = reflection::Reflection::new(&device);
        let pbr_layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("character pbr"),
            bind_group_layouts: &[Some(&scene_layout), Some(&draw_layout), Some(&lighting_layout), Some(&screen_gi.apply_layout)],
            immediate_size: 0,
        });
        let pbr_shader = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("character pbr"),
            source: wgpu::ShaderSource::Wgsl(pbr_shader_source(ray_query).into()),
        });
        let mesh_layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("mesh"),
            bind_group_layouts: &[Some(&scene_layout), Some(&draw_layout), Some(&shadow_layout), Some(&screen_gi.apply_layout)],
            immediate_size: 0,
        });
        // Characters into their shadow map: groups 0 and 1 only.
        let shadow_mesh_layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("mesh shadow"),
            bind_group_layouts: &[Some(&scene_layout), Some(&draw_layout)],
            immediate_size: 0,
        });
        let mesh_shader = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("mesh"),
            source: wgpu::ShaderSource::Wgsl(character_shader_source(ray_query).into()),
        });

        // Mipmap generation pipelines.
        let mip_layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("mip"),
            entries: &[texture_entry(0)],
        });
        let mip_pipeline_layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("mip"),
            bind_group_layouts: &[Some(&mip_layout)],
            immediate_size: 0,
        });
        let mip_shader = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("mip"),
            source: wgpu::ShaderSource::Wgsl(include_str!("mipmap.wgsl").into()),
        });
        let mip_pipeline = |entry: &str| {
            device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
                label: Some("mip"),
                layout: Some(&mip_pipeline_layout),
                vertex: wgpu::VertexState {
                    module: &mip_shader,
                    entry_point: Some("vs_fullscreen"),
                    compilation_options: Default::default(),
                    buffers: &[],
                },
                primitive: wgpu::PrimitiveState::default(),
                depth_stencil: None,
                multisample: wgpu::MultisampleState::default(),
                fragment: Some(wgpu::FragmentState {
                    module: &mip_shader,
                    entry_point: Some(entry),
                    compilation_options: Default::default(),
                    targets: &[Some(wgpu::ColorTargetState {
                        format: TEXTURE_FORMAT,
                        blend: None,
                        write_mask: wgpu::ColorWrites::ALL,
                    })],
                }),
                multiview_mask: None,
                cache: None,
            })
        };
        let mip_plain = mip_pipeline("fs_mip_plain");
        let mip_weighted = mip_pipeline("fs_mip_weighted");

        let lamp_effects = lamp_fx::LampFx::new(&device);
        let lamps = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("prop lamps"),
            size: 16 + pbr::LIGHT_SIZE * MAX_LAMPS as u64,
            usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        let globals = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("globals"),
            size: std::mem::size_of::<GlobalsUniform>() as u64,
            usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });

        let solid = |rgba: [u8; 4]| {
            let texture = device.create_texture_with_data(
                &queue,
                &wgpu::TextureDescriptor {
                    label: Some("solid"),
                    size: wgpu::Extent3d {
                        width: 1,
                        height: 1,
                        depth_or_array_layers: 1,
                    },
                    mip_level_count: 1,
                    sample_count: 1,
                    dimension: wgpu::TextureDimension::D2,
                    format: TEXTURE_FORMAT,
                    usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST,
                    view_formats: &[],
                },
                wgpu::util::TextureDataOrder::LayerMajor,
                &rgba,
            );
            texture.create_view(&wgpu::TextureViewDescriptor::default())
        };
        // White where a material has no texture, magenta where one failed to load.
        let white = solid([255, 255, 255, 255]);
        let magenta = solid([255, 0, 255, 255]);

        // Copying a finished image onto a window surface: one texture, one sampler.
        let blit_layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("blit"),
            entries: &[texture_entry(0), sampler_entry(1)],
        });
        let blit_sampler = device.create_sampler(&wgpu::SamplerDescriptor {
            label: Some("blit"),
            address_mode_u: wgpu::AddressMode::ClampToEdge,
            address_mode_v: wgpu::AddressMode::ClampToEdge,
            mag_filter: wgpu::FilterMode::Linear,
            min_filter: wgpu::FilterMode::Linear,
            ..Default::default()
        });

        // The distance map takes sample 0 of the multisampled distance
        // target instead of the average.
        let sample0_layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("distance sample 0"),
            entries: &[wgpu::BindGroupLayoutEntry {
                binding: 0,
                visibility: wgpu::ShaderStages::FRAGMENT,
                ty: wgpu::BindingType::Texture {
                    sample_type: wgpu::TextureSampleType::Float { filterable: false },
                    view_dimension: wgpu::TextureViewDimension::D2,
                    multisampled: true,
                },
                count: None,
            }],
        });
        let sample0_pipeline = {
            let shader = device.create_shader_module(wgpu::ShaderModuleDescriptor {
                label: Some("distance sample 0"),
                source: wgpu::ShaderSource::Wgsl(include_str!("sample0.wgsl").into()),
            });
            let layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
                label: Some("distance sample 0"),
                bind_group_layouts: &[Some(&sample0_layout)],
                immediate_size: 0,
            });
            device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
                label: Some("distance sample 0"),
                layout: Some(&layout),
                vertex: wgpu::VertexState {
                    module: &shader,
                    entry_point: Some("vs_fullscreen"),
                    compilation_options: Default::default(),
                    buffers: &[],
                },
                primitive: wgpu::PrimitiveState::default(),
                depth_stencil: None,
                multisample: wgpu::MultisampleState::default(),
                fragment: Some(wgpu::FragmentState {
                    module: &shader,
                    entry_point: Some("fs_sample0"),
                    compilation_options: Default::default(),
                    targets: &[Some(wgpu::ColorTargetState {
                        format: DISTANCE_FORMAT,
                        blend: None,
                        write_mask: wgpu::ColorWrites::ALL,
                    })],
                }),
                multiview_mask: None,
                cache: None,
            })
        };

        let specific = device
            .features()
            .contains(wgpu::Features::TEXTURE_ADAPTER_SPECIFIC_FORMAT_FEATURES);
        let msaa_supported: Vec<u32> = [1, 2, 4, 8, 16]
            .into_iter()
            .filter(|&count| {
                count == 1
                    || count == 4
                    || specific && [SCENE_FORMAT, PART_FORMAT, DISTANCE_FORMAT, DEPTH_FORMAT].iter().all(|&format| {
                        adapter
                            .get_texture_format_features(format)
                            .flags
                            .sample_count_supported(count)
                    })
            })
            .collect();
        // `YUGODO_GPU_TIMER=0` turns GPU timing off (for comparisons).
        let timer_allowed = std::env::var_os("YUGODO_GPU_TIMER").is_none_or(|v| v != "0");
        let timer = (timer_allowed
            && device.features().contains(wgpu::Features::TIMESTAMP_QUERY))
        .then(|| fx::GpuTimer::new(&device, &queue, 96));

        let device_probe = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("alpha probe"),
            size: 256,
            usage: wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::MAP_READ,
            mapped_at_creation: false,
        });
        // The pixel under the mouse in the ID debug views.
        let pick_buffer = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("debug view pick"),
            size: 256,
            usage: wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::MAP_READ,
            mapped_at_creation: false,
        });
        let mut gpu = Gpu {
            output: crate::output::Output::default(),
            panel_tap: crate::panel_direct::Tap::default(),
            raw_adapter: adapter,
            device,
            queue,
            adapter: summary,
            errors,
            scene_layout,
            draw_layout,
            mesh_layout,
            mesh_shader,
            pbr_layout,
            pbr_shader,
            lighting_layout,
            pbr_pipelines: HashMap::new(),
            proc_textures: HashMap::new(),
            shadow_layout,
            lamp_fx: lamp_effects,
            lamps,
            prop_lamps: Vec::new(),
            lamps_version: 0,
            shadow_mesh_layout,
            shadow_pipeline: None,
            city_shadow_pipeline: None,
            atmosphere: None,
            stage: None,
            stage_look: None,
            stage_offscreen: false,
            sun_color: Vec3::ONE,
            city_tracker: Default::default(),
            shadow_mode: ShadowMode::from_env(),
            ray_query,
            rt_props: rt_props::RtProps::new(),
            rt_gi: None,
            deferred: None,
            pipelines: HashMap::new(),
            warmed: Arc::new(Mutex::new(Vec::new())),
            warming: std::collections::HashSet::new(),
            msaa_supported,
            timer,
            checkpoints: match std::env::var("YUGODO_GPU_SEGMENTS").as_deref() {
                Ok("0") => false,
                Ok("1") => true,
                _ => info.backend != wgpu::Backend::Vulkan,
            },
            post: [None, None, None, None],
            mip_layout,
            mip_plain,
            mip_weighted,
            globals,
            samplers: HashMap::new(),
            white,
            magenta,
            blit_layout,
            blit_sampler,
            sample0_layout,
            sample0_pipeline,
            targets: [None, None, None, None],
            screen: None,
            screen_models: (0, 0),
            screen_cull: true,
            crowd_in_style: false,
            window_shadow_plan: None,
            merged_props: Vec::new(),
            screen_split: [0.0; 2],
            transparent: false,
            probe_buffer: device_probe,
            probe_state: Arc::new(std::sync::atomic::AtomicU8::new(PROBE_IDLE)),
            probe_alpha: None,
            debug_view: 0,
            auto_grade: false,
            debug_pass: None,
            debug_pick: None,
            debug_pick_value: None,
            pick_buffer,
            pick_state: Arc::new(std::sync::atomic::AtomicU8::new(PROBE_IDLE)),
            scene_pbr: None,
            screen_gi,
            reflection,
        };
        gpu.mesh_pipelines(SAMPLE_COUNT);
        gpu.check("pipeline creation")?;
        Ok(gpu)
    }

    /// Pose a model: a new joint palette (same order as at upload) and the
    /// active morph targets per stream (target index, weight). Takes effect
    /// in the next frame drawn with this model.
    pub fn set_pose(
        &self,
        model: &GpuModel,
        palette: Option<&[Mat4]>,
        morphs: Option<&[Vec<(u32, f32)>]>,
    ) {
        if let Some(palette) = palette
            && palette.len() == model.palette_len
            && !palette.is_empty()
        {
            self.queue
                .write_buffer(&model.palette_buffer, 0, bytemuck::cast_slice(palette));
            model.palette_written();
        }
        if let Some(morphs) = morphs {
            let mut table = vec![0u32; model.stream_morphs.len().max(1) * ACTIVE_STRIDE];
            for (stream, active) in morphs.iter().enumerate().take(model.stream_morphs.len()) {
                let Some((_, target_count)) = model.stream_morphs[stream] else {
                    continue;
                };
                let row = &mut table[stream * ACTIVE_STRIDE..(stream + 1) * ACTIVE_STRIDE];
                let mut count = 0usize;
                for &(target, weight) in active.iter().take(MAX_ACTIVE_MORPHS) {
                    if target < target_count && weight.is_finite() && weight != 0.0 {
                        row[1 + count * 2] = target;
                        row[2 + count * 2] = weight.to_bits();
                        count += 1;
                    }
                }
                row[0] = count as u32;
            }
            self.queue
                .write_buffer(&model.morph_active, 0, bytemuck::cast_slice(&table));
        }
    }

    /// Tell a character model which row it is (its slot in the part ID, for
    /// per-character shaders) and how to shade it: "PBR 寫實" values when
    /// `shader` chose that, MToon otherwise. Cheap when nothing changed;
    /// call it whenever the settings may have.
    pub fn set_character(&self, model: &GpuModel, slot: usize, shader: &fx::shaders::CharacterShader, probe: Option<ProbeLight>) {
        let wanted = match &shader.state {
            Some(state) if state.id == fx::pbr_realistic::ID => {
                CharacterUniform::pbr(slot, &fx::pbr_realistic::PbrRealistic::from_state(state))
            }
            // The TOON layer is the character's own, whatever style (or
            // none) goes on top of it.
            _ => CharacterUniform::mtoon_lit(slot, &shader.toon),
        }
        .with_probe(probe);
        // The character's light anchor: about chest height above where it
        // stands (its rest bounds, placed); every scene light is summed
        // there into one direction for the whole character.
        let mut wanted = wanted;
        let (lo, hi) = (model.subject.min, model.subject.max);
        let local = Vec3::new((lo.x + hi.x) * 0.5, lo.y + (hi.y - lo.y) * 0.62, (lo.z + hi.z) * 0.5);
        let anchor = model.placement().transform_point3(local);
        if anchor.is_finite() && !character_anchor_disabled() {
            wanted.g = [anchor.x, anchor.y, anchor.z, 1.0];
        }
        if let Ok(mut current) = model.character.lock()
            && *current != wanted
        {
            *current = wanted;
            self.queue.write_buffer(&model.character_buffer, 0, bytemuck::bytes_of(&wanted));
        }
    }

    /// The instanced crowd and riders lit by the scene like the cast (the
    /// shade side from the environment and the baked volume where they
    /// stand), keeping their slot and per-person recolours. Classic MToon
    /// showed the authored shade colour unlit at full strength: VRoid skin
    /// and dresses have a pink shade (0.97, 0.81, 0.86), so a street mostly
    /// in shadow, seen through the windows, came out pink. MToon only
    /// ("PBR 寫實" is per cast row).
    pub fn set_crowd_character(&self, model: &GpuModel, shader: &fx::shaders::CharacterShader) {
        let light = shader.toon;
        if let Ok(mut current) = model.character.lock() {
            let mut wanted = CharacterUniform::mtoon_lit(0, &light);
            wanted.a[0] = current.a[0];
            wanted.palette_stride = current.palette_stride;
            if *current != wanted {
                *current = wanted;
                self.queue.write_buffer(&model.character_buffer, 0, bytemuck::bytes_of(&wanted));
            }
        }
    }

    /// Draw a feature prop (uploaded with [`Gpu::upload_scene`]) with the
    /// glTF PBR shader, so its `material` roughness and normal maps show:
    /// the shared lights and sky, no character fill or rim, neutral offsets.
    pub fn shade_prop_pbr(&self, model: &GpuModel) {
        if let Ok(mut current) = model.character.lock() {
            let mut wanted = *current;
            wanted.a[1] = 1.0;
            wanted.a[2] = pbr::pre_exposure(1.0);
            wanted.a[3] = 1.0;
            wanted.b = [0.0, 0.0, 1.0, 1.0];
            wanted.c[0] = 0.0;
            wanted.c[1] = 0.0;
            if *current != wanted {
                *current = wanted;
                self.queue.write_buffer(&model.character_buffer, 0, bytemuck::bytes_of(&wanted));
            }
        }
    }

    /// Generated `material` textures on the GPU: count and bytes (with mips).
    pub fn procedural_textures(&self) -> (usize, u64) {
        (self.proc_textures.len(), self.proc_textures.values().map(|t| t.2).sum())
    }

    /// Stop sharing the generated textures `drop` names (the texture
    /// streamer moved them to another size; models still drawing them keep
    /// them alive until they are rebuilt).
    pub fn forget_procedural_textures(&mut self, drop: impl Fn(&str) -> bool) {
        self.proc_textures.retain(|name, _| !drop(name));
    }

    /// Put an unposed model at `offset` (world metres): its rest palette
    /// moved there. Posed models get the offset from their pose instead.
    pub fn place(&self, model: &GpuModel, offset: Vec3) {
        self.place_at(model, Mat4::from_translation(offset));
    }

    /// Put an unposed model where `placement` (file space to world) says.
    pub fn place_at(&self, model: &GpuModel, placement: Mat4) {
        if self.place_scene(model, placement) {
            return;
        }
        let palette: Vec<Mat4> = model.rest_palette.iter().map(|m| placement * *m).collect();
        self.set_pose(model, Some(&palette), None);
        model.set_placement(placement);
    }

    /// The closest sample count to `wanted` this adapter supports, rounding down.
    pub fn msaa_samples(&self, wanted: u32) -> u32 {
        self.msaa_supported
            .iter()
            .copied()
            .filter(|&count| count <= wanted.max(1))
            .max()
            .unwrap_or(1)
    }

    /// Whether frames are timed on the GPU (the device has timestamp queries).
    pub fn has_gpu_timer(&self) -> bool {
        self.timer.is_some()
    }

    /// The mesh pipelines for one sample count (MToon, and "PBR 寫實" when a
    /// character uses it), built on first use.
    fn mesh_pipelines(&mut self, samples: u32) {
        self.take_warmed();
        if !self.pipelines.contains_key(&samples) {
            let built = self.build_mesh_pipelines(samples, false);
            self.pipelines.insert(samples, built);
        }
    }

    fn pbr_character_pipelines(&mut self, samples: u32) {
        self.take_warmed();
        if !self.pbr_pipelines.contains_key(&samples) {
            let built = self.build_mesh_pipelines(samples, true);
            self.pbr_pipelines.insert(samples, built);
        }
    }

    /// Take the pipelines a worker thread finished.
    fn take_warmed(&mut self) {
        let done = std::mem::take(&mut *self.warmed.lock().unwrap_or_else(|p| p.into_inner()));
        for (key, pbr, built) in done {
            self.warming.remove(&(key, pbr));
            let table = if pbr { &mut self.pbr_pipelines } else { &mut self.pipelines };
            table.entry(key).or_insert(built);
        }
    }

    /// Build the debug views' mesh pipelines (`debug_view::PIPELINES_KEY`)
    /// for every kind of pass the window already draws, on a worker
    /// thread: with all the views compiled in they take minutes on DX12,
    /// which would stop the window. True once they are all there (then a
    /// debug view, and the texture streamer's feedback, draws at once).
    pub fn warm_debug_pipelines(&mut self) -> bool {
        self.take_warmed();
        let plain = |k: &u32| k & (crate::debug_view::PIPELINES_KEY | crate::debug_view::ADDITIVE_KEY) == 0;
        let mut wanted: Vec<(u32, bool)> = self.pipelines.keys().filter(|k| plain(k)).map(|k| (k | crate::debug_view::PIPELINES_KEY, false)).collect();
        wanted.extend(self.pbr_pipelines.keys().filter(|k| plain(k)).map(|k| (k | crate::debug_view::PIPELINES_KEY, true)));
        let missing: Vec<(u32, bool)> = wanted
            .into_iter()
            .filter(|(k, pbr)| !(if *pbr { &self.pbr_pipelines } else { &self.pipelines }).contains_key(k))
            .collect();
        if missing.is_empty() {
            return true;
        }
        for (key, pbr) in missing {
            if !self.warming.insert((key, pbr)) {
                continue;
            }
            let parts = self.pipeline_parts();
            let out = self.warmed.clone();
            let spawned = std::thread::Builder::new().name("debug pipelines".into()).spawn(move || {
                let built = parts.build(key, pbr);
                out.lock().unwrap_or_else(|p| p.into_inner()).push((key, pbr, built));
            });
            if spawned.is_err() {
                self.warming.remove(&(key, pbr));
            }
        }
        false
    }

    /// Characters into the dynamic shadow map: depth only, both faces,
    /// slope-scaled bias, cut-outs alpha tested in `fs_shadow`.
    fn ensure_shadow_pipeline(&mut self) {
        if self.shadow_pipeline.is_some() {
            return;
        }
        let attributes = [
            wgpu::VertexAttribute { format: wgpu::VertexFormat::Float32x3, offset: 0, shader_location: 0 },
            wgpu::VertexAttribute { format: wgpu::VertexFormat::Float32x3, offset: 12, shader_location: 1 },
            wgpu::VertexAttribute { format: wgpu::VertexFormat::Float32x2, offset: 24, shader_location: 2 },
            wgpu::VertexAttribute { format: wgpu::VertexFormat::Uint16x4, offset: 32, shader_location: 3 },
            wgpu::VertexAttribute { format: wgpu::VertexFormat::Float32x4, offset: 40, shader_location: 4 },
        ];
        // The same pipeline with the city's view (`vs_shadow_city`).
        let make = |label: &str, entry: &str| self.device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
            label: Some(label),
            layout: Some(&self.shadow_mesh_layout),
            vertex: wgpu::VertexState {
                module: &self.mesh_shader,
                entry_point: Some(entry),
                compilation_options: Default::default(),
                buffers: &[Some(wgpu::VertexBufferLayout {
                    array_stride: std::mem::size_of::<Vertex>() as u64,
                    step_mode: wgpu::VertexStepMode::Vertex,
                    attributes: &attributes,
                })],
            },
            primitive: wgpu::PrimitiveState { cull_mode: None, ..Default::default() },
            depth_stencil: Some(wgpu::DepthStencilState {
                format: pbr::SHADOW_FORMAT,
                depth_write_enabled: Some(true),
                depth_compare: Some(wgpu::CompareFunction::LessEqual),
                stencil: wgpu::StencilState::default(),
                bias: wgpu::DepthBiasState { constant: 2, slope_scale: 2.0, clamp: 0.01 },
            }),
            multisample: wgpu::MultisampleState::default(),
            fragment: Some(wgpu::FragmentState {
                module: &self.mesh_shader,
                entry_point: Some("fs_shadow"),
                compilation_options: Default::default(),
                targets: &[],
            }),
            multiview_mask: None,
            cache: None,
        });
        let (characters, city) = (make("mesh shadow", "vs_shadow"), make("city shadow", "vs_shadow_city"));
        self.shadow_pipeline = Some(characters);
        self.city_shadow_pipeline = Some(city);
    }

    fn build_mesh_pipelines(&self, samples: u32, pbr: bool) -> Vec<wgpu::RenderPipeline> {
        self.pipeline_parts().build(samples, pbr)
    }

    /// What building mesh pipelines needs, cloned (wgpu handles), so a
    /// worker thread can build them without the GPU lock.
    fn pipeline_parts(&self) -> MeshPipelineParts {
        MeshPipelineParts {
            device: self.device.clone(),
            mesh_layout: self.mesh_layout.clone(),
            mesh_shader: self.mesh_shader.clone(),
            pbr_layout: self.pbr_layout.clone(),
            pbr_shader: self.pbr_shader.clone(),
        }
    }
}

/// The handles [`MeshPipelineParts::build`] uses.
struct MeshPipelineParts {
    device: wgpu::Device,
    mesh_layout: wgpu::PipelineLayout,
    mesh_shader: wgpu::ShaderModule,
    pbr_layout: wgpu::PipelineLayout,
    pbr_shader: wgpu::ShaderModule,
}

impl MeshPipelineParts {
    fn build(&self, samples: u32, pbr: bool) -> Vec<wgpu::RenderPipeline> {
        // The deferred renderer's shading pass (deferred::PIPELINE_KEY): one
        // sample, opaque and cut-out tested "equal" against the G-buffer's
        // depth without writing it (each pixel shaded once).
        // Debug views that add up in the part target (overdraw, shading
        // cost; crate::debug_view::ADDITIVE_KEY).
        let additive_part = samples & crate::debug_view::ADDITIVE_KEY != 0;
        let debug_views = additive_part || samples & crate::debug_view::PIPELINES_KEY != 0;
        let (samples, equal_depth) = deferred::pipeline_key(samples);
        let (layout, module, fragment) = if pbr {
            (&self.pbr_layout, &self.pbr_shader, "fs_pbr")
        } else {
            (&self.mesh_layout, &self.mesh_shader, "fs_main")
        };
        let vertex_attributes = [
            wgpu::VertexAttribute {
                format: wgpu::VertexFormat::Float32x3,
                offset: 0,
                shader_location: 0,
            },
            wgpu::VertexAttribute {
                format: wgpu::VertexFormat::Float32x3,
                offset: 12,
                shader_location: 1,
            },
            wgpu::VertexAttribute {
                format: wgpu::VertexFormat::Float32x2,
                offset: 24,
                shader_location: 2,
            },
            wgpu::VertexAttribute {
                format: wgpu::VertexFormat::Uint16x4,
                offset: 32,
                shader_location: 3,
            },
            wgpu::VertexAttribute {
                format: wgpu::VertexFormat::Float32x4,
                offset: 40,
                shader_location: 4,
            },
        ];
        let vertex_layout = wgpu::VertexBufferLayout {
            array_stride: std::mem::size_of::<Vertex>() as u64,
            step_mode: wgpu::VertexStepMode::Vertex,
            attributes: &vertex_attributes,
        };
        // The part and distance targets: the shader's alpha is 0 (keep what
        // is behind) or 1 (replace).
        let replace_by_alpha = wgpu::BlendComponent {
            src_factor: wgpu::BlendFactor::SrcAlpha,
            dst_factor: wgpu::BlendFactor::OneMinusSrcAlpha,
            operation: wgpu::BlendOperation::Add,
        };
        let coverage = wgpu::BlendState {
            color: replace_by_alpha,
            alpha: replace_by_alpha,
        };
        let add = wgpu::BlendComponent { src_factor: wgpu::BlendFactor::One, dst_factor: wgpu::BlendFactor::One, operation: wgpu::BlendOperation::Add };
        let part_blend = if additive_part { wgpu::BlendState { color: add, alpha: add } } else { coverage };
        // Occluders of the style's character layer (everything not in the
        // mask; `STYLE_OCCLUDER`): the whole texel (the part ID is premultiplied
        // by the mask) is multiplied by 1 - the surface's opacity. The distance
        // target keeps `coverage` (the shader writes "far" behind opaque pixels).
        let attenuate = wgpu::BlendComponent { src_factor: wgpu::BlendFactor::Zero, dst_factor: wgpu::BlendFactor::OneMinusSrcAlpha, operation: wgpu::BlendOperation::Add };
        let occluder_blend = if additive_part { part_blend } else { wgpu::BlendState { color: attenuate, alpha: attenuate } };
        let mut pipelines = Vec::with_capacity(2 * STYLE_OCCLUDER);
        for (kind, part_blend) in (0..4usize).map(|k| (k, part_blend)).chain((0..4usize).map(|k| (k, occluder_blend))) {
            for double_sided in [false, true] {
                // kind: 0 opaque, 1 cut-out with alpha-to-coverage,
                // 2 blended, 3 blended with depth write.
                // Deferred: blended draws (glass) also leave their own alpha
                // in the HDR target's alpha (1 everywhere else), so the TAA
                // knows what it sees there is not the G-buffer's surface
                // (deferred_taa.wgsl: less history, no trails through panes).
                let blend = (kind >= 2).then_some(if equal_depth {
                    wgpu::BlendState {
                        color: wgpu::BlendState::ALPHA_BLENDING.color,
                        alpha: wgpu::BlendComponent { src_factor: wgpu::BlendFactor::One, dst_factor: wgpu::BlendFactor::One, operation: wgpu::BlendOperation::Min },
                    }
                } else {
                    wgpu::BlendState::ALPHA_BLENDING
                });
                let depth_write = kind != 2 && !(equal_depth && kind < 2);
                pipelines.push(
                    self.device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
                        label: Some("mesh"),
                        layout: Some(layout),
                        vertex: wgpu::VertexState {
                            module,
                            entry_point: Some("vs_main"),
                            compilation_options: Default::default(),
                            buffers: &[Some(vertex_layout.clone())],
                        },
                        primitive: wgpu::PrimitiveState {
                            topology: wgpu::PrimitiveTopology::TriangleList,
                            strip_index_format: None,
                            // glTF: counter-clockwise triangles face the viewer.
                            front_face: wgpu::FrontFace::Ccw,
                            cull_mode: if double_sided {
                                None
                            } else {
                                Some(wgpu::Face::Back)
                            },
                            unclipped_depth: false,
                            polygon_mode: wgpu::PolygonMode::Fill,
                            conservative: false,
                        },
                        depth_stencil: Some(wgpu::DepthStencilState {
                            format: DEPTH_FORMAT,
                            depth_write_enabled: Some(depth_write),
                            // LessEqual, as in Unity and three.js: a later draw at
                            // the same depth lands on top (layered face parts).
                            // Reverse-Z (see `camera::Camera`): nearer is larger.
                            depth_compare: Some(if equal_depth && kind < 2 { wgpu::CompareFunction::Equal } else { wgpu::CompareFunction::GreaterEqual }),
                            stencil: wgpu::StencilState::default(),
                            bias: wgpu::DepthBiasState::default(),
                        }),
                        multisample: wgpu::MultisampleState {
                            count: samples,
                            mask: !0,
                            // Needs more than one sample; without MSAA the
                            // cutoff in the shader alone decides (hard edges).
                            alpha_to_coverage_enabled: kind == 1 && samples > 1,
                        },
                        fragment: Some(wgpu::FragmentState {
                            module,
                            entry_point: Some(fragment),
                            // deferred_apply.wgsl: compile out what this
                            // pipeline never draws (blended paths in the
                            // opaque ones, forward fallbacks in the
                            // deferred shading pass).
                            compilation_options: wgpu::PipelineCompilationOptions {
                                constants: &[
                                    ("SHADE_OPAQUE", if kind < 2 { 1.0 } else { 0.0 }),
                                    ("SHADE_DEFERRED", if equal_depth { 1.0 } else { 0.0 }),
                                    ("SHADE_DEBUG", if debug_views { 1.0 } else { 0.0 }),
                                ],
                                ..Default::default()
                            },
                            targets: &[
                                Some(wgpu::ColorTargetState {
                                    format: SCENE_FORMAT,
                                    blend,
                                    write_mask: wgpu::ColorWrites::ALL,
                                }),
                                Some(wgpu::ColorTargetState {
                                    format: PART_FORMAT,
                                    blend: Some(part_blend),
                                    write_mask: wgpu::ColorWrites::ALL,
                                }),
                                Some(wgpu::ColorTargetState {
                                    format: DISTANCE_FORMAT,
                                    blend: Some(coverage),
                                    write_mask: wgpu::ColorWrites::ALL,
                                }),
                            ],
                        }),
                        multiview_mask: None,
                        cache: None,
                    }),
                );
            }
        }
        pipelines
    }
}

impl Gpu {

    /// Fail if wgpu reported validation or out-of-memory errors since the last check.
    fn check(&self, what: &str) -> Res<()> {
        let mut errors = lock(&self.errors);
        if errors.is_empty() {
            return Ok(());
        }
        let text = errors.join("; ");
        errors.clear();
        Err(format!("GPU error during {what}: {text}"))
    }

    fn sampler(&mut self, desc: SamplerDesc) -> wgpu::Sampler {
        let key: SamplerKey = (desc.mag_nearest, desc.min_nearest, desc.wrap_u, desc.wrap_v);
        if let Some(sampler) = self.samplers.get(&key) {
            return sampler.clone();
        }
        let address = |mode: u8| match mode {
            2 => wgpu::AddressMode::ClampToEdge,
            1 => wgpu::AddressMode::MirrorRepeat,
            _ => wgpu::AddressMode::Repeat,
        };
        let filter = |nearest: bool| {
            if nearest {
                wgpu::FilterMode::Nearest
            } else {
                wgpu::FilterMode::Linear
            }
        };
        // Deliberate deviation from the file: every texture gets a mip chain
        // and linear min filters use it trilinearly with anisotropy, even when
        // the glTF sampler asks for plain LINEAR. UniVRM writes LINEAR for
        // textures that Unity itself samples with mipmaps, and without them a
        // 2048 px face texture shimmers when the whole figure is in frame.
        let all_linear = !desc.mag_nearest && !desc.min_nearest;
        let sampler = self.device.create_sampler(&wgpu::SamplerDescriptor {
            label: Some("texture"),
            address_mode_u: address(desc.wrap_u),
            address_mode_v: address(desc.wrap_v),
            address_mode_w: wgpu::AddressMode::Repeat,
            mag_filter: filter(desc.mag_nearest),
            min_filter: filter(desc.min_nearest),
            mipmap_filter: if desc.min_nearest {
                wgpu::MipmapFilterMode::Nearest
            } else {
                wgpu::MipmapFilterMode::Linear
            },
            anisotropy_clamp: if all_linear { 8 } else { 1 },
            ..Default::default()
        });
        self.samplers.insert(key, sampler.clone());
        sampler
    }

    /// Create the GPU resources for a model: vertex and index buffers, the
    /// joint palette, textures with mipmaps, and one bind group per draw.
    pub fn upload(&mut self, model: &Model) -> Res<GpuModel> {
        guarded("model upload", || self.upload_inner(model, true, 1, 1))
    }

    /// Upload a scene: drawn like a model, but not part of the character
    /// mask (the style's outlines and depth effects leave it alone).
    /// The merged still props the window draws in place of their parts'
    /// draws (see `merged_props`); an empty list draws the parts.
    pub fn set_merged_props(&mut self, props: Vec<std::sync::Arc<GpuModel>>) {
        self.merged_props = props;
    }

    /// Upload a merged still-props model: like [`Gpu::upload_scene`], with
    /// no ray-tracing mesh (its parts' own models are traced).
    pub fn upload_merged(&mut self, model: &Model) -> Res<GpuModel> {
        let mut gpu_model = guarded("merged props upload", || self.upload_inner(model, false, 1, 1))?;
        gpu_model.rt = None;
        Ok(gpu_model)
    }

    pub fn upload_scene(&mut self, model: &Model) -> Res<GpuModel> {
        guarded("scene upload", || self.upload_inner(model, false, 1, 1))
    }

    /// The feature props' lamps this frame (world space, radiance relative
    /// to the main light): the [`MAX_LAMPS`] strongest are kept, for MToon
    /// (written here) and for the PBR light lists (see `scene_pbr`).
    /// Returns how many were dropped.
    pub fn set_prop_lamps(&mut self, lamps: Vec<pbr::PunctualLight>) -> usize {
        self.set_lamps(lamps.into_iter().map(Lamp::plain).collect())
    }

    /// The lamps as last set.
    pub fn prop_lamps(&self) -> &[pbr::PunctualLight] {
        &self.prop_lamps
    }

    fn upload_inner(
        &mut self,
        model: &Model,
        character: bool,
        instance_count: u32,
        instance_batch: u32,
    ) -> Res<GpuModel> {
        self.upload_tinted(model, character, instance_count, instance_batch, None)
    }

    /// [`Gpu::upload_inner`], with per-person recolours (the mixed crowd):
    /// `tints` gives each material's class (shader.wgsl `tint_class`) and
    /// 1 / its average luminance (`tint_scale`), and
    /// every instance's palette gets one more matrix at its end holding the
    /// four class colours (left for the caller to write).
    fn upload_tinted(
        &mut self,
        model: &Model,
        character: bool,
        instance_count: u32,
        instance_batch: u32,
        tints: Option<&[(u32, f32)]>,
    ) -> Res<GpuModel> {
        // In the style's character mask: characters, not the crowd.
        let in_style = character && (instance_count <= 1 || self.crowd_in_style);
        let started = Instant::now();
        let mut warnings = Vec::new();

        // Vertex streams and one shared index buffer.
        let streams: Vec<wgpu::Buffer> = model
            .streams
            .iter()
            .map(|stream| {
                self.device
                    .create_buffer_init(&wgpu::util::BufferInitDescriptor {
                        label: Some("vertices"),
                        contents: bytemuck::cast_slice(&stream.vertices),
                        usage: wgpu::BufferUsages::VERTEX,
                    })
            })
            .collect();
        let total_indices: usize = model.draws.iter().map(|d| d.indices.len()).sum();
        if total_indices > u32::MAX as usize {
            return Err("model has too many indices".to_string());
        }
        let mut all_indices: Vec<u32> = Vec::with_capacity(total_indices);
        let mut index_ranges: Vec<Range<u32>> = Vec::with_capacity(model.draws.len());
        for draw in &model.draws {
            let start = all_indices.len() as u32;
            all_indices.extend_from_slice(&draw.indices);
            index_ranges.push(start..all_indices.len() as u32);
        }
        let index_buffer = self
            .device
            .create_buffer_init(&wgpu::util::BufferInitDescriptor {
                label: Some("indices"),
                contents: bytemuck::cast_slice(&all_indices),
                usage: wgpu::BufferUsages::INDEX,
            });

        // Joint palette.
        let identity = [Mat4::IDENTITY];
        let tinted_palette: Vec<Mat4>;
        let palette: &[Mat4] = if model.palette.is_empty() {
            &identity
        } else if tints.is_some() && instance_count > 1 {
            // The recolour matrix after the joints.
            tinted_palette = model.palette.iter().copied().chain([Mat4::ZERO]).collect();
            &tinted_palette
        } else {
            &model.palette
        };
        let palette_bytes = (std::mem::size_of_val(palette) as u64) * u64::from(instance_count);
        let limits = self.device.limits();
        if palette_bytes * 2 > limits.max_storage_buffer_binding_size.min(limits.max_buffer_size) {
            return Err(format!("joint palettes require {palette_bytes} bytes, above the device limit"));
        }
        // Twice as long: the second half is last frame's palette (deferred
        // renderer's motion vectors), the rest pose to begin with.
        let palette_buffer = if instance_count == 1 {
            let doubled: Vec<Mat4> = palette.iter().chain(palette.iter()).copied().collect();
            self.device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
                label: Some("joint palette"),
                contents: bytemuck::cast_slice(&doubled),
                usage: wgpu::BufferUsages::STORAGE | wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::COPY_SRC,
            })
        } else {
            self.device.create_buffer(&wgpu::BufferDescriptor {
                label: Some("instance joint palettes"),
                size: palette_bytes * 2,
                usage: wgpu::BufferUsages::STORAGE | wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::COPY_SRC,
                mapped_at_creation: false,
            })
        };

        // Morph targets: all streams' deltas in one buffer, and a table of
        // the active targets per stream (all empty until expressions arrive).
        let mut morph_bases: Vec<u32> = Vec::with_capacity(model.streams.len());
        let mut all_deltas: Vec<[f32; 4]> = Vec::new();
        let mut stream_morphs = Vec::with_capacity(model.streams.len());
        for stream in &model.streams {
            morph_bases.push(all_deltas.len() as u32);
            match &stream.morph {
                Some(morph) => {
                    all_deltas.extend_from_slice(&morph.deltas);
                    stream_morphs.push(Some((morph.mesh, morph.target_count)));
                }
                None => stream_morphs.push(None),
            }
        }
        // Characters' own occlusion per vertex (vertex_ao.rs), after the
        // deltas, four vertices per vec4; `ao_bases` per stream (u32::MAX:
        // none).
        let mut ao_bases: Vec<u32> = vec![u32::MAX; model.streams.len()];
        if character && instance_count <= 1 {
            let ao_started = Instant::now();
            for (stream, ao) in crate::vertex_ao::model_vertex_ao(model).into_iter().enumerate() {
                let Some(ao) = ao else { continue };
                ao_bases[stream] = all_deltas.len() as u32;
                all_deltas.extend(ao.chunks(4).map(|c| [0, 1, 2, 3].map(|k| c.get(k).copied().unwrap_or(1.0))));
            }
            eprintln!("character AO per vertex: {:.0} ms", ao_started.elapsed().as_secs_f64() * 1000.0);
        }
        if all_deltas.is_empty() {
            all_deltas.push([0.0; 4]);
        }
        let morph_deltas = self
            .device
            .create_buffer_init(&wgpu::util::BufferInitDescriptor {
                label: Some("morph deltas"),
                contents: bytemuck::cast_slice(&all_deltas),
                usage: wgpu::BufferUsages::STORAGE,
            });
        let morph_active = self
            .device
            .create_buffer_init(&wgpu::util::BufferInitDescriptor {
                label: Some("active morphs"),
                contents: bytemuck::cast_slice(&vec![0u32; model.streams.len().max(1) * ACTIVE_STRIDE]),
                usage: wgpu::BufferUsages::STORAGE | wgpu::BufferUsages::COPY_DST,
            });
        // Character row 0 with MToon until the window says otherwise.
        let mut character_state = CharacterUniform::mtoon(0);
        if instance_count > 1 {
            character_state.palette_stride = palette.len() as u32;
        }
        let character_buffer = self
            .device
            .create_buffer_init(&wgpu::util::BufferInitDescriptor {
                label: Some("character"),
                contents: bytemuck::bytes_of(&character_state),
                usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
            });
        let scene_group = self.device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("scene"),
            layout: &self.scene_layout,
            entries: &[
                wgpu::BindGroupEntry {
                    binding: 0,
                    resource: self.globals.as_entire_binding(),
                },
                wgpu::BindGroupEntry {
                    binding: 1,
                    resource: palette_buffer.as_entire_binding(),
                },
                wgpu::BindGroupEntry {
                    binding: 2,
                    resource: morph_deltas.as_entire_binding(),
                },
                wgpu::BindGroupEntry {
                    binding: 3,
                    resource: morph_active.as_entire_binding(),
                },
                wgpu::BindGroupEntry {
                    binding: 4,
                    resource: character_buffer.as_entire_binding(),
                },
            ],
        });

        // Which images are needed, and whether their alpha channel means
        // coverage (decides how their mipmaps are filtered).
        let mut image_used: HashMap<usize, bool> = HashMap::new();
        let mut linear_used: std::collections::HashSet<usize> = std::collections::HashSet::new();
        for draw in &model.draws {
            let material = &model.materials[draw.material];
            let opaque = material.alpha_mode == AlphaMode::Opaque;
            for tex in [material.base_tex, material.shade_tex, material.pbr.emissive_tex]
                .into_iter()
                .flatten()
            {
                if let Some(image) = model.textures.get(tex.texture).and_then(|t| t.image) {
                    let any_opaque = image_used.entry(image).or_insert(false);
                    *any_opaque |= opaque;
                }
            }
            // Data textures ("PBR 寫實"): read without the sRGB curve.
            for tex in [material.pbr.metallic_roughness_tex, material.pbr.normal_tex, material.pbr.occlusion_tex]
                .into_iter()
                .flatten()
            {
                if let Some(image) = model.textures.get(tex.texture).and_then(|t| t.image) {
                    image_used.entry(image).or_insert(true);
                    linear_used.insert(image);
                }
            }
        }
        let mut wanted: Vec<usize> = image_used.keys().copied().collect();
        wanted.sort_unstable();

        // Read every image header first. It is cheap, and it lets us refuse
        // oversized textures and stop at a memory budget before any pixel is
        // decoded.
        let max_dimension = self.device.limits().max_texture_dimension_2d;
        let mut plan: Vec<(usize, &[u8])> = Vec::new();
        let mut budget = MAX_TEXTURE_BYTES;
        // Generated `material` textures already on the GPU: shared.
        let mut proc_hits: Vec<(usize, wgpu::TextureView, wgpu::TextureView)> = Vec::new();
        for &image in &wanted {
            let name = &model.images[image].name;
            if let Some((view, linear, _)) = self.proc_textures.get(name) {
                proc_hits.push((image, view.clone(), linear.clone()));
                continue;
            }
            let Some(range) = &model.images[image].range else {
                warnings.push(format!("texture \"{name}\" has no embedded image data"));
                continue;
            };
            let bytes = &model.data[range.clone()];
            match image_dimensions(bytes) {
                Ok((width, height)) => {
                    // RGBA8 with a full mip chain takes 4/3 of the base level.
                    let cost = width as u64 * height as u64 * 4 * 4 / 3;
                    if width == 0 || height == 0 || width > max_dimension || height > max_dimension
                    {
                        warnings.push(format!(
                            "texture \"{name}\" is {width}x{height}; the GPU accepts 1..={max_dimension}"
                        ));
                    } else if cost > budget {
                        warnings.push(format!(
                            "texture \"{name}\" skipped: the model's textures exceed {} MiB",
                            MAX_TEXTURE_BYTES >> 20
                        ));
                    } else {
                        budget -= cost;
                        plan.push((image, bytes));
                    }
                }
                Err(error) => warnings.push(format!("texture \"{name}\": {error}")),
            }
        }

        let mut image_views: HashMap<usize, wgpu::TextureView> = HashMap::new();
        let mut linear_views: HashMap<usize, wgpu::TextureView> = HashMap::new();
        for (image, view, linear) in proc_hits {
            image_views.insert(image, view);
            linear_views.insert(image, linear);
        }
        let mut texture_decode_ms = 0.0;
        // Decode and upload in batches, so that only a few decoded images are
        // in memory at any time.
        for batch in plan.chunks(DECODE_BATCH) {
            let decode_started = Instant::now();
            let jobs: Vec<&[u8]> = batch.iter().map(|&(_, bytes)| bytes).collect();
            let decoded = decode_parallel(&jobs, max_dimension);
            texture_decode_ms += decode_started.elapsed().as_secs_f64() * 1000.0;

            let mut encoder = self
                .device
                .create_command_encoder(&wgpu::CommandEncoderDescriptor {
                    label: Some("mipmaps"),
                });
            for (&(image, _), result) in batch.iter().zip(decoded) {
                let decoded = match result {
                    Ok(decoded) => decoded,
                    Err(error) => {
                        warnings.push(format!("texture \"{}\": {error}", model.images[image].name));
                        continue;
                    }
                };
                let size = wgpu::Extent3d {
                    width: decoded.width,
                    height: decoded.height,
                    depth_or_array_layers: 1,
                };
                let mip_level_count = 32 - decoded.width.max(decoded.height).leading_zeros();
                let texture = self.device.create_texture(&wgpu::TextureDescriptor {
                    label: Some("image"),
                    size,
                    mip_level_count,
                    sample_count: 1,
                    dimension: wgpu::TextureDimension::D2,
                    format: TEXTURE_FORMAT,
                    usage: wgpu::TextureUsages::TEXTURE_BINDING
                        | wgpu::TextureUsages::COPY_DST
                        | wgpu::TextureUsages::RENDER_ATTACHMENT,
                    // Normal / metallic-roughness / occlusion maps are read
                    // through a linear view of the same texture.
                    view_formats: &[wgpu::TextureFormat::Rgba8Unorm],
                });
                self.queue.write_texture(
                    wgpu::TexelCopyTextureInfo {
                        texture: &texture,
                        mip_level: 0,
                        origin: wgpu::Origin3d::ZERO,
                        aspect: wgpu::TextureAspect::All,
                    },
                    &decoded.rgba,
                    wgpu::TexelCopyBufferLayout {
                        offset: 0,
                        bytes_per_row: Some(4 * decoded.width),
                        rows_per_image: Some(decoded.height),
                    },
                    size,
                );
                let pipeline = if image_used[&image] {
                    &self.mip_plain
                } else {
                    &self.mip_weighted
                };
                let level_view = |level: u32| {
                    texture.create_view(&wgpu::TextureViewDescriptor {
                        base_mip_level: level,
                        mip_level_count: Some(1),
                        ..Default::default()
                    })
                };
                for level in 1..mip_level_count {
                    let source = level_view(level - 1);
                    let target = level_view(level);
                    let group = self.device.create_bind_group(&wgpu::BindGroupDescriptor {
                        label: Some("mip"),
                        layout: &self.mip_layout,
                        entries: &[wgpu::BindGroupEntry {
                            binding: 0,
                            resource: wgpu::BindingResource::TextureView(&source),
                        }],
                    });
                    let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                        label: Some("mip"),
                        color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                            view: &target,
                            depth_slice: None,
                            resolve_target: None,
                            ops: wgpu::Operations {
                                load: wgpu::LoadOp::Clear(wgpu::Color::TRANSPARENT),
                                store: wgpu::StoreOp::Store,
                            },
                        })],
                        depth_stencil_attachment: None,
                        timestamp_writes: None,
                        occlusion_query_set: None,
                        multiview_mask: None,
                    });
                    pass.set_pipeline(pipeline);
                    pass.set_bind_group(0, &group, &[]);
                    pass.draw(0..3, 0..1);
                }
                image_views.insert(
                    image,
                    texture.create_view(&wgpu::TextureViewDescriptor::default()),
                );
                if linear_used.contains(&image) {
                    linear_views.insert(
                        image,
                        texture.create_view(&wgpu::TextureViewDescriptor {
                            format: Some(wgpu::TextureFormat::Rgba8Unorm),
                            ..Default::default()
                        }),
                    );
                }
                let name = &model.images[image].name;
                if name.starts_with(crate::texgen::NAME_PREFIX) {
                    let linear = texture.create_view(&wgpu::TextureViewDescriptor {
                        format: Some(wgpu::TextureFormat::Rgba8Unorm),
                        ..Default::default()
                    });
                    let bytes = size.width as u64 * size.height as u64 * 4 * 4 / 3;
                    let view = texture.create_view(&wgpu::TextureViewDescriptor::default());
                    self.proc_textures.insert(name.clone(), (view, linear, bytes));
                }
            }
            self.queue.submit([encoder.finish()]);
        }

        // Per-draw uniforms, packed into one buffer at aligned offsets.
        let alignment = self
            .device
            .limits()
            .min_uniform_buffer_offset_alignment
            .max(1) as usize;
        let uniform_size = std::mem::size_of::<DrawUniform>();
        let stride = uniform_size.div_ceil(alignment) * alignment;
        let mut uniform_bytes = vec![0u8; stride * model.draws.len()];
        // Render debug views: an id per draw (params.w bits) and the
        // material preset code (emissive.w), see crate::debug_view.
        let uids: Vec<u32> = model.draws.iter().map(|_| crate::debug_view::next_uid()).collect();
        for (i, draw) in model.draws.iter().enumerate() {
            let material = &model.materials[draw.material];
            let material_code = crate::debug_view::material_code(
                material
                    .base_tex
                    .and_then(|t| model.textures.get(t.texture))
                    .and_then(|t| t.image)
                    .and_then(|image| model.images.get(image))
                    .map(|image| image.name.as_str()),
            );
            // KHR_texture_transform: uv' = T * R * S * uv, as two matrix rows.
            let (offset, scale, rotation) = match material.base_tex.or(material.shade_tex) {
                Some(tex) => (tex.offset, tex.scale, tex.rotation),
                None => ([0.0, 0.0], [1.0, 1.0], 0.0),
            };
            let (sin, cos) = rotation.sin_cos();
            // Reflection preset and `reflect` (uv rows' w, read by fs_pbr).
            let (reflect_kind, reflect) = reflection::material_reflection(model, material);
            let uniform = DrawUniform {
                base_color: material.base_color,
                shade_color: [
                    material.shade_color[0],
                    material.shade_color[1],
                    material.shade_color[2],
                    // 2: merged still props (shader.wgsl `merged_draw`).
                    if material.name.starts_with(crate::merge::MERGED_PREFIX) { 2.0 } else { 1.0 },
                ],
                uv_row0: [cos * scale[0], -sin * scale[1], offset[0], reflect_kind],
                uv_row1: [sin * scale[0], cos * scale[1], offset[1], reflect],
                params: [
                    material.alpha_cutoff,
                    material.shading_shift,
                    material.shading_toony.clamp(0.0, 1.0),
                    // Debug-view draw id (exact as a float below 2^24).
                    uids[i] as f32,
                ],
                joint_offset: draw.joint_offset,
                alpha_mode: match material.alpha_mode {
                    AlphaMode::Opaque => 0,
                    AlphaMode::Mask => 1,
                    AlphaMode::Blend => 2,
                },
                morph_slot: if model.streams[draw.stream].morph.is_some() {
                    draw.stream as u32
                } else {
                    NO_MORPH
                },
                vertex_count: model.streams[draw.stream].vertices.len() as u32,
                morph_base: morph_bases[draw.stream],
                emissive_mtoon: u32::from(!character),
                // Recolour class and luminance scale (mixed crowd); 0 elsewhere.
                pad: match tints.filter(|_| instance_count > 1).and_then(|t| t.get(draw.material)) {
                    Some(&(class, scale)) => [class, scale.to_bits()],
                    None => [0, 0],
                },
                // Alpha: 1 in the style's mask, 0.75 a character kept out
                // of it (still shaded as one), 0 a prop (shader.wgsl
                // `style_part`).
                part: if character {
                    let mut c = part_color(draw.node);
                    if !in_style {
                        c[3] = 0.75;
                    }
                    c
                } else {
                    [0.0; 4]
                },
                pbr: [
                    material.pbr.metallic,
                    material.pbr.roughness,
                    material.pbr.normal_scale,
                    material.pbr.occlusion_strength,
                ],
                emissive: [material.pbr.emissive[0], material.pbr.emissive[1], material.pbr.emissive[2], material_code as f32],
                has: [
                    material.pbr.metallic_roughness_tex.is_some() as u8 as f32,
                    material.pbr.normal_tex.is_some() as u8 as f32,
                    material.pbr.occlusion_tex.is_some() as u8 as f32,
                    material.pbr.emissive_tex.is_some() as u8 as f32,
                ],
                ao: match ao_bases[draw.stream] {
                    u32::MAX => [0; 4],
                    base => [base, 1, 0, 0],
                },
            };
            uniform_bytes[i * stride..i * stride + uniform_size]
                .copy_from_slice(bytemuck::bytes_of(&uniform));
        }
        let uniform_buffer = self
            .device
            .create_buffer_init(&wgpu::util::BufferInitDescriptor {
                label: Some("draw uniforms"),
                contents: &uniform_bytes,
                usage: wgpu::BufferUsages::UNIFORM,
            });

        let mut draws = Vec::with_capacity(model.draws.len());
        for (i, draw) in model.draws.iter().enumerate() {
            let material = &model.materials[draw.material];
            // Resolve a texture slot to (view, sampler). No texture at all is
            // white, so only the colour factor shows.
            let mut resolve =
                |tex: Option<crate::vrm::TexRef>| -> (wgpu::TextureView, wgpu::Sampler) {
                    let source = tex.and_then(|t| model.textures.get(t.texture));
                    let sampler = self.sampler(source.map(|s| s.sampler).unwrap_or_default());
                    let view = match source {
                        None => self.white.clone(),
                        Some(source) => {
                            match source.image.and_then(|image| image_views.get(&image)) {
                                Some(view) => view.clone(),
                                None => self.magenta.clone(),
                            }
                        }
                    };
                    (view, sampler)
                };
            let (base_view, base_sampler) = resolve(material.base_tex);
            let (shade_view, shade_sampler) = resolve(material.shade_tex);
            let (emissive_view, emissive_sampler) = resolve(material.pbr.emissive_tex);
            let mut resolve_linear = |tex: Option<crate::vrm::TexRef>| -> (wgpu::TextureView, wgpu::Sampler) {
                let source = tex.and_then(|t| model.textures.get(t.texture));
                let sampler = self.sampler(source.map(|s| s.sampler).unwrap_or_default());
                let view = source
                    .and_then(|s| s.image)
                    .and_then(|image| linear_views.get(&image))
                    .cloned()
                    .unwrap_or_else(|| self.white.clone());
                (view, sampler)
            };
            let (mr_view, mr_sampler) = resolve_linear(material.pbr.metallic_roughness_tex);
            let (normal_view, normal_sampler) = resolve_linear(material.pbr.normal_tex);
            let (occlusion_view, occlusion_sampler) = resolve_linear(material.pbr.occlusion_tex);
            let group = self.device.create_bind_group(&wgpu::BindGroupDescriptor {
                label: Some("draw"),
                layout: &self.draw_layout,
                entries: &[
                    wgpu::BindGroupEntry {
                        binding: 0,
                        resource: wgpu::BindingResource::Buffer(wgpu::BufferBinding {
                            buffer: &uniform_buffer,
                            offset: (i * stride) as u64,
                            size: wgpu::BufferSize::new(uniform_size as u64),
                        }),
                    },
                    wgpu::BindGroupEntry {
                        binding: 1,
                        resource: wgpu::BindingResource::TextureView(&base_view),
                    },
                    wgpu::BindGroupEntry {
                        binding: 2,
                        resource: wgpu::BindingResource::Sampler(&base_sampler),
                    },
                    wgpu::BindGroupEntry {
                        binding: 3,
                        resource: wgpu::BindingResource::TextureView(&shade_view),
                    },
                    wgpu::BindGroupEntry {
                        binding: 4,
                        resource: wgpu::BindingResource::Sampler(&shade_sampler),
                    },
                    wgpu::BindGroupEntry { binding: 5, resource: wgpu::BindingResource::TextureView(&mr_view) },
                    wgpu::BindGroupEntry { binding: 6, resource: wgpu::BindingResource::Sampler(&mr_sampler) },
                    wgpu::BindGroupEntry { binding: 7, resource: wgpu::BindingResource::TextureView(&normal_view) },
                    wgpu::BindGroupEntry { binding: 8, resource: wgpu::BindingResource::Sampler(&normal_sampler) },
                    wgpu::BindGroupEntry { binding: 9, resource: wgpu::BindingResource::TextureView(&occlusion_view) },
                    wgpu::BindGroupEntry { binding: 10, resource: wgpu::BindingResource::Sampler(&occlusion_sampler) },
                    wgpu::BindGroupEntry { binding: 11, resource: wgpu::BindingResource::TextureView(&emissive_view) },
                    wgpu::BindGroupEntry { binding: 12, resource: wgpu::BindingResource::Sampler(&emissive_sampler) },
                ],
            });
            draws.push(GpuDraw {
                stream: draw.stream,
                indices: index_ranges[i].clone(),
                group,
                pipeline: pipeline_index(
                    material.alpha_mode,
                    material.z_write,
                    material.double_sided,
                ),
                blended: material.alpha_mode == AlphaMode::Blend,
                queue: material.render_queue,
                order: draw.order,
                center: draw.sort_center,
                uid: uids[i],
                label: material.name.clone(),
            });
        }

        let mut solid_order: Vec<usize> = (0..draws.len()).filter(|&i| !draws[i].blended).collect();
        solid_order.sort_by_key(|&i| (draws[i].queue, draws[i].pipeline, draws[i].order));

        // Wait for the uploads and mipmap passes so that the time reported
        // here is the real cost and the first frame is not charged for it.
        self.device
            .poll(wgpu::PollType::Wait {
                submission_index: None,
                timeout: Some(Duration::from_secs(60)),
            })
            .map_err(|e| format!("GPU did not finish the texture upload: {e}"))?;
        self.check("model upload")?;

        let buffer_bytes = model
            .streams
            .iter()
            .map(|stream| (stream.vertices.len() * std::mem::size_of::<Vertex>()) as u64)
            .sum::<u64>()
            + total_indices as u64 * 4
            + palette_bytes
            + uniform_bytes.len() as u64
            + std::mem::size_of_val(all_deltas.as_slice()) as u64;
        Ok(GpuModel {
            streams,
            instance_count,
            instance_batch,
            scenery: !character,
            style_occluder: !in_style,
            palette_len: palette.len(),
            rest_palette: palette.to_vec(),
            placement: Mutex::new(Mat4::IDENTITY),
            hidden: Mutex::new(Vec::new()),
            shadowless: Mutex::new(Vec::new()),
            offstage: Mutex::new(Vec::new()),
            visible_instances: Mutex::new(None),
            main_hidden: Mutex::new(Vec::new()),
            palette_writes: std::sync::atomic::AtomicU64::new(0),
            palette_copied: std::sync::atomic::AtomicU64::new(u64::MAX),
            gbuffer_bundle: Mutex::new(None),
            palette_buffer,
            palette_half: palette_bytes,
            palette_layout: model.palette_layout.clone(),
            root_transform: model.root_transform,
            morph_active,
            stream_morphs,
            index_buffer,
            stats: UploadStats {
                textures: image_views.len(),
                texture_decode_ms,
                total_ms: started.elapsed().as_secs_f64() * 1000.0,
                draw_calls: draws.len(),
                triangles: total_indices as u64 / 3,
                texture_bytes: MAX_TEXTURE_BYTES - budget,
                buffer_bytes,
            },
            draws,
            solid_order,
            scene_group,
            subject: Subject::of(model),
            warnings,
            pbr: None,
            character: Mutex::new(character_state),
            character_buffer,
            rt: if self.ray_query && !character && instance_count == 1 { rt_props::PropMesh::build(&self.device, model) } else { None },
        })
    }

    fn ensure_targets(&mut self, slot: Slot, width: u32, height: u32, samples: u32, scene_size: (u32, u32)) {
        if self.targets[slot as usize]
            .as_ref()
            .is_some_and(|t| t.width == width && t.height == height && t.samples == samples && t.scene_size == scene_size)
        {
            return;
        }
        // The scene attachments; the finished picture below is width × height.
        let size = wgpu::Extent3d {
            width: scene_size.0,
            height: scene_size.1,
            depth_or_array_layers: 1,
        };
        let attachment =
            |format: wgpu::TextureFormat, sample_count: u32, usage: wgpu::TextureUsages| {
                self.device.create_texture(&wgpu::TextureDescriptor {
                    label: Some("target"),
                    size,
                    mip_level_count: 1,
                    sample_count,
                    dimension: wgpu::TextureDimension::D2,
                    format,
                    usage,
                    view_formats: &[],
                })
            };
        let view = |texture: wgpu::Texture| texture.create_view(&wgpu::TextureViewDescriptor::default());
        // The multisampled distance target is also read (sample 0).
        let msaa_views = (samples > 1).then(|| {
            [SCENE_FORMAT, PART_FORMAT, DISTANCE_FORMAT].map(|format| {
                let usage = if format == DISTANCE_FORMAT {
                    wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::TEXTURE_BINDING
                } else {
                    wgpu::TextureUsages::RENDER_ATTACHMENT
                };
                view(attachment(format, samples, usage))
            })
        });
        let sample0_group = msaa_views.as_ref().map(|views| {
            self.device.create_bind_group(&wgpu::BindGroupDescriptor {
                label: Some("distance sample 0"),
                layout: &self.sample0_layout,
                entries: &[wgpu::BindGroupEntry {
                    binding: 0,
                    resource: wgpu::BindingResource::TextureView(&views[2]),
                }],
            })
        });
        let single = wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::TEXTURE_BINDING;
        let hdr_view = view(attachment(SCENE_FORMAT, 1, single));
        // Forward debug views copy the part ID under the cursor to a readback buffer.
        let part_view = view(attachment(PART_FORMAT, 1, single | wgpu::TextureUsages::COPY_SRC));
        let distance_view = view(attachment(DISTANCE_FORMAT, 1, single));
        // Also read after the scene pass (screen-space occlusion, `screen_gi`).
        let depth = attachment(DEPTH_FORMAT, samples, wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::TEXTURE_BINDING);
        let resolve = self.device.create_texture(&wgpu::TextureDescriptor {
            label: Some("target"),
            size: wgpu::Extent3d { width, height, depth_or_array_layers: 1 },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: COLOR_FORMAT,
            usage: wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::COPY_SRC | wgpu::TextureUsages::TEXTURE_BINDING,
            view_formats: &[],
        });
        let resolve_view = resolve.create_view(&wgpu::TextureViewDescriptor::default());
        let blit_group = self.device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("blit"),
            layout: &self.blit_layout,
            entries: &[
                wgpu::BindGroupEntry {
                    binding: 0,
                    resource: wgpu::BindingResource::TextureView(&resolve_view),
                },
                wgpu::BindGroupEntry {
                    binding: 1,
                    resource: wgpu::BindingResource::Sampler(&self.blit_sampler),
                },
            ],
        });
        // Rows in a texture-to-buffer copy must be padded to 256 bytes.
        let padded_row = (width * 4).div_ceil(wgpu::COPY_BYTES_PER_ROW_ALIGNMENT)
            * wgpu::COPY_BYTES_PER_ROW_ALIGNMENT;
        let readback = self.device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("readback"),
            size: padded_row as u64 * height as u64,
            usage: wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::MAP_READ,
            mapped_at_creation: false,
        });
        self.targets[slot as usize] = Some(Targets {
            width,
            height,
            samples,
            scene_size,
            msaa_views,
            hdr_view,
            part_view,
            distance_view,
            depth_view: depth.create_view(&wgpu::TextureViewDescriptor::default()),
            resolve_view,
            resolve,
            blit_group,
            sample0_group,
            readback,
            padded_row,
        });
    }

    /// Render one frame with the default light and read it back.
    pub fn render(
        &mut self,
        model: &GpuModel,
        view: &View,
        width: u32,
        height: u32,
        background: [u8; 3],
    ) -> Res<Frame> {
        self.render_lit(model, view, &Lighting::default(), width, height, background)
    }

    /// Render one frame with the given light and read it back.
    pub fn render_lit(
        &mut self,
        model: &GpuModel,
        view: &View,
        light: &Lighting,
        width: u32,
        height: u32,
        background: [u8; 3],
    ) -> Res<Frame> {
        self.render_with(model, view, light, width, height, background, SAMPLE_COUNT, &plain_fx())
    }

    /// Render one frame with the given light and MSAA sample count (rounded
    /// down to one the adapter supports) and read it back.
    #[allow(clippy::too_many_arguments)]
    pub fn render_with(
        &mut self,
        model: &GpuModel,
        view: &View,
        light: &Lighting,
        width: u32,
        height: u32,
        background: [u8; 3],
        samples: u32,
        post: &fx::Settings,
    ) -> Res<Frame> {
        self.render_scene(&[model], &model.subject, view, light, width, height, background, samples, post)
    }

    /// Render several models together (already placed side by side), framed
    /// by `subject`, and read the image back.
    #[allow(clippy::too_many_arguments)]
    pub fn render_scene(
        &mut self,
        models: &[&GpuModel],
        subject: &Subject,
        view: &View,
        light: &Lighting,
        width: u32,
        height: u32,
        background: [u8; 3],
        samples: u32,
        post: &fx::Settings,
    ) -> Res<Frame> {
        let samples = self.msaa_samples(samples);
        guarded("rendering", || {
            // Screen-space occlusion and bounced light come from the frame
            // before: a few frames first, so the picture has them settled.
            let warmup = if screen_gi::ScreenGi::wanted(post) { self.screen_gi.warmup } else { 0 };
            for _ in 0..warmup {
                let (encoder, _) = self.encode_scene(
                    Slot::Offscreen,
                    models,
                    subject,
                    view,
                    light,
                    width,
                    height,
                    background,
                    samples,
                    post,
                    None,
                    None,
                    None,
                )?;
                self.queue.submit([encoder.finish()]);
            }
            let (encoder, _) = self.encode_scene(
                Slot::Offscreen,
                models,
                subject,
                view,
                light,
                width,
                height,
                background,
                samples,
                post,
                None,
                None,
                None,
            )?;
            self.read_back(Slot::Offscreen, encoder)
        })
    }

    /// One frame exactly as the window draws its 3D area (the window's
    /// targets, culling, crowd runs, reflection probe and post-processing;
    /// no surface, no user interface), timed on the GPU. Waits for the
    /// GPU and returns each timed pass in milliseconds (`frame span (to
    /// post)` spans the scene encoder; the scene pass's own split is in
    /// `perf::cpu_parts` as `gpu| ...`). For benchmarks
    /// (`tests/bench.rs`); errors when the device cannot time.
    #[allow(clippy::too_many_arguments)]
    pub fn bench_frame(
        &mut self,
        models: &[&GpuModel],
        subject: &Subject,
        view: &View,
        light: &Lighting,
        width: u32,
        height: u32,
        background: [u8; 3],
        samples: u32,
        post: &fx::Settings,
    ) -> Res<Vec<(String, Option<f64>)>> {
        let samples = self.msaa_samples(samples);
        let Some(mut timer) = self.timer.take() else {
            return Err("this device cannot time GPU passes".to_string());
        };
        let result = guarded("benchmark frame", || {
            crate::perf::mark_start();
            self.update_reflection_probe(models, subject, light, background, post);
            crate::perf::mark("bench: probe");
            let (mut encoder, _) = self.encode_scene(
                Slot::Window,
                models,
                subject,
                view,
                light,
                width,
                height,
                background,
                samples,
                post,
                Some(&mut timer),
                None,
                None,
            )?;
            timer.resolve(&mut encoder);
            crate::perf::mark("bench: encode");
            crate::perf::draws::flush();
            let commands = encoder.finish();
            crate::perf::mark("bench: finish");
            self.queue.submit([commands]);
            crate::perf::mark("bench: submit");
            crate::perf::split::after_submit();
            timer.after_submit();
            self.device
                .poll(wgpu::PollType::Wait { submission_index: None, timeout: Some(Duration::from_secs(30)) })
                .map_err(|e| format!("GPU did not finish: {e}"))?;
            timer.collect();
            crate::perf::split::collect();
            Ok(timer.latest().iter().map(|p| (p.name.to_string(), p.ms)).collect())
        });
        self.timer = Some(timer);
        result
    }

    /// GPU memory held by the render targets (both slots), in bytes.
    pub fn target_bytes(&self) -> u64 {
        self.targets
            .iter()
            .flatten()
            .map(|t| {
                let pixels = t.width as u64 * t.height as u64;
                // HDR, part ID and distance: 8 + 4 + 2 bytes, multisampled
                // and single; depth; the finished picture; readback.
                let msaa = if t.samples > 1 { 14 * t.samples as u64 } else { 0 };
                pixels * (msaa + 14 + 4 * t.samples as u64 + 4) + t.padded_row as u64 * t.height as u64
            })
            .sum()
    }

    /// Record the scene pass for one frame into `slot`'s targets. The image
    /// ends up in that slot's resolve texture once the encoder is submitted.
    #[allow(clippy::too_many_arguments)]
    fn encode_scene(
        &mut self,
        slot: Slot,
        models: &[&GpuModel],
        subject: &Subject,
        view: &View,
        light: &Lighting,
        width: u32,
        height: u32,
        background: [u8; 3],
        samples: u32,
        post: &fx::Settings,
        mut timer: Option<&mut fx::GpuTimer>,
        crop: Option<camera::Crop>,
        fixed: Option<camera::Camera>,
    ) -> Res<(wgpu::CommandEncoder, camera::Camera)> {
        // The baked irradiance volume lights the props (gi_volume.rs): no
        // per-frame bounced light this frame.
        let baked_post = self.gi_volume_post(post);
        let post = baked_post.as_ref().unwrap_or(post);
        if width == 0 || height == 0 || width > MAX_IMAGE_SIZE || height > MAX_IMAGE_SIZE {
            return Err(format!(
                "image size {width}x{height} is outside 1..={MAX_IMAGE_SIZE}"
            ));
        }
        // A part of a bigger picture (transparent mode at the desktop's
        // edge): the camera of the whole picture, showing only this part.
        // A prop screen brings its own camera.
        let camera = match (fixed, crop) {
            (Some(fixed), _) => fixed,
            (None, Some(crop)) => camera::camera(subject, view, crop.full[0].max(1), crop.full[1].max(1))?.cropped(crop, width, height),
            (None, None) => camera::camera(subject, view, width, height)?,
        };
        // The deferred renderer (deferred.rs): one sample, the scene at the
        // render scale, the shading pass's own pipelines.
        let deferred_on = self.deferred_wanted(slot, post, crop.is_some(), fixed.is_some(), models.iter().any(|m| m.pbr.is_some()));
        if !deferred_on && matches!(slot, Slot::Window | Slot::Offscreen) {
            self.screen_gi.deferred[slot as usize] = None;
            if let Some(deferred) = self.deferred.as_mut() {
                deferred.idle(slot);
            }
        }
        let samples = if deferred_on { 1 } else { samples };
        let (scene_width, scene_height) = if deferred_on { deferred::render_size(post, width, height) } else { (width, height) };
        let pipeline_samples = if deferred_on { deferred::PIPELINE_KEY } else { samples };
        self.ensure_targets(slot, width, height, samples, (scene_width, scene_height));
        self.mesh_pipelines(pipeline_samples);
        // Render debug view (crate::debug_view): the window's and single
        // pictures'; prop screens and the reflection probe stay final.
        let debug_view = if matches!(slot, Slot::Window | Slot::Offscreen) && (self.debug_view as usize) < crate::debug_view::VIEWS.len() {
            self.debug_view
        } else {
            0
        };
        // The ungraded view is the final picture drawn without the grade:
        // only post-processing knows about it.
        let ungraded = debug_view == crate::debug_view::UNGRADED;
        // The raw view: the final picture's light with nothing after the
        // renderer (fx::Settings::raw), the grade bypassed like `ungraded`.
        let raw = debug_view == crate::debug_view::RAW;
        let ungraded = ungraded || raw;
        let debug_view = if ungraded { 0 } else { debug_view };
        // Overdraw and shading cost: the mesh pipelines that add up in the
        // part target.
        let pipeline_samples = if crate::debug_view::additive(debug_view) {
            self.mesh_pipelines(pipeline_samples | crate::debug_view::ADDITIVE_KEY);
            pipeline_samples | crate::debug_view::ADDITIVE_KEY
        } else if debug_view != 0 {
            // The views' code is only in these (debug_view::PIPELINES_KEY).
            self.mesh_pipelines(pipeline_samples | crate::debug_view::PIPELINES_KEY);
            pipeline_samples | crate::debug_view::PIPELINES_KEY
        } else {
            pipeline_samples
        };
        crate::perf::mark("scene: targets");
        crate::perf::draws::who(match slot {
            Slot::Window => 0,
            Slot::Screen => 1,
            Slot::Probe => 2,
            Slot::Offscreen => 3,
        });
        self.update_bake(models, light, post);
        crate::perf::mark("scene: bake");
        // The sun's colour (golden hour) for the MToon globals and PBR lights.
        // Golden only over a city (last frame used the city shadow map), so
        // a lone character keeps its white light.
        self.sun_color = if self.city_tracker.active {
            atmosphere::sun_color(post, light.direction())
        } else if self.stage_look.is_some() {
            // The studio stage's key light: a little cool.
            stage::KEY_COLOR
        } else {
            Vec3::ONE
        };
        // Ray-traced sunlight and reflections on the props (rt_props.rs):
        // this frame's TLAS, before the bind groups that hold it (the window
        // and single pictures; screens and probes reuse it).
        if matches!(slot, Slot::Window | Slot::Offscreen) {
            self.update_rt_props(models, post);
        }
        crate::perf::mark("scene: rt props");
        // Deferred: this frame's jittered camera (TAA); `plain_camera` is
        // what the caller gets back.
        let deferred_frame = if deferred_on { Some(self.deferred_begin(slot, camera, (width, height), post, models)) } else { None };
        let plain_camera = camera;
        let camera = deferred_frame.as_ref().map_or(camera, |f| f.camera);
        let scene_pass = self.prepare_scene(models, subject, &camera, light, samples);
        crate::perf::mark("scene: prepare scene");
        // "PBR 寫實" characters: their pipelines and the shared light.
        let pbr_models: Vec<bool> = models.iter().map(|m| m.pbr.is_none() && m.uses_pbr()).collect();
        let character_light = if pbr_models.contains(&true) {
            self.pbr_character_pipelines(pipeline_samples);
            self.prepare_character_light(models, light, samples)
        } else {
            None
        };
        // Ray-traced bounced light (rt_gi.rs): needs the TLAS and the light.
        self.prepare_rt_gi(slot, post);
        // Character capsules for the contact occlusion (screen_gi.rs).
        self.set_gi_capsules(models);
        // Deferred: what its half-resolution rays bind.
        let rt_inputs = match &deferred_frame {
            Some(frame) => self.deferred_rt_inputs(frame, post),
            None => None,
        };
        // Nothing traced this frame: the shading pass traces itself (1×1
        // stand-ins in group 3).
        if deferred_frame.is_some() && rt_inputs.is_none() {
            self.screen_gi.deferred[slot as usize] = None;
        }
        // The reflection probe as this frame's settings use it.
        self.reflection.write_uniform(&self.queue, post);
        // Shadows of the main light: which maps to draw, their views, and
        // group 2 of the MToon pipelines.
        crate::perf::mark("scene: char light, rt gi");
        let shadow_plan = match (slot, &self.window_shadow_plan) {
            (Slot::Screen, Some(plan)) => plan.reused(),
            _ => {
                let plan = self.plan_shadows(models, subject, &camera, light, post);
                if matches!(slot, Slot::Window) {
                    self.window_shadow_plan = Some(plan.clone());
                }
                plan
            }
        };
        crate::perf::mark("scene: plan shadows");
        // The props' lamps: their shadow faces, and the halos and light
        // cones drawn on the picture after the pass (lamp_fx.rs).
        let lamp_shadow_plan = if matches!(slot, Slot::Screen) && self.window_shadow_plan.is_some() {
            lamp_fx::LampShadowPlan::none()
        } else {
            self.prepare_lamp_shadows(models, post)
        };
        crate::perf::mark("scene: lamp shadows plan");
        let lamp_glow = self.prepare_lamp_glow(slot, &camera, scene_width, scene_height, post);
        crate::perf::mark("scene: lamp glow plan");
        // Screen-space occlusion and bounced light: last frame's result for
        // group 3, and whether to make this frame's after the pass.
        let mut gi_frame = match &self.targets[slot as usize] {
            Some(t) => self.screen_gi.begin(
                &self.device,
                &self.queue,
                slot,
                (&t.depth_view, &t.hdr_view),
                (scene_width, scene_height, samples),
                post,
                self.transparent,
                &self.reflection,
            ),
            None => return Err("render targets are missing".to_string()),
        };
        // The studio stage behind a lone character (stage.rs): the window
        // only, no scene file, no feature props (their city map), no sky.
        let stage_look = self.stage_look.filter(|_| {
            (matches!(slot, Slot::Window) || (matches!(slot, Slot::Offscreen) && self.stage_offscreen))
                && !self.transparent
                && debug_view == 0
                && scene_pass.is_none()
                && shadow_plan.city_view_proj == Mat4::IDENTITY
        });
        if let Some(look) = &stage_look {
            let stage = self.stage.get_or_insert_with(|| stage::Stage::new(&self.device, &self.shadow_layout));
            stage.prepare(&self.device, samples);
            stage.write(&self.queue, look, &camera, subject, models, (scene_width, scene_height));
        }
        // The stage's dark gradient shows rings in 8 bits: dithered when
        // the picture is encoded (fx, +-0.5 of a step).
        let dithered = stage_look.filter(|_| !post.dither).map(|_| fx::Settings { dither: true, ..post.clone() });
        let post = dithered.as_ref().unwrap_or(post);
        let pipelines = &self.pipelines[&pipeline_samples];
        let pbr_pipelines = self.pbr_pipelines.get(&pipeline_samples);
        let Some(targets) = &self.targets[slot as usize] else {
            return Err("render targets are missing".to_string());
        };
        // Sky, haze and shafts after the pass (needs the depth kept): only
        // over a city of feature props (the city shadow map is in use), so
        // a lone character or a scene file looks as before.
        let atmosphere_on = !self.transparent
            && shadow_plan.city_view_proj != Mat4::IDENTITY
            && atmosphere::Atmosphere::wanted(post, scene_pass.is_none());

        // Fixed in the world: the shading stays on the model while the camera orbits.
        let light = light.direction();
        let globals = GlobalsUniform {
            view_proj: camera.view_proj.to_cols_array(),
            light_dir: [light.x, light.y, light.z, 0.0],
            light_color: [self.sun_color.x, self.sun_color.y, self.sun_color.z, 1.0],
            eye: [camera.eye.x, camera.eye.y, camera.eye.z, 1.0],
            light_view_proj: shadow_plan.dynamic_view_proj.to_cols_array(),
            city_view_proj: shadow_plan.city_view_proj.to_cols_array(),
            debug: [
                debug_view as f32,
                crate::debug_view::DEPTH_RANGE,
                post.exposure_ev.clamp(-10.0, 10.0).exp2(),
                crowd::DETAIL_DISTANCE,
            ],
        };
        self.queue
            .write_buffer(&self.globals, 0, bytemuck::bytes_of(&globals));

        // Every model's solid draws first, then the blended draws of all of
        // them: render queue first, then far to near, then file order.
        // (Draw centres are at rest; a model's place is its palette, so the
        // centre is moved by that model's root translation.)
        // `camera: false` parts are left out of camera views; the reflection
        // probe keeps them (a closed room reflects its hidden wall).
        // The window's G-buffer and scene passes draw the merged still props
        // in place of their parts' draws (merge.rs; not with a debug view,
        // which names parts; `YUGODO_NO_PROP_MERGE=1` leaves them out).
        // Shadows, lamps and ray tracing above and below keep `all_models`.
        // The prop screen's picture too (`YUGODO_NO_SCREEN_MERGE=1`: its
        // parts draw themselves there, as before).
        static NO_PROP_MERGE: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
        static NO_SCREEN_MERGE: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
        let merged_slot = match slot {
            Slot::Window => true,
            Slot::Screen => !*NO_SCREEN_MERGE.get_or_init(|| std::env::var_os("YUGODO_NO_SCREEN_MERGE").is_some_and(|v| v == "1")),
            _ => false,
        };
        let merged: Vec<std::sync::Arc<GpuModel>> = if merged_slot
            && self.debug_view == 0
            && !*NO_PROP_MERGE.get_or_init(|| std::env::var_os("YUGODO_NO_PROP_MERGE").is_some_and(|v| v == "1"))
        {
            self.merged_props.clone()
        } else {
            Vec::new()
        };
        let use_merged = !merged.is_empty();
        let all_models = models;
        let main_models: Vec<&GpuModel> = models.iter().copied().chain(merged.iter().map(|m| m.as_ref())).collect();
        let models: &[&GpuModel] = &main_models;
        let pbr_models: Vec<bool> = models.iter().map(|m| m.pbr.is_none() && m.uses_pbr()).collect();
        if matches!(slot, Slot::Window) {
            crate::perf::note("# merged prop models", merged.len() as f64);
        }
        let masks: Vec<Vec<bool>> = models
            .iter()
            .map(|m| {
                let mut mask = if matches!(slot, Slot::Probe) { m.hidden_mask() } else { m.camera_mask() };
                if use_merged && let Ok(hidden) = m.main_hidden.lock() {
                    if mask.len() < hidden.len() {
                        mask.resize(hidden.len(), false);
                    }
                    for (a, b) in mask.iter_mut().zip(hidden.iter()) {
                        *a |= *b;
                    }
                }
                mask
            })
            .collect();
        // Only models the camera can see (each model's box at its place
        // against the frustum, as the prop screen does): most of a room's
        // props are behind or beside the camera. Instanced models (the
        // crowd) and scene files are kept; they are one draw or cull their
        // own. Shadow passes are unaffected.
        // `YUGODO_NO_WINDOW_CULL=1` draws every model in file order, as
        // before (for measuring the difference).
        static NO_WINDOW_CULL: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
        let window_cull = !*NO_WINDOW_CULL.get_or_init(|| std::env::var_os("YUGODO_NO_WINDOW_CULL").is_some_and(|v| v == "1"));
        let in_view: Vec<bool> = {
            let frustum = pbr::Frustum::from_view_proj(camera.view_proj);
            models
                .iter()
                .map(|m| {
                    if !window_cull || !self.screen_cull || m.instance_count > 1 || m.pbr.is_some() {
                        return true;
                    }
                    let s = m.subject.transformed(m.placement());
                    // Skinned models reach past their rest box (arms, hair).
                    let skinned = m.palette_layout.iter().any(|s| matches!(s, crate::model::PaletteSlot::Joint { .. }));
                    let grow = Vec3::splat(if skinned { 0.5 } else { 0.05 });
                    !(s.min.is_finite() && s.max.is_finite()) || frustum.intersects(s.min - grow, s.max + grow)
                })
                .collect()
        };
        if matches!(slot, Slot::Window) {
            crate::perf::note("# models in view", in_view.iter().filter(|v| **v).count() as f64);
            crate::perf::note("# models", models.len() as f64);
        }
        let shown = |m: usize, i: usize| in_view[m] && !masks[m].get(i).copied().unwrap_or(false);
        // Opaque models front to back (nearest point of each placed box;
        // a box around the camera, like the room's walls, is 0), so the
        // depth test rejects what is hidden before it is shaded; the crowd
        // and other instanced models last. Within a model the draws keep
        // their order. Shared by the G-buffer and the scene pass.
        let model_order: Vec<usize> = {
            let mut order: Vec<(usize, f32)> = models
                .iter()
                .enumerate()
                .filter(|(m, _)| in_view[*m])
                .map(|(m, model)| {
                    let s = model.subject.transformed(model.placement());
                    let near = if model.instance_count > 1 || !(s.min.is_finite() && s.max.is_finite()) {
                        f32::MAX
                    } else {
                        (camera.eye.clamp(s.min, s.max) - camera.eye).length()
                    };
                    (m, near)
                })
                .collect();
            if window_cull {
                order.sort_by(|a, b| a.1.total_cmp(&b.1).then(a.0.cmp(&b.0)));
            }
            order.into_iter().map(|(m, _)| m).collect()
        };
        // The window draws only the crowd's people in view (both passes
        // alike: the deferred shading pass needs the G-buffer's depth).
        let visible_runs = matches!(slot, Slot::Window) && window_cull;
        let mut blended: Vec<(usize, usize, f32)> = Vec::new();
        for (m, model) in models.iter().enumerate() {
            let placement = model.placement();
            blended.extend(
                model
                    .draws
                    .iter()
                    .enumerate()
                    .filter(|(i, draw)| draw.blended && shown(m, *i))
                    .map(|(i, draw)| (m, i, (placement.transform_point3(draw.center) - camera.eye).dot(camera.forward))),
            );
        }
        // Blended scene draws join them (glTF BLEND is render queue 3000).
        let scene_blended: Vec<(usize, usize, f32)> = match &scene_pass {
            Some(frame) => models
                .iter()
                .enumerate()
                .filter(|(_, model)| model.pbr.is_some())
                .flat_map(|(m, model)| {
                    self.scene_blended(model, &camera, frame).into_iter().map(move |(i, depth)| (m, i, depth))
                })
                .collect(),
            None => Vec::new(),
        };
        // (model, draw, depth, from the scene)
        let mut blended: Vec<(usize, usize, f32, bool)> = blended
            .into_iter()
            .map(|(m, i, depth)| (m, i, depth, false))
            .chain(scene_blended.into_iter().map(|(m, i, depth)| (m, i, depth, true)))
            .collect();
        let queue_of = |&(m, i, _, scene): &(usize, usize, f32, bool)| if scene { 3000 } else { models[m].draws[i].queue };
        let order_of = |&(m, i, _, scene): &(usize, usize, f32, bool)| if scene { i } else { models[m].draws[i].order };
        blended.sort_by(|a, b| {
            queue_of(a)
                .cmp(&queue_of(b))
                .then(b.2.total_cmp(&a.2))
                .then(a.0.cmp(&b.0))
                .then(order_of(a).cmp(&order_of(b)))
        });

        let mut encoder = self
            .device
            .create_command_encoder(&wgpu::CommandEncoderDescriptor {
                label: Some("frame"),
            });
        crate::perf::mark("scene: gi begin, sort");
        // The whole frame's GPU span (gaps and untimed work included), for
        // the perf numbers; not added to the GPU total.
        // `YUGODO_GPU_SEGMENTS=0`: no frame span and no checkpoints.
        let spans = matches!(slot, Slot::Window) && self.checkpoints;
        let frame_scope = if spans { timer.as_mut().and_then(|t| t.begin(FRAME_SPAN)) } else { None };
        if let Some(writes) = timer.as_ref().and_then(|t| t.writes(frame_scope, true, false)) {
            encoder.begin_compute_pass(&wgpu::ComputePassDescriptor {
                label: Some("frame span begin"),
                timestamp_writes: Some(wgpu::ComputePassTimestampWrites {
                    query_set: writes.query_set,
                    beginning_of_pass_write_index: writes.beginning_of_pass_write_index,
                    end_of_pass_write_index: None,
                }),
            });
        }
        // GPU checkpoints (window frames with a timer): every stage of the
        // encoder timed as `seg: ...`, barriers and unnamed work included.
        let mut segment: Option<fx::timer::Scope> = None;
        let segments = spans;
        if segments {
            gpu_checkpoint(&mut timer, &mut encoder, &mut segment, Some("seg: as builds (blas, tlas)"));
        }
        self.rt_props.encode(&mut encoder);
        if segments {
            gpu_checkpoint(&mut timer, &mut encoder, &mut segment, Some("seg: shadows, lamp shadows"));
        }
        self.encode_shadow_passes(&mut encoder, all_models, &shadow_plan, timer.as_deref_mut());
        crate::perf::mark("scene: shadow passes");
        self.encode_lamp_shadows(&mut encoder, all_models, &lamp_shadow_plan, timer.as_deref_mut());
        crate::perf::mark("scene: lamp shadow passes");
        // Deferred: the G-buffer pre-pass, the half-resolution rays with
        // their accumulation and denoiser, and this frame's occlusion and
        // bounced light on this frame's depth, all before the shading pass.
        if let (Some(frame), Some(deferred)) = (&deferred_frame, self.deferred.as_mut()) {
            // The shading pass's models, in its order (culled, front to
            // back) and the same crowd runs.
            let gb_models: Vec<&GpuModel> = model_order.iter().map(|&m| models[m]).collect();
            let gb_masks: Vec<Vec<bool>> = model_order.iter().map(|&m| masks[m].clone()).collect();
            if segments {
                gpu_checkpoint(&mut timer, &mut encoder, &mut segment, Some("seg: gbuffer"));
            }
            deferred.encode_gbuffer(&self.device, &mut encoder, slot, &gb_models, &gb_masks, &targets.depth_view, timer.as_deref_mut(), visible_runs);
            if segments {
                gpu_checkpoint(&mut timer, &mut encoder, &mut segment, Some("seg: deferred rt, gi"));
            }
            crate::perf::mark("scene: gbuffer");
            deferred.encode_rt(&self.device, &self.queue, &mut encoder, slot, frame, rt_inputs.as_ref(), &targets.depth_view, light, post, timer.as_deref_mut());
            if gi_frame.active {
                let rt = self.rt_gi.as_ref().and_then(|r| r.frame());
                self.screen_gi.encode(&self.queue, &mut encoder, slot, &camera, post, timer.as_deref_mut(), &self.reflection, rt);
                gi_frame = self.screen_gi.begin(
                    &self.device,
                    &self.queue,
                    slot,
                    (&targets.depth_view, &targets.hdr_view),
                    (scene_width, scene_height, samples),
                    post,
                    self.transparent,
                    &self.reflection,
                );
            }
            crate::perf::mark("scene: deferred rt, gi");
        }
        if segments {
            gpu_checkpoint(&mut timer, &mut encoder, &mut segment, Some("seg: scene"));
        }
        let scope = timer.as_mut().and_then(|t| t.begin("scene"));
        if matches!(slot, Slot::Window) && timer.is_some() {
            crate::perf::split::begin(&self.device, &self.queue);
        }
        let group2_sets_out;
        {
            let singles = [&targets.hdr_view, &targets.part_view, &targets.distance_view];
            let clears = [
                // The HDR target is linear: the clear value is given linear.
                wgpu::Color {
                    r: if self.transparent { 0.0 } else { srgb_to_linear(background[0]) },
                    g: if self.transparent { 0.0 } else { srgb_to_linear(background[1]) },
                    b: if self.transparent { 0.0 } else { srgb_to_linear(background[2]) },
                    a: if self.transparent { 0.0 } else { 1.0 },
                },
                wgpu::Color::TRANSPARENT,
                wgpu::Color {
                    r: FAR_DISTANCE,
                    g: 0.0,
                    b: 0.0,
                    a: 0.0,
                },
            ];
            let color_attachments: Vec<Option<wgpu::RenderPassColorAttachment>> = (0..3)
                .map(|i| {
                    let msaa = targets.msaa_views.as_ref().map(|views| &views[i]);
                    // The distance is not averaged: its samples are kept and
                    // sample 0 is copied out after the pass.
                    let keep_samples = msaa.is_some() && i == 2;
                    Some(wgpu::RenderPassColorAttachment {
                        view: msaa.unwrap_or(singles[i]),
                        depth_slice: None,
                        resolve_target: msaa.filter(|_| !keep_samples).map(|_| singles[i]),
                        ops: wgpu::Operations {
                            load: wgpu::LoadOp::Clear(clears[i]),
                            // Only the resolved images are kept.
                            store: if msaa.is_some() && !keep_samples {
                                wgpu::StoreOp::Discard
                            } else {
                                wgpu::StoreOp::Store
                            },
                        },
                    })
                })
                .collect();
            let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                label: Some("scene"),
                color_attachments: &color_attachments,
                depth_stencil_attachment: Some(wgpu::RenderPassDepthStencilAttachment {
                    view: &targets.depth_view,
                    depth_ops: Some(wgpu::Operations {
                        // Reverse-Z: 0 is infinitely far. Deferred: the
                        // G-buffer's depth (tested "equal").
                        load: if deferred_frame.is_some() { wgpu::LoadOp::Load } else { wgpu::LoadOp::Clear(0.0) },
                        // Kept when the screen-space occlusion or the lamp
                        // glow reads it.
                        store: if gi_frame.active || lamp_glow.is_some() || atmosphere_on || deferred_frame.is_some() { wgpu::StoreOp::Store } else { wgpu::StoreOp::Discard },
                    }),
                    stencil_ops: None,
                }),
                timestamp_writes: timer.as_ref().and_then(|t| t.writes(scope, true, true)),
                occlusion_query_set: None,
                multiview_mask: None,
            });
            let mut bound_pipeline = usize::MAX;
            let mut bound_stream = usize::MAX;
            let mut bound_model = usize::MAX;
            // Props and the crowd clear the style's character mask where
            // they cover it; not while a debug view writes its own values
            // into the part target (they need the plain coverage blend).
            let style_occluders = debug_view == 0 || crate::debug_view::shows_style_targets(debug_view);
            // Pipelines of the model last bound: PBR or MToon; the lighting
            // group (2) must be set again after the scene's own draws.
            let mut bound_pbr = false;
            // What group 2 holds: 0 nothing (or the scene's own), 1 the
            // MToon shadows, 2 the PBR characters' light.
            let mut group2 = 0u8;
            let mut group2_sets = 0u32;
            let solid = model_order
                .iter()
                .flat_map(|&m| models[m].solid_order.iter().map(move |&i| Step::Mesh(m, i)))
                .filter(|step| matches!(step, Step::Mesh(m, i) if shown(*m, *i)));
            let scene_steps = scene_pass.iter().flat_map(|_| [Step::SceneSolid, Step::Sky]);
            let blended_steps = blended
                .iter()
                .map(|&(m, i, _, scene)| if scene { Step::SceneBlended(m, i) } else { Step::Mesh(m, i) });
            if let (Some(_), Some(stage)) = (&stage_look, &self.stage) {
                stage.draw(&mut pass, samples, &shadow_plan.mtoon_group);
            }
            for step in solid.chain(scene_steps).chain(blended_steps) {
                let (m, index) = match (step, &scene_pass) {
                    (Step::Mesh(m, index), _) => (m, index),
                    (Step::SceneSolid, Some(frame)) => {
                        for model in models.iter().filter(|model| model.pbr.is_some()) {
                            crate::perf::draws::add(self.draw_scene_solid(&mut pass, model, frame));
                        }
                        // The scene bound its own pipelines and groups.
                        bound_pipeline = usize::MAX;
                        bound_model = usize::MAX;
                        group2 = 0;
                        continue;
                    }
                    (Step::Sky, Some(frame)) => {
                        self.draw_scene_sky(&mut pass, frame);
                        bound_pipeline = usize::MAX;
                        bound_model = usize::MAX;
                        group2 = 0;
                        continue;
                    }
                    (Step::SceneBlended(m, index), Some(_)) => {
                        self.draw_scene_blended(&mut pass, models[m], index);
                        bound_pipeline = usize::MAX;
                        bound_model = usize::MAX;
                        group2 = 0;
                        continue;
                    }
                    _ => continue,
                };
                let model = models[m];
                // "PBR 寫實" when this model uses it and its pipelines and
                // light are ready; MToon otherwise.
                let use_pbr = match (pbr_pipelines, &character_light) {
                    (Some(_), Some(_)) => pbr_models[m],
                    _ => false,
                };
                if m != bound_model {
                    pass.set_bind_group(0, &model.scene_group, &[]);
                    // Group 3 (screen-space occlusion and bounced light);
                    // the PBR scene's own draws use group 3 for its lightmap.
                    pass.set_bind_group(3, &gi_frame.group, &[]);
                    pass.set_index_buffer(model.index_buffer.slice(..), wgpu::IndexFormat::Uint32);
                    bound_model = m;
                    bound_stream = usize::MAX;
                }
                let wanted2 = if use_pbr { 2 } else { 1 };
                if group2 != wanted2 {
                    group2_sets += 1;
                    match (use_pbr, &character_light) {
                        (true, Some(group)) => pass.set_bind_group(2, group, &[]),
                        _ => pass.set_bind_group(2, &shadow_plan.mtoon_group, &[]),
                    }
                    group2 = wanted2;
                }
                let draw = &model.draws[index];
                // Not in the character mask: the pipelines that clear it.
                let wanted_pipeline = draw.pipeline + if style_occluders && model.style_occluder { STYLE_OCCLUDER } else { 0 };
                if wanted_pipeline != bound_pipeline || use_pbr != bound_pbr {
                    match (use_pbr, pbr_pipelines) {
                        (true, Some(set)) => pass.set_pipeline(&set[wanted_pipeline]),
                        _ => pass.set_pipeline(&pipelines[wanted_pipeline]),
                    }
                    bound_pipeline = wanted_pipeline;
                    bound_pbr = use_pbr;
                }
                if draw.stream != bound_stream {
                    pass.set_vertex_buffer(0, model.streams[draw.stream].slice(..));
                    bound_stream = draw.stream;
                }
                crate::perf::split::stamp(
                    &mut pass,
                    if draw.blended {
                        "gpu| blended"
                    } else if model.instance_count > 1 {
                        "gpu| instanced (crowd, traffic)"
                    } else if use_pbr {
                        "gpu| pbr models (props)"
                    } else {
                        "gpu| mtoon models"
                    },
                );
                pass.set_bind_group(1, &draw.group, &[]);
                if visible_runs {
                    model.draw_visible_instances(&mut pass, draw);
                } else {
                    model.draw_instances(&mut pass, draw);
                }
            }
            crate::perf::split::end(&mut pass);
            crate::perf::draws::pass("scene");
            group2_sets_out = group2_sets;
        }
        crate::perf::split::resolve(&mut encoder);

        if matches!(slot, Slot::Window) {
            crate::perf::note("# group 2 sets (main pass)", f64::from(group2_sets_out));
        }
        crate::perf::mark("scene: main pass");
        // Distance map: sample 0 of each pixel.
        if let Some(group) = &targets.sample0_group {
            let scope = timer.as_mut().and_then(|t| t.begin("distance"));
            let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                label: Some("distance sample 0"),
                color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                    view: &targets.distance_view,
                    depth_slice: None,
                    resolve_target: None,
                    ops: wgpu::Operations {
                        load: wgpu::LoadOp::Clear(wgpu::Color::TRANSPARENT),
                        store: wgpu::StoreOp::Store,
                    },
                })],
                depth_stencil_attachment: None,
                timestamp_writes: timer.as_ref().and_then(|t| t.writes(scope, true, true)),
                occlusion_query_set: None,
                multiview_mask: None,
            });
            pass.set_pipeline(&self.sample0_pipeline);
            pass.set_bind_group(0, group, &[]);
            pass.draw(0..3, 0..1);
        }

        if segments {
            gpu_checkpoint(&mut timer, &mut encoder, &mut segment, Some("seg: glow, gi, atmosphere, resolve"));
        }
        // Lamp halos and light cones onto the resolved picture.
        if let Some(glow) = &lamp_glow {
            self.encode_lamp_glow(&mut encoder, &targets.hdr_view, glow, timer.as_deref_mut());
        }

        // This frame's occlusion and bounced light, for the next frame
        // (deferred: made before the shading pass).
        if gi_frame.active && deferred_frame.is_none() {
            let rt = self.rt_gi.as_ref().and_then(|r| r.frame());
            self.screen_gi.encode(&self.queue, &mut encoder, slot, &camera, post, timer.as_deref_mut(), &self.reflection, rt);
        }

        // Sky, distance haze and light shafts (atmosphere.rs), after the
        // bounced light was taken (the haze does not bounce).
        if atmosphere_on && let Some(shadow) = self.sun_shadow_bindings() {
            let frame = atmosphere::AtmosphereFrame {
                hdr: &targets.hdr_view,
                depth: &targets.depth_view,
                samples,
                width: scene_width,
                height: scene_height,
                view_proj: camera.view_proj,
                eye: camera.eye,
                towards_light: light,
                sun_color: self.sun_color,
                sky: scene_pass.is_none(),
                shadow: (&shadow.0, &shadow.1, &shadow.2),
                city_map: shadow_plan.city_view_proj != Mat4::IDENTITY,
            };
            self.atmosphere
                .get_or_insert_with(|| atmosphere::Atmosphere::new(&self.device, SCENE_FORMAT))
                .encode(&self.device, &self.queue, &mut encoder, &frame, post, timer.as_deref_mut());
        }

        crate::perf::mark("scene: glow, gi, atmosphere");
        // Deferred: TAA, temporal upscaling and sharpening into the
        // full-size picture post-processing reads; last frame's palettes.
        if let (Some(frame), Some(deferred)) = (&deferred_frame, self.deferred.as_mut()) {
            deferred.encode_resolve(
                &self.device,
                &self.queue,
                &mut encoder,
                slot,
                frame,
                (&targets.hdr_view, &targets.depth_view, &targets.part_view, &targets.distance_view),
                models,
                post,
                debug_view,
                timer.as_deref_mut(),
            );
            crate::perf::mark("scene: taa");
        }
        // Post-processing's inputs at the output size.
        let full = deferred_frame.as_ref().and_then(|_| self.deferred.as_ref()).and_then(|d| d.outputs(slot));
        let (post_hdr, post_part, post_distance, part_texture) =
            full.unwrap_or((&targets.hdr_view, &targets.part_view, &targets.distance_view, targets.part_view.texture()));
        if segments {
            gpu_checkpoint(&mut timer, &mut encoder, &mut segment, None);
        }
        if let Some(writes) = timer.as_ref().and_then(|t| t.writes(frame_scope, false, true)) {
            encoder.begin_compute_pass(&wgpu::ComputePassDescriptor {
                label: Some("frame span end"),
                timestamp_writes: Some(wgpu::ComputePassTimestampWrites {
                    query_set: writes.query_set,
                    beginning_of_pass_write_index: None,
                    end_of_pass_write_index: writes.end_of_pass_write_index,
                }),
            });
        }
        // Render debug views: the scene targets drawn as the chosen channel
        // instead of post-processing (crate::debug_view); the ID views read
        // back the pixel under the mouse, the others its numbers.
        let debug_metered = models.iter().any(|m| m.scenery) || scene_pass.is_some();
        let debug_grade_depth = deferred_frame.as_ref().and_then(|_| self.deferred.as_ref()).and_then(|d| d.view_depth(slot));
        let debug_inputs = crate::debug_view::Inputs {
            hdr: post_hdr,
            part: post_part,
            distance: post_distance,
            motion: deferred_frame.as_ref().and_then(|_| self.deferred.as_ref()).and_then(|d| d.debug_motion(slot)),
            sun_history: deferred_frame.as_ref().and_then(|_| self.deferred.as_ref()).and_then(|d| d.debug_sun_history(slot)),
            size: (width, height),
            exposure: post.exposure_ev.clamp(-10.0, 10.0).exp2(),
            pick: self.debug_pick.filter(|&(x, y)| crate::debug_view::picks(debug_view) && x < width && y < height),
            post,
            auto_ev: self.post[slot as usize].as_ref().and_then(|p| p.grade_readout()).map(|r| r.auto_ev),
            camera: Some(fx::styles::Camera::from_fov_y(camera.fov_y, width as f32 / height as f32)),
            // (As post-processing is set up below.)
            grade_mode: match slot {
                Slot::Window if debug_metered => fx::GradeMode::Smooth,
                Slot::Offscreen if debug_metered && self.auto_grade => fx::GradeMode::Instant,
                _ => fx::GradeMode::Manual,
            },
            scene_present: debug_metered && !self.transparent,
            grade_view: debug_grade_depth.map(|_| fx::grade::View {
                eye: camera.eye.to_array(),
                forward: camera.forward.to_array(),
                right: camera.right.to_array(),
                up: camera.up.to_array(),
                fov_y: camera.fov_y,
                aspect: width as f32 / height as f32,
            }),
            grade_depth: debug_grade_depth,
        };
        if debug_view == 0
            && matches!(slot, Slot::Window)
            && let Some(pass) = self.debug_pass.as_mut()
        {
            pass.idle();
        }
        if crate::debug_view::uses_pass(debug_view) {
            if matches!(slot, Slot::Window)
                && crate::debug_view::picks(debug_view)
                && let Some((px, py)) = self.debug_pick.filter(|&(x, y)| x < width && y < height)
                && self.pick_state.load(Ordering::Acquire) == PROBE_IDLE
            {
                encoder.copy_texture_to_buffer(
                    wgpu::TexelCopyTextureInfo {
                        texture: part_texture,
                        mip_level: 0,
                        origin: wgpu::Origin3d { x: px, y: py, z: 0 },
                        aspect: wgpu::TextureAspect::All,
                    },
                    wgpu::TexelCopyBufferInfo {
                        buffer: &self.pick_buffer,
                        layout: wgpu::TexelCopyBufferLayout { offset: 0, bytes_per_row: Some(256), rows_per_image: Some(1) },
                    },
                    wgpu::Extent3d { width: 1, height: 1, depth_or_array_layers: 1 },
                );
                self.pick_state.store(PROBE_COPIED, Ordering::Release);
            }
            let pass = self
                .debug_pass
                .get_or_insert_with(|| crate::debug_view::DebugPass::new(&self.device, COLOR_FORMAT));
            pass.encode(&self.device, &self.queue, &mut encoder, &debug_inputs, &targets.resolve_view, debug_view);
            crate::perf::mark("scene: debug view");
            return Ok((encoder, plain_camera));
        }
        // Post-processing: HDR scene (and the style's inputs) into the
        // finished picture.
        // The post difference view's reference picture: this frame's own
        // post-processing draws it (no second set-up to keep in step).
        let debug_reference = (debug_view == crate::debug_view::POST_DIFF).then(|| {
            self.debug_pass
                .get_or_insert_with(|| crate::debug_view::DebugPass::new(&self.device, COLOR_FORMAT))
                .reference_target(&self.device, (width, height))
        });
        let post_fx = self.post[slot as usize]
            .get_or_insert_with(|| fx::PostFx::new(&self.device, COLOR_FORMAT));
        post_fx.set_reference_output(debug_reference);
        // The style's screen-space AO rebuilds positions from the distance
        // map with this camera.
        post_fx.set_camera(Some(fx::styles::Camera::from_fov_y(camera.fov_y, width as f32 / height as f32)));
        // The grade (fx::grade): the window meters and follows over time,
        // single pictures only when asked (`auto_grade`), prop screens and
        // the reflection probe never; the `ungraded` view bypasses it.
        // Only with a scene to meter (props or a scene file): characters
        // alone on the background colour are left as they are.
        let metered = models.iter().any(|m| m.scenery) || scene_pass.is_some();
        // A room around the characters: the character shaders' scene
        // integration (fx `yugo_style_post::SceneMode`), metering and bloom
        // before them. Not on a transparent background (compositing over
        // something else) nor for a lone character.
        post_fx.set_scene_present(metered && !self.transparent);
        post_fx.set_grade_mode(match slot {
            _ if ungraded => fx::GradeMode::Bypass,
            Slot::Window if metered => fx::GradeMode::Smooth,
            Slot::Offscreen if metered && self.auto_grade => fx::GradeMode::Instant,
            _ => fx::GradeMode::Manual,
        });
        // The white balance stays inside the room (fx `wb_region`): the
        // camera finds each pixel's place from the resolved picture's view
        // depth. Only the deferred renderer has one (the forward one's depth
        // is multisampled): forward balances the whole frame.
        let grade_depth = deferred_frame.as_ref().and_then(|_| self.deferred.as_ref()).and_then(|d| d.view_depth(slot));
        post_fx.set_grade_view(grade_depth.map(|_| fx::grade::View {
            eye: camera.eye.to_array(),
            forward: camera.forward.to_array(),
            right: camera.right.to_array(),
            up: camera.up.to_array(),
            fov_y: camera.fov_y,
            aspect: width as f32 / height as f32,
        }));
        post_fx.set_grade_depth(grade_depth);
        if matches!(slot, Slot::Window) {
            post_fx.set_grade_readout(true);
            crate::debug_view::set_grade(post_fx.grade_readout().map(|r| (r.kelvin, r.auto_ev)));
        }
        let raw_post = raw.then(|| post.raw());
        post_fx.encode(
            &self.device,
            &self.queue,
            &mut encoder,
            &fx::Inputs {
                color: post_hdr,
                mask_id: Some(post_part),
                depth: Some(post_distance),
                ao: None,
                velocity: None,
                width,
                height,
            },
            &targets.resolve_view,
            raw_post.as_ref().unwrap_or(post),
            timer,
        );
        crate::perf::mark("scene: post");
        // Debug views of the finished picture (the exposure zones).
        if crate::debug_view::after_post(debug_view) {
            let pass = self
                .debug_pass
                .get_or_insert_with(|| crate::debug_view::DebugPass::new(&self.device, COLOR_FORMAT));
            pass.encode_finished(&self.device, &self.queue, &mut encoder, &debug_inputs, (targets.resolve_view.texture(), &targets.resolve_view), debug_view);
            crate::perf::mark("scene: debug view");
        }
        Ok((encoder, plain_camera))
    }

    /// The live screen texture, `width` × `height` (made, or made again at a
    /// new size). Draws bound to an older texture keep showing that one, so
    /// a size change must rebuild the props that show it.
    pub fn ensure_screen(&mut self, width: u32, height: u32) -> wgpu::TextureView {
        let (width, height) = (width.clamp(16, 2048), height.clamp(16, 2048));
        if let Some(s) = &self.screen
            && s.width == width
            && s.height == height
        {
            return s.view.clone();
        }
        let texture = self.device.create_texture(&wgpu::TextureDescriptor {
            label: Some("prop screen"),
            size: wgpu::Extent3d { width, height, depth_or_array_layers: 1 },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            // Same as the resolve target, so a frame is one texture copy.
            format: COLOR_FORMAT,
            usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST,
            view_formats: &[],
        });
        // Dark until the first picture arrives.
        let dark: Vec<u8> = [8u8, 9, 12, 255].repeat((width * height) as usize);
        self.queue.write_texture(
            wgpu::TexelCopyTextureInfo {
                texture: &texture,
                mip_level: 0,
                origin: wgpu::Origin3d::ZERO,
                aspect: wgpu::TextureAspect::All,
            },
            &dark,
            wgpu::TexelCopyBufferLayout { offset: 0, bytes_per_row: Some(4 * width), rows_per_image: Some(height) },
            wgpu::Extent3d { width, height, depth_or_array_layers: 1 },
        );
        let view = texture.create_view(&wgpu::TextureViewDescriptor::default());
        self.screen = Some(ScreenTexture { texture, view: view.clone(), width, height });
        view
    }

    /// Size of the live screen texture, once made.
    pub fn screen_size(&self) -> Option<(u32, u32)> {
        self.screen.as_ref().map(|s| (s.width, s.height))
    }

    /// Show the live screen texture on the draws of `gpu_model` whose
    /// material is [`SCREEN_MATERIAL`] (`source` is the model it was uploaded
    /// from). They are drawn unlit: the MToon lit and shade colours are both
    /// the picture times `brightness`. Returns how many draws now show it.
    pub fn bind_screen_draws(&mut self, gpu_model: &mut GpuModel, source: &Model, brightness: f32) -> usize {
        let wanted: Vec<usize> = source
            .draws
            .iter()
            .enumerate()
            .filter(|(_, d)| source.materials.get(d.material).is_some_and(|m| m.name == SCREEN_MATERIAL))
            .map(|(i, _)| i)
            .collect();
        if wanted.is_empty() || gpu_model.draws.len() != source.draws.len() {
            return 0;
        }
        let Some(view) = self.screen.as_ref().map(|s| s.view.clone()) else { return 0 };
        let sampler = self.sampler(SamplerDesc { mag_nearest: false, min_nearest: false, wrap_u: 2, wrap_v: 2 });
        let gain = if brightness.is_finite() { brightness.clamp(0.0, 8.0) } else { 1.0 };
        // PBR props (the default): the picture glows (emissive texture) on a
        // dark glossy panel, so lamps and the sun do not light it up.
        let pbr = gpu_model.uses_pbr();
        let face = if pbr { 0.02 } else { gain };
        for &i in &wanted {
            let draw = &source.draws[i];
            let uniform = DrawUniform {
                base_color: [face, face, face, 1.0],
                shade_color: [face, face, face, 1.0],
                uv_row0: [1.0, 0.0, 0.0, 0.0],
                uv_row1: [0.0, 1.0, 0.0, 0.0],
                params: [0.5, 0.0, 1.0, gpu_model.draws[i].uid as f32],
                joint_offset: draw.joint_offset,
                alpha_mode: 0,
                morph_slot: NO_MORPH,
                vertex_count: source.streams[draw.stream].vertices.len() as u32,
                morph_base: 0,
                emissive_mtoon: 0,
                pad: [0; 2],
                part: [0.0; 4],
                pbr: [0.0, if pbr { 0.2 } else { 1.0 }, 1.0, 1.0],
                emissive: if pbr { [gain, gain, gain, 0.0] } else { [0.0; 4] },
                has: [0.0, 0.0, 0.0, if pbr { 1.0 } else { 0.0 }],
                ao: [0; 4],
            };
            let buffer = self.device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
                label: Some("screen draw"),
                contents: bytemuck::bytes_of(&uniform),
                usage: wgpu::BufferUsages::UNIFORM,
            });
            fn texture(binding: u32, view: &wgpu::TextureView) -> wgpu::BindGroupEntry<'_> {
                wgpu::BindGroupEntry { binding, resource: wgpu::BindingResource::TextureView(view) }
            }
            let sampled = |binding: u32| wgpu::BindGroupEntry { binding, resource: wgpu::BindingResource::Sampler(&sampler) };
            let group = self.device.create_bind_group(&wgpu::BindGroupDescriptor {
                label: Some("screen draw"),
                layout: &self.draw_layout,
                entries: &[
                    wgpu::BindGroupEntry { binding: 0, resource: buffer.as_entire_binding() },
                    texture(1, &view),
                    sampled(2),
                    texture(3, &view),
                    sampled(4),
                    texture(5, &self.white),
                    sampled(6),
                    texture(7, &self.white),
                    sampled(8),
                    texture(9, &self.white),
                    sampled(10),
                    texture(11, if pbr { &view } else { &self.white }),
                    sampled(12),
                ],
            });
            gpu_model.draws[i].group = group;
        }
        wanted.len()
    }

    /// Draw the scene from `camera` into the live screen texture (made by
    /// [`Gpu::ensure_screen`]). A screen that sees itself shows the texture
    /// as it was before this frame. Returns the CPU time spent, ms.
    #[allow(clippy::too_many_arguments)]
    pub fn draw_screen(
        &mut self,
        models: &[&GpuModel],
        subject: &Subject,
        camera: camera::Camera,
        light: &Lighting,
        background: [u8; 3],
        samples: u32,
        post: &fx::Settings,
    ) -> Res<f64> {
        let started = Instant::now();
        let Some((width, height)) = self.screen_size() else {
            return Err("the screen texture is missing".to_string());
        };
        let samples = self.msaa_samples(samples);
        let view = View::default();
        // Only what the screen camera can see: each model's box at its place
        // against the camera's frustum (most props of a room are behind or
        // beside a close camera). Instanced models (the crowd) and scenes
        // are kept; they cull their own draws or are one draw.
        let frustum = pbr::Frustum::from_view_proj(camera.view_proj);
        let all_models = models.len();
        let models: Vec<&GpuModel> = models
            .iter()
            .copied()
            .filter(|m| {
                if !self.screen_cull || m.instance_count > 1 || m.pbr.is_some() {
                    return true;
                }
                let s = m.subject.transformed(m.placement());
                // Skinned characters reach past their rest box (arms, hair).
                let skinned = m.palette_layout.iter().any(|s| matches!(s, crate::model::PaletteSlot::Joint { .. }));
                let grow = Vec3::splat(if skinned { 0.5 } else { 0.05 });
                !(s.min.is_finite() && s.max.is_finite()) || frustum.intersects(s.min - grow, s.max + grow)
            })
            .collect();
        self.screen_models = (models.len(), all_models);
        let models = &models[..];
        // The window's look (style, tone, bloom), without the screen-space
        // passes that cost CPU and GPU but barely show in a small picture,
        // and without motion blur (this slot has no previous frame of its own).
        let mut post = post.clone();
        post.ssao = false;
        post.gi = false;
        post.motion_blur = false;
        let post = &post;
        guarded("drawing a prop screen", || {
            let (mut encoder, _) = self.encode_scene(
                Slot::Screen,
                models,
                subject,
                &view,
                light,
                width,
                height,
                background,
                samples,
                post,
                None,
                None,
                Some(camera),
            )?;
            let (Some(targets), Some(screen)) = (&self.targets[Slot::Screen as usize], &self.screen) else {
                return Err("screen targets are missing".to_string());
            };
            encoder.copy_texture_to_texture(
                wgpu::TexelCopyTextureInfo {
                    texture: &targets.resolve,
                    mip_level: 0,
                    origin: wgpu::Origin3d::ZERO,
                    aspect: wgpu::TextureAspect::All,
                },
                wgpu::TexelCopyTextureInfo {
                    texture: &screen.texture,
                    mip_level: 0,
                    origin: wgpu::Origin3d::ZERO,
                    aspect: wgpu::TextureAspect::All,
                },
                wgpu::Extent3d { width, height, depth_or_array_layers: 1 },
            );
            let encoded = started.elapsed().as_secs_f64() * 1000.0;
            self.queue.submit([encoder.finish()]);
            self.screen_split = [encoded, started.elapsed().as_secs_f64() * 1000.0 - encoded];
            Ok(())
        })?;
        Ok(started.elapsed().as_secs_f64() * 1000.0)
    }

    /// The image the window drew last, read back from its render target:
    /// exactly what the 3D area shows. Fails before the window has drawn a
    /// model.
    /// The window's last picture as the renderer computed it, before any
    /// post-processing (`/api/window/frame.pfm`): linear RGB in the scene's
    /// units (1.0 = a white surface under the key light at 0 EV), width ×
    /// height, rows top to bottom. Deferred renderer only.
    pub fn read_window_raw(&mut self) -> Res<(u32, u32, Vec<f32>)> {
        guarded("reading the window's raw light", || {
            let texture = self
                .deferred
                .as_ref()
                .and_then(|d| d.outputs(Slot::Window))
                .map(|o| o.0.texture())
                .ok_or("the raw light needs the deferred renderer and a drawn window frame")?;
            if texture.format() != wgpu::TextureFormat::Rgba16Float {
                return Err(format!("the raw light is in an unexpected format: {:?}", texture.format()));
            }
            let (width, height) = (texture.width(), texture.height());
            let row = (width * 8).div_ceil(wgpu::COPY_BYTES_PER_ROW_ALIGNMENT) * wgpu::COPY_BYTES_PER_ROW_ALIGNMENT;
            let buffer = self.device.create_buffer(&wgpu::BufferDescriptor {
                label: Some("read window raw"),
                size: u64::from(row) * u64::from(height),
                usage: wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::MAP_READ,
                mapped_at_creation: false,
            });
            let mut encoder = self.device.create_command_encoder(&wgpu::CommandEncoderDescriptor { label: Some("read window raw") });
            encoder.copy_texture_to_buffer(
                texture.as_image_copy(),
                wgpu::TexelCopyBufferInfo {
                    buffer: &buffer,
                    layout: wgpu::TexelCopyBufferLayout { offset: 0, bytes_per_row: Some(row), rows_per_image: Some(height) },
                },
                wgpu::Extent3d { width, height, depth_or_array_layers: 1 },
            );
            self.queue.submit([encoder.finish()]);
            let slice = buffer.slice(..);
            let (sender, receiver) = std::sync::mpsc::channel();
            slice.map_async(wgpu::MapMode::Read, move |result| {
                let _ = sender.send(result);
            });
            self.device
                .poll(wgpu::PollType::Wait { submission_index: None, timeout: Some(Duration::from_secs(30)) })
                .map_err(|e| format!("GPU did not finish the copy: {e}"))?;
            match receiver.try_recv() {
                Ok(Ok(())) => {}
                Ok(Err(error)) => return Err(format!("cannot read the raw light back: {error}")),
                Err(_) => return Err("the GPU never delivered the raw light".to_string()),
            }
            let mut rgb = Vec::with_capacity(width as usize * height as usize * 3);
            {
                let mapped = slice.get_mapped_range().map_err(|e| format!("cannot map the raw light: {e}"))?;
                for line in mapped.chunks_exact(row as usize).take(height as usize) {
                    for texel in line[..width as usize * 8].chunks_exact(8) {
                        for c in 0..3 {
                            rgb.push(f16_to_f32(u16::from_le_bytes([texel[c * 2], texel[c * 2 + 1]])));
                        }
                    }
                }
            }
            buffer.unmap();
            self.check("reading the raw light")?;
            Ok((width, height, rgb))
        })
    }

    pub fn read_window(&mut self) -> Res<Frame> {
        guarded("reading the window image", || {
            let encoder = self
                .device
                .create_command_encoder(&wgpu::CommandEncoderDescriptor {
                    label: Some("read window"),
                });
            self.read_back(Slot::Window, encoder)
        })
    }

    /// Copy a slot's resolved image to memory, after the work in `encoder`.
    fn read_back(&mut self, slot: Slot, mut encoder: wgpu::CommandEncoder) -> Res<Frame> {
        let Some(targets) = &self.targets[slot as usize] else {
            return Err("render targets are missing".to_string());
        };
        let (width, height) = (targets.width, targets.height);
        encoder.copy_texture_to_buffer(
            wgpu::TexelCopyTextureInfo {
                texture: &targets.resolve,
                mip_level: 0,
                origin: wgpu::Origin3d::ZERO,
                aspect: wgpu::TextureAspect::All,
            },
            wgpu::TexelCopyBufferInfo {
                buffer: &targets.readback,
                layout: wgpu::TexelCopyBufferLayout {
                    offset: 0,
                    bytes_per_row: Some(targets.padded_row),
                    rows_per_image: Some(height),
                },
            },
            wgpu::Extent3d {
                width,
                height,
                depth_or_array_layers: 1,
            },
        );
        self.queue.submit([encoder.finish()]);

        let slice = targets.readback.slice(..);
        let (sender, receiver) = std::sync::mpsc::channel();
        slice.map_async(wgpu::MapMode::Read, move |result| {
            let _ = sender.send(result);
        });
        self.device
            .poll(wgpu::PollType::Wait {
                submission_index: None,
                timeout: Some(Duration::from_secs(30)),
            })
            .map_err(|e| format!("GPU did not finish the frame: {e}"))?;
        match receiver.try_recv() {
            Ok(Ok(())) => {}
            Ok(Err(error)) => return Err(format!("cannot read the rendered image back: {error}")),
            Err(_) => return Err("the GPU never delivered the rendered image".to_string()),
        }
        let mut rgb = Vec::with_capacity(width as usize * height as usize * 3);
        let mut alpha = Vec::with_capacity(width as usize * height as usize);
        {
            let mapped = slice
                .get_mapped_range()
                .map_err(|e| format!("cannot map the rendered image: {e}"))?;
            for row in mapped
                .chunks_exact(targets.padded_row as usize)
                .take(height as usize)
            {
                for pixel in row[..width as usize * 4].as_chunks::<4>().0 {
                    rgb.extend_from_slice(&pixel[..3]);
                    alpha.push(pixel[3]);
                }
            }
        }
        targets.readback.unmap();
        self.check("rendering")?;
        if rgb.len() != width as usize * height as usize * 3 {
            return Err("the rendered image came back with the wrong size".to_string());
        }
        Ok(Frame { width, height, rgb, alpha, transparent: self.transparent })
    }

    /// Draw one frame into a window's surface texture and submit it. The
    /// caller presents the texture afterwards ([`Presenter::present`]).
    ///
    /// The scene goes into `scene.viewport` only. The whole surface is first
    /// cleared to the scene background (what an empty viewport shows), and
    /// `overlay` (the user interface) is painted over it last.
    ///
    /// With a model, the report carries the camera that was used, so the
    /// window can turn mouse movement into world units.
    pub fn draw_window(
        &mut self,
        presenter: &Presenter,
        frame: &wgpu::SurfaceTexture,
        scene: &WindowScene<'_>,
        overlay: Option<&mut dyn Overlay>,
    ) -> Res<DrawReport> {
        self.stage_look = scene.stage;
        guarded("drawing the window", || {
            self.draw_window_inner(presenter, frame, scene, overlay)
        })
    }

    fn draw_window_inner(
        &mut self,
        presenter: &Presenter,
        frame: &wgpu::SurfaceTexture,
        scene: &WindowScene<'_>,
        mut overlay: Option<&mut dyn Overlay>,
    ) -> Res<DrawReport> {
        // Pick up finished GPU timings from earlier frames.
        let _ = self.device.poll(wgpu::PollType::Poll);
        crate::perf::split::collect();
        if self.probe_state.load(Ordering::Acquire) == PROBE_READY {
            if let Ok(view) = self.probe_buffer.slice(..4).get_mapped_range() {
                self.probe_alpha = Some(view[3]);
            }
            self.probe_buffer.unmap();
            self.probe_state.store(PROBE_IDLE, Ordering::Release);
        }
        // The ID debug views' pixel under the mouse.
        if self.pick_state.load(Ordering::Acquire) == PROBE_READY {
            if let Ok(view) = self.pick_buffer.slice(..4).get_mapped_range() {
                self.debug_pick_value = Some([view[0], view[1], view[2], view[3]]);
            }
            self.pick_buffer.unmap();
            self.pick_state.store(PROBE_IDLE, Ordering::Release);
        }
        let mut timer = self.timer.take();
        if let Some(timer) = &mut timer {
            timer.collect();
        }
        let surface_view = frame
            .texture
            .create_view(&wgpu::TextureViewDescriptor::default());
        let (surface_width, surface_height) = presenter.size();
        let [vx, vy, vw, vh] = scene.viewport;
        // The picture output's fixed size (output.rs), else the viewport's.
        let (width, height) = scene.canvas.unwrap_or((vw, vh));
        let (width, height) = (width.clamp(1, MAX_IMAGE_SIZE), height.clamp(1, MAX_IMAGE_SIZE));
        let samples = self.msaa_samples(scene.samples);
        let mut report = DrawReport {
            samples,
            ..DrawReport::default()
        };
        let models = &scene.models;
        let mut encoder = match (models.is_empty() || vw == 0 || vh == 0, &scene.subject) {
            (false, Some(subject)) => {
                // The reflection probe: one face when the static props
                // changed (its own submit, before this frame's).
                crate::perf::mark("draw: start");
                if !self.transparent {
                    self.update_reflection_probe(models, subject, scene.light, scene.background, scene.post);
                }
                crate::perf::mark("draw: probe");
                let drawn = self.encode_scene(
                    Slot::Window,
                    models,
                    subject,
                    scene.view,
                    scene.light,
                    width,
                    height,
                    scene.background,
                    samples,
                    scene.post,
                    timer.as_mut(),
                    scene.crop,
                    None,
                );
                let (encoder, camera) = match drawn {
                    Ok(drawn) => drawn,
                    Err(error) => {
                        self.timer = timer;
                        return Err(error);
                    }
                };
                report.camera = Some(camera);
                for model in models {
                    let batches = model.instance_count.div_ceil(model.instance_batch);
                    report.draw_calls += model.visible_draws() as u32 * batches;
                    report.triangles += model.stats.triangles * u64::from(model.instance_count);
                }
                encoder
            }
            _ => self
                .device
                .create_command_encoder(&wgpu::CommandEncoderDescriptor {
                    label: Some("frame"),
                }),
        };
        // The probed pixel of the finished picture (transparent mode).
        let probe = scene.probe.map(|(px, py)| (px * width / vw.max(1), py * height / vh.max(1)));
        if let Some((px, py)) = probe
            && report.camera.is_some()
            && px < width
            && py < height
            && self.probe_state.load(Ordering::Acquire) == PROBE_IDLE
            && let Some(targets) = &self.targets[Slot::Window as usize]
        {
            encoder.copy_texture_to_buffer(
                wgpu::TexelCopyTextureInfo {
                    texture: &targets.resolve,
                    mip_level: 0,
                    origin: wgpu::Origin3d { x: px, y: py, z: 0 },
                    aspect: wgpu::TextureAspect::All,
                },
                wgpu::TexelCopyBufferInfo {
                    buffer: &self.probe_buffer,
                    layout: wgpu::TexelCopyBufferLayout {
                        offset: 0,
                        bytes_per_row: Some(256),
                        rows_per_image: Some(1),
                    },
                },
                wgpu::Extent3d { width: 1, height: 1, depth_or_array_layers: 1 },
            );
            self.probe_state.store(PROBE_COPIED, Ordering::Release);
        }
        // The picture output's copy of the finished picture (output.rs).
        if report.camera.is_some()
            && let Some(targets) = &self.targets[Slot::Window as usize]
        {
            self.output.capture(&self.device, &mut encoder, &targets.resolve, targets.width, targets.height);
            self.panel_tap.capture(&self.device, &self.blit_layout, &mut encoder, &targets.blit_group, targets.width, targets.height);
        }
        if let Some(overlay) = overlay.as_deref_mut() {
            let (calls, triangles) = overlay.prepare(&self.device, &self.queue, &mut encoder);
            report.draw_calls += calls;
            report.triangles += triangles;
        }
        // The clear value is given linear for an sRGB surface and encoded otherwise.
        let channel = |value: u8| {
            if presenter.srgb {
                srgb_to_linear(value)
            } else {
                value as f64 / 255.0
            }
        };
        let present_scope = timer.as_mut().and_then(|t| t.begin("present"));
        {
            let mut pass = encoder
                .begin_render_pass(&wgpu::RenderPassDescriptor {
                    label: Some("present"),
                    color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                        view: &surface_view,
                        depth_slice: None,
                        resolve_target: None,
                        ops: wgpu::Operations {
                            load: wgpu::LoadOp::Clear(wgpu::Color {
                                r: if self.transparent { 0.0 } else { channel(scene.background[0]) },
                                g: if self.transparent { 0.0 } else { channel(scene.background[1]) },
                                b: if self.transparent { 0.0 } else { channel(scene.background[2]) },
                                a: if self.transparent { 0.0 } else { 1.0 },
                            }),
                            store: wgpu::StoreOp::Store,
                        },
                    })],
                    depth_stencil_attachment: None,
                    timestamp_writes: timer.as_ref().and_then(|t| t.writes(present_scope, true, true)),
                    occlusion_query_set: None,
                    multiview_mask: None,
                })
                .forget_lifetime();
            let inside = vw > 0
                && vh > 0
                && vx.saturating_add(vw) <= surface_width
                && vy.saturating_add(vh) <= surface_height;
            if inside
                && report.camera.is_some()
                && let Some(targets) = &self.targets[Slot::Window as usize]
            {
                pass.set_viewport(vx as f32, vy as f32, vw as f32, vh as f32, 0.0, 1.0);
                // Transparent mode: the window's alpha is the picture's (an
                // opaque copy here made the whole window black on screen).
                pass.set_pipeline(if self.transparent { &presenter.blit_alpha } else { &presenter.blit });
                pass.set_bind_group(0, &targets.blit_group, &[]);
                pass.draw(0..3, 0..1);
                report.draw_calls += 1;
                report.triangles += 1;
            }
            pass.set_viewport(
                0.0,
                0.0,
                surface_width as f32,
                surface_height as f32,
                0.0,
                1.0,
            );
            if let Some(overlay) = overlay.as_deref() {
                overlay.paint(&mut pass);
            }
        }
        crate::perf::mark("draw: overlay");
        crate::perf::draws::flush();
        if let Some(timer) = &mut timer {
            timer.resolve(&mut encoder);
        }
        let commands = encoder.finish();
        crate::perf::mark("draw: finish");
        self.queue.submit([commands]);
        self.output.after_submit();
        self.panel_tap.after_submit();
        crate::perf::split::after_submit();
        crate::perf::mark("draw: submit");
        if self.probe_state.load(Ordering::Acquire) == PROBE_COPIED {
            self.probe_state.store(PROBE_MAPPING, Ordering::Release);
            let state = self.probe_state.clone();
            self.probe_buffer.slice(..4).map_async(wgpu::MapMode::Read, move |result| {
                state.store(if result.is_ok() { PROBE_READY } else { PROBE_IDLE }, Ordering::Release);
            });
        }
        if self.pick_state.load(Ordering::Acquire) == PROBE_COPIED {
            self.pick_state.store(PROBE_MAPPING, Ordering::Release);
            let state = self.pick_state.clone();
            self.pick_buffer.slice(..4).map_async(wgpu::MapMode::Read, move |result| {
                state.store(if result.is_ok() { PROBE_READY } else { PROBE_IDLE }, Ordering::Release);
            });
        }
        if let Some(timer) = &mut timer {
            timer.after_submit();
            report.passes = timer.latest().to_vec();
            let all: Option<Vec<f64>> =
                report.passes.iter().filter(|p| p.name != FRAME_SPAN && !p.name.starts_with(SEGMENT_PREFIX)).map(|p| p.ms).collect();
            report.gpu_ms = all.filter(|v| !v.is_empty()).map(|v| v.iter().sum());
        }
        self.timer = timer;
        self.check("drawing the window")?;
        Ok(report)
    }
}

/// GPU timer scope spanning a window frame's scene encoder, from the
/// first command to the end of the atmosphere (perf numbers only).
const FRAME_SPAN: &str = "frame span (to post)";

/// Prefix of the GPU checkpoint segments ([`gpu_checkpoint`]); like the
/// frame span they overlap the passes and are not added to the GPU total.
pub const SEGMENT_PREFIX: &str = "seg: ";

/// A GPU checkpoint between a window frame's commands (perf numbers only):
/// ends the open segment and starts `next` with one empty compute pass that
/// writes both timestamps, so every command, barrier and copy between two
/// checkpoints is timed, named or not.
fn gpu_checkpoint(timer: &mut Option<&mut fx::GpuTimer>, encoder: &mut wgpu::CommandEncoder, open: &mut Option<fx::timer::Scope>, next: Option<&'static str>) {
    let Some(t) = timer.as_deref_mut() else { return };
    let previous = open.take();
    let started = next.and_then(|name| t.begin(name));
    let end = t.writes(previous, false, true).and_then(|w| w.end_of_pass_write_index);
    let begin = t.writes(started, true, false).and_then(|w| w.beginning_of_pass_write_index);
    if let Some(writes) = t.writes(started.or(previous), true, true) {
        encoder.begin_compute_pass(&wgpu::ComputePassDescriptor {
            label: Some("perf checkpoint"),
            timestamp_writes: Some(wgpu::ComputePassTimestampWrites {
                query_set: writes.query_set,
                beginning_of_pass_write_index: begin,
                end_of_pass_write_index: end,
            }),
        });
    }
    *open = started;
}

/// What a window frame shows: the scene and where it goes on the surface.
pub struct WindowScene<'a> {
    /// The visible characters, already placed side by side.
    pub models: Vec<&'a GpuModel>,
    /// What the camera frames (all of them, or the posed figure).
    pub subject: Option<Subject>,
    pub view: &'a View,
    pub light: &'a Lighting,
    /// Scene background, sRGB.
    pub background: [u8; 3],
    /// The studio stage behind the characters (stage.rs); none: the plain
    /// background colour.
    pub stage: Option<stage::StageLook>,
    /// Wanted MSAA sample count; rounded down to one the adapter supports.
    pub samples: u32,
    /// Where the scene goes: x, y, width, height in physical pixels.
    pub viewport: [u32; 4],
    /// Post-processing (quality and shader style).
    pub post: &'a fx::Settings,
    /// A pixel of the 3D area (inside the viewport) whose alpha to read
    /// back (see [`Gpu::probe_alpha`]).
    pub probe: Option<(u32, u32)>,
    /// The viewport shows only this part of a bigger picture (transparent
    /// mode where the window stops at the desktop's edge).
    pub crop: Option<camera::Crop>,
    /// Draw the scene at this size instead of the viewport's (the picture
    /// output's fixed size, output.rs); the copy scales it into the viewport.
    pub canvas: Option<(u32, u32)>,
}

/// What was drawn in one window frame.
#[derive(Debug, Clone, Default)]
pub struct DrawReport {
    pub camera: Option<camera::Camera>,
    /// Draw calls of the scene, the copy and the overlay.
    pub draw_calls: u32,
    pub triangles: u64,
    /// MSAA sample count actually used.
    pub samples: u32,
    /// GPU time of a recent frame (all its passes), when the device can time.
    pub gpu_ms: Option<f64>,
    /// GPU time of each pass of that frame.
    pub passes: Vec<fx::PassTiming>,
}

/// Something painted over the whole window after the scene: the user
/// interface. Kept as a trait so this file does not depend on the UI library.
pub trait Overlay {
    /// Upload buffers and textures. Returns the draw calls and triangles the
    /// paint will issue.
    fn prepare(
        &mut self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        encoder: &mut wgpu::CommandEncoder,
    ) -> (u32, u64);
    fn paint(&self, pass: &mut wgpu::RenderPass<'static>);
}

/// What [`Presenter::acquire`] hands back.
pub enum Acquired {
    /// Draw into this, then pass it to [`Presenter::present`].
    Frame(wgpu::SurfaceTexture),
    /// Nothing to draw into right now (minimised, hidden, resizing); try
    /// again on the next frame. The text says why, for the status report.
    Skip(&'static str),
}

/// A window's surface: configuration, vertical sync and the pass that copies
/// a finished image onto it.
///
/// It keeps its own handles to the device and queue, so waiting for the
/// display ([`Presenter::acquire`], [`Presenter::present`]) never holds the
/// shared [`Gpu`] lock.
pub struct Presenter {
    surface: wgpu::Surface<'static>,
    device: wgpu::Device,
    queue: wgpu::Queue,
    config: wgpu::SurfaceConfiguration,
    blit: wgpu::RenderPipeline,
    /// The same copy keeping the picture's alpha (transparent mode).
    blit_alpha: wgpu::RenderPipeline,
    srgb: bool,
    /// The surface can show transparency (premultiplied alpha).
    transparent_capable: bool,
    needs_configure: bool,
}

impl Presenter {
    /// Whether this window can be shown transparent.
    pub fn transparent_capable(&self) -> bool {
        self.transparent_capable
    }

    pub fn new(
        gpu: &Gpu,
        surface: wgpu::Surface<'static>,
        width: u32,
        height: u32,
        vsync: bool,
    ) -> Res<Presenter> {
        guarded("window surface setup", move || {
            let caps = surface.get_capabilities(&gpu.raw_adapter);
            let transparent_capable = caps.alpha_modes.contains(&wgpu::CompositeAlphaMode::PreMultiplied);
            // An 8-bit sRGB format matches the offscreen target exactly. Without
            // one, the copy pass encodes to sRGB itself.
            let format = caps
                .formats
                .iter()
                .copied()
                .find(|format| {
                    matches!(
                        format,
                        wgpu::TextureFormat::Bgra8UnormSrgb | wgpu::TextureFormat::Rgba8UnormSrgb
                    )
                })
                .or_else(|| caps.formats.iter().copied().find(|format| format.is_srgb()))
                .or_else(|| caps.formats.first().copied())
                .ok_or_else(|| {
                    format!("{} cannot present to this window", gpu.adapter.name)
                })?;
            let srgb = format.is_srgb();

            let shader = gpu
                .device
                .create_shader_module(wgpu::ShaderModuleDescriptor {
                    label: Some("blit"),
                    source: wgpu::ShaderSource::Wgsl(include_str!("blit.wgsl").into()),
                });
            let layout = gpu
                .device
                .create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
                    label: Some("blit"),
                    bind_group_layouts: &[Some(&gpu.blit_layout)],
                    immediate_size: 0,
                });
            let pipeline = |label: &str, entry: &str| {
                gpu
                    .device
                    .create_render_pipeline(&wgpu::RenderPipelineDescriptor {
                        label: Some(label),
                        layout: Some(&layout),
                        vertex: wgpu::VertexState {
                            module: &shader,
                            entry_point: Some("vs_fullscreen"),
                            compilation_options: Default::default(),
                            buffers: &[],
                        },
                        primitive: wgpu::PrimitiveState::default(),
                        depth_stencil: None,
                        multisample: wgpu::MultisampleState::default(),
                        fragment: Some(wgpu::FragmentState {
                            module: &shader,
                            entry_point: Some(entry),
                            compilation_options: Default::default(),
                            targets: &[Some(wgpu::ColorTargetState {
                                format,
                                blend: None,
                                write_mask: wgpu::ColorWrites::ALL,
                            })],
                        }),
                        multiview_mask: None,
                        cache: None,
                    })
            };
            let blit = pipeline("blit", if srgb { "fs_copy" } else { "fs_copy_encode" });
            // Transparent mode keeps the picture's alpha (see blit.wgsl).
            let blit_alpha = pipeline("blit alpha", if srgb { "fs_copy_alpha" } else { "fs_copy_encode_alpha" });

            let config = wgpu::SurfaceConfiguration {
                usage: wgpu::TextureUsages::RENDER_ATTACHMENT,
                format,
                color_space: wgpu::SurfaceColorSpace::Auto,
                width,
                height,
                present_mode: present_mode(vsync),
                desired_maximum_frame_latency: 2,
                alpha_mode: if transparent_capable {
                    wgpu::CompositeAlphaMode::PreMultiplied
                } else {
                    wgpu::CompositeAlphaMode::Auto
                },
                view_formats: vec![],
            };
            eprintln!(
                "window surface: {format:?}, alpha modes {:?}, using {:?} ({})",
                caps.alpha_modes,
                config.alpha_mode,
                if transparent_capable { "transparent mode available" } else { "no transparent mode" }
            );
            let presenter = Presenter {
                surface,
                device: gpu.device.clone(),
                queue: gpu.queue.clone(),
                config,
                blit,
                blit_alpha,
                srgb,
                transparent_capable,
                // Configured on the first acquire, once the size is not zero.
                needs_configure: true,
            };
            gpu.check("window surface setup")?;
            Ok(presenter)
        })
    }

    /// Size of the surface in physical pixels.
    pub fn size(&self) -> (u32, u32) {
        (self.config.width, self.config.height)
    }

    /// Size the scene is drawn at: the surface size, capped at the largest
    /// image the renderer makes (a larger window is scaled up by the copy).
    pub fn render_size(&self) -> (u32, u32) {
        (
            self.config.width.clamp(1, MAX_IMAGE_SIZE),
            self.config.height.clamp(1, MAX_IMAGE_SIZE),
        )
    }

    pub fn format(&self) -> wgpu::TextureFormat {
        self.config.format
    }

    /// The device, for drawing code that lives outside this file (the UI).
    pub fn device(&self) -> &wgpu::Device {
        &self.device
    }

    /// Largest texture side the device accepts.
    pub fn max_texture_side(&self) -> usize {
        self.device.limits().max_texture_dimension_2d as usize
    }

    pub fn vsync(&self) -> bool {
        self.config.present_mode == wgpu::PresentMode::AutoVsync
    }

    pub fn resize(&mut self, width: u32, height: u32) {
        if (width, height) != (self.config.width, self.config.height) {
            self.config.width = width;
            self.config.height = height;
            self.needs_configure = true;
        }
    }

    pub fn set_vsync(&mut self, vsync: bool) {
        if vsync != self.vsync() {
            self.config.present_mode = present_mode(vsync);
            self.needs_configure = true;
        }
    }

    /// Get the next surface texture. With vertical sync on, this (or
    /// [`Presenter::present`], depending on the backend) waits for the display.
    pub fn acquire(&mut self) -> Acquired {
        if self.config.width == 0 || self.config.height == 0 {
            return Acquired::Skip("the window has no area");
        }
        if self.needs_configure {
            // No surface texture is alive here: each one is presented or
            // dropped before the next acquire.
            self.surface.configure(&self.device, &self.config);
            self.needs_configure = false;
        }
        match self.surface.get_current_texture() {
            wgpu::CurrentSurfaceTexture::Success(frame) => Acquired::Frame(frame),
            wgpu::CurrentSurfaceTexture::Suboptimal(frame) => {
                // Still usable; reconfigure before the next frame.
                self.needs_configure = true;
                Acquired::Frame(frame)
            }
            wgpu::CurrentSurfaceTexture::Timeout => Acquired::Skip("the display did not respond in time"),
            wgpu::CurrentSurfaceTexture::Occluded => Acquired::Skip("the window is hidden"),
            wgpu::CurrentSurfaceTexture::Outdated => {
                self.needs_configure = true;
                Acquired::Skip("the surface changed")
            }
            wgpu::CurrentSurfaceTexture::Lost => {
                self.needs_configure = true;
                Acquired::Skip("the surface was lost")
            }
            wgpu::CurrentSurfaceTexture::Validation => {
                Acquired::Skip("the surface reported a validation error")
            }
        }
    }

    /// Show a frame that was drawn and submitted.
    pub fn present(&self, frame: wgpu::SurfaceTexture) {
        self.queue.present(frame);
    }
}

/// Which backend a window should try first; `None` leaves the choice to wgpu.
///
/// On Windows that is Direct3D 12. Measured on an RTX 5080 driving a 59.996 Hz
/// display with vertical sync on: Direct3D 12 showed exactly one frame per
/// refresh (16.67 ms), while wgpu's own first choice, Vulkan, took 17.23 ms a
/// frame (58 per second), which repeats a frame about twice a second. Setting
/// `WGPU_BACKEND` overrides this. macOS only has Metal, so nothing to choose.
/// The window's backend on Windows unless `WGPU_BACKEND` says otherwise:
/// DX12 when a DXC is there, else the others (Vulkan). DX12 with FXC is
/// never picked: compiling the mesh shaders with FXC overflows the stack,
/// whatever its size (RTX 2070 and RTX 5080, 2026-12-03), and a stack
/// overflow cannot be caught. `Gpu::for_window` falls back to the others
/// when DX12 with DXC fails (an old DXC: Windows SDK 10.0.18362).
fn window_backends() -> Option<wgpu::Backends> {
    if !cfg!(windows) || std::env::var_os("WGPU_BACKEND").is_some() {
        return None;
    }
    Some(if dxc_path().is_some() {
        wgpu::Backends::DX12
    } else {
        wgpu::Backends::all() - wgpu::Backends::DX12 - wgpu::Backends::GL - wgpu::Backends::BROWSER_WEBGPU
    })
}

/// The "Auto" modes fall back gracefully when the preferred mode is missing.
fn present_mode(vsync: bool) -> wgpu::PresentMode {
    if vsync {
        wgpu::PresentMode::AutoVsync
    } else {
        wgpu::PresentMode::AutoNoVsync
    }
}

/// Encode a frame as an 8-bit RGB PNG.
/// PNG of a frame: RGB, or RGBA (straight alpha, as PNG wants) when the
/// frame has transparent pixels.
pub fn encode_png(frame: &Frame) -> Res<Vec<u8>> {
    use image::ImageEncoder;
    use image::codecs::png::{CompressionType, FilterType, PngEncoder};
    let mut out = Vec::with_capacity(frame.rgb.len() / 4 + 1024);
    let encoder = PngEncoder::new_with_quality(&mut out, CompressionType::Fast, FilterType::Adaptive);
    let transparent = frame.transparent && frame.alpha.len() * 3 == frame.rgb.len();
    if transparent {
        let mut rgba = Vec::with_capacity(frame.alpha.len() * 4);
        for (rgb, &a) in frame.rgb.chunks_exact(3).zip(&frame.alpha) {
            // Premultiplied (in the encoded values) back to straight.
            let un = |c: u8| if a == 0 { 0 } else { ((c as u32 * 255 + a as u32 / 2) / a as u32).min(255) as u8 };
            rgba.extend_from_slice(&[un(rgb[0]), un(rgb[1]), un(rgb[2]), a]);
        }
        encoder
            .write_image(&rgba, frame.width, frame.height, image::ExtendedColorType::Rgba8)
            .map_err(|e| format!("PNG encoding failed: {e}"))?;
    } else {
        encoder
            .write_image(&frame.rgb, frame.width, frame.height, image::ExtendedColorType::Rgb8)
            .map_err(|e| format!("PNG encoding failed: {e}"))?;
    }
    Ok(out)
}

/// An IEEE half float's value (the raw light's texels).
fn f16_to_f32(h: u16) -> f32 {
    let sign = if h & 0x8000 != 0 { -1.0 } else { 1.0 };
    let exp = i32::from((h >> 10) & 0x1f);
    let mant = f32::from(h & 0x3ff);
    sign * match exp {
        0 => mant * (2.0f32).powi(-24),
        31 => if mant == 0.0 { f32::INFINITY } else { f32::NAN },
        _ => (1.0 + mant / 1024.0) * (2.0f32).powi(exp - 15),
    }
}

/// The raw light as a PFM file (little-endian float RGB, rows bottom to top,
/// the way the format stores them).
pub fn encode_pfm(width: u32, height: u32, rgb: &[f32]) -> Vec<u8> {
    let mut out = format!("PF\n{width} {height}\n-1.0\n").into_bytes();
    out.reserve(rgb.len() * 4);
    for y in (0..height as usize).rev() {
        for v in &rgb[y * width as usize * 3..(y + 1) * width as usize * 3] {
            out.extend_from_slice(&v.to_le_bytes());
        }
    }
    out
}

#[cfg(test)]
mod raw_tests {
    #[test]
    fn half_floats_and_pfm() {
        assert_eq!(super::f16_to_f32(0x3c00), 1.0);
        assert_eq!(super::f16_to_f32(0x4000), 2.0);
        assert_eq!(super::f16_to_f32(0x3800), 0.5);
        assert_eq!(super::f16_to_f32(0x0000), 0.0);
        assert!((super::f16_to_f32(0x0001) - 5.96e-8).abs() < 1e-9);
        let pfm = super::encode_pfm(1, 2, &[1.0, 0.0, 0.0, 0.0, 0.0, 2.0]);
        let header = b"PF\n1 2\n-1.0\n";
        assert_eq!(&pfm[..header.len()], header);
        // Bottom row first.
        assert_eq!(&pfm[header.len()..header.len() + 4], &0.0f32.to_le_bytes());
        assert_eq!(&pfm[pfm.len() - 4..], &0.0f32.to_le_bytes());
        // Top row last: its red is 1.
        assert_eq!(&pfm[pfm.len() - 12..pfm.len() - 8], &1.0f32.to_le_bytes());
        assert_eq!(&pfm[header.len() + 8..header.len() + 12], &2.0f32.to_le_bytes());
    }
}
