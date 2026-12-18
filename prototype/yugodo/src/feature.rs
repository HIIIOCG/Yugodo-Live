//! Feature packs: what the AI adds when a customer asks for something in one
//! sentence ("I want a gaming chair my character sits on, and it turns with
//! my body").
//!
//! A feature is plain data (JSON), sent with `POST /api/window/feature` and
//! saved in the workspace. No engine code changes and no files: the AI
//! describes
//!
//! - **props**: objects built from simple shapes (box, cylinder, sphere),
//!   placed in the world or under a character, in groups; a group can
//!   **follow** a character's body (turn with its hips);
//! - **poses**: bone rotations and a hips position that override the
//!   character's motion (sitting, kneeling, arms crossed…), with an optional
//!   turn and "body twist to hips" transfer;
//! - **params**: knobs the customer can turn afterwards. They become an AI
//!   card on the panel (`ai/<feature id>`), and any number in the props or
//!   poses can be written `"$key"` to read that knob.
//!
//! Frames: metres, +Y up, +Z the way the character faces (VRM's normalised
//! frame). Angles in degrees.

use std::collections::BTreeMap;

use glam::{EulerRot, Mat4, Quat, Vec3};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::settings::{AiCard, AiParam};

pub type Res<T> = Result<T, String>;

pub const MAX_FEATURES: usize = 48;
pub const MAX_PROPS: usize = 8;
pub const MAX_PARTS: usize = 128;
pub const MAX_POSES: usize = 8;

/// A number, or `"$key"`: the current value of the feature's parameter.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(untagged)]
pub enum Num {
    Value(f32),
    Param(String),
}

impl Default for Num {
    fn default() -> Self {
        Num::Value(0.0)
    }
}

impl From<f32> for Num {
    fn from(v: f32) -> Self {
        Num::Value(v)
    }
}

impl Num {
    pub fn get(&self, params: &Params) -> f32 {
        match self {
            Num::Value(v) => *v,
            Num::Param(key) => params.get(key.trim_start_matches('$')).copied().unwrap_or(0.0),
        }
    }

    fn check(&self, keys: &[String], what: &str) -> Res<()> {
        match self {
            Num::Value(v) if v.is_finite() => Ok(()),
            Num::Value(_) => Err(format!("{what}: not a finite number")),
            Num::Param(key) => {
                let key = key.strip_prefix('$').ok_or_else(|| format!("{what}: write a parameter as \"$key\""))?;
                if keys.iter().any(|k| k == key) {
                    Ok(())
                } else {
                    Err(format!("{what}: no parameter {key}"))
                }
            }
        }
    }
}

pub type Num3 = [Num; 3];

fn zero3() -> Num3 {
    [Num::Value(0.0), Num::Value(0.0), Num::Value(0.0)]
}

fn one() -> Num {
    Num::Value(1.0)
}

fn get3(v: &Num3, p: &Params) -> Vec3 {
    Vec3::new(v[0].get(p), v[1].get(p), v[2].get(p))
}

/// Parameter values by key (numbers only; booleans are 0/1).
pub type Params = BTreeMap<String, f32>;

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Feature {
    /// Letters, digits, `-` and `_`; also the id of its AI card.
    pub id: String,
    pub title: String,
    /// The customer's sentence this feature came from.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub request: String,
    /// One or two characters for the card's icon box.
    #[serde(default)]
    pub icon: String,
    /// Knobs, drawn as the feature's AI card (same format as AI card params).
    #[serde(default)]
    pub params: Vec<AiParam>,
    #[serde(default)]
    pub props: Vec<Prop>,
    #[serde(default)]
    pub poses: Vec<PoseSpec>,
    /// Characters that walk around the room between stops (see `crate::roam`).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub routines: Vec<crate::roam::RoutineSpec>,
}

/// Where a prop stands.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case", tag = "to")]
pub enum Attach {
    /// World origin (the scene's frame).
    #[default]
    World,
    /// Where character row `row` stands, turning with it.
    Character { row: usize },
    /// On a humanoid bone of character row `row` (a hand holding a cup):
    /// origin at the bone, axes the bone's turn from its rest pose in the
    /// character's frame (+Z forward, left +X), so offsets are measured
    /// as if the character stood in its rest (T) pose.
    Bone { row: usize, bone: BoneRef },
}

impl Attach {
    /// The character row the prop goes with, if any.
    pub fn row(&self) -> Option<usize> {
        match *self {
            Attach::World => None,
            Attach::Character { row } | Attach::Bone { row, .. } => Some(row),
        }
    }
}

/// A VRM humanoid bone, written by its name (`"rightHand"`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct BoneRef(pub rig::HumanoidBone);

impl Serialize for BoneRef {
    fn serialize<S: serde::Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
        s.serialize_str(self.0.name())
    }
}

impl<'de> Deserialize<'de> for BoneRef {
    fn deserialize<D: serde::Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        let name = String::deserialize(d)?;
        rig::HumanoidBone::from_name(&name)
            .map(BoneRef)
            .ok_or_else(|| serde::de::Error::custom(format!("unknown bone {name:?} (a VRM bone name, e.g. rightHand)")))
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Prop {
    pub id: String,
    #[serde(default)]
    pub attach: Attach,
    #[serde(default = "zero3")]
    pub offset: Num3,
    /// Turn about +Y (degrees).
    #[serde(default)]
    pub yaw: Num,
    #[serde(default = "one")]
    pub scale: Num,
    /// A `mesh` part without `size` gets the size its recipe builds.
    #[serde(deserialize_with = "crate::modeling::parts_with_sizes")]
    pub parts: Vec<Part>,
    /// Groups that turn with a character's body.
    #[serde(default)]
    pub follow: Vec<Follow>,
    /// Default `shading` of the prop's parts (`"toon"` keeps MToon).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub shading: Option<Shading>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Shape {
    /// `size` = width, height, depth.
    Box,
    /// Upright; `size` = diameter x, height, diameter z.
    Cylinder,
    /// `size` = diameters.
    Sphere,
    /// A box with bevelled edges (`radius`), see `crate::shapes`.
    RoundedBox,
    /// Upright pill; `size` = diameter x, height, diameter z.
    Capsule,
    /// Like a cylinder; `top` = top diameter ratio (0 cone, 0.6 frustum).
    Cone,
    /// Flat ring; `size` = outer diameter x, tube thickness, outer diameter z.
    Torus,
    /// Box whose top slopes from full height at -z to nothing at +z.
    Wedge,
    /// Dome, flat side down, filling `size`.
    HalfSphere,
    /// Hollow cylinder; `wall` = wall thickness.
    Tube,
    /// A glTF file from the props folder (`model`), fitted into `size`,
    /// see `crate::prop_model`.
    Model,
    /// A detailed piece built in code (`prefab`: office_chair, monstera…),
    /// stretched to `size`, one material per slot; see `crate::prefab`.
    Prefab,
    /// Modelled by the AI from a recipe (`mesh`: a base shape and
    /// operations, in metres), see `crate::modeling`. `size` may be left
    /// out: it is what the recipe builds.
    Mesh,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Part {
    pub shape: Shape,
    /// Required except on `mesh` parts (see [`Prop::parts`]).
    #[serde(default)]
    pub size: [f32; 3],
    /// Centre of the shape.
    #[serde(default)]
    pub pos: [f32; 3],
    /// Euler XYZ, degrees.
    #[serde(default)]
    pub rot: [f32; 3],
    /// `RRGGBB` (a leading `#` is fine).
    #[serde(default = "grey")]
    pub color: String,
    #[serde(default)]
    pub metallic: f32,
    #[serde(default = "half")]
    pub roughness: f32,
    /// Group name; parts of one group move together. Empty: the fixed group.
    #[serde(default)]
    pub group: String,
    /// A box whose one side shows a live view of the scene (a monitor, a
    /// TV), see `crate::screen`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub screen: Option<crate::screen::ScreenSpec>,
    /// Surface preset: procedural textures tinted by `color` (see
    /// `crate::texgen`); with one, `metallic` / `roughness` come from it.
    #[serde(default, skip_serializing_if = "crate::texgen::Material::is_plain")]
    pub material: crate::texgen::Material,
    /// Texture repeats per metre multiplier (with a `material`).
    #[serde(default = "one_scale", skip_serializing_if = "is_one")]
    pub texture_scale: f32,
    /// `radius`, `top`, `tube`, `wall`, `segments` (see `crate::shapes`).
    #[serde(flatten)]
    pub geom: crate::shapes::ShapeOpts,
    /// `RRGGBB`: the part glows with this colour on top of its lighting
    /// (lamp shades, LED strips, signs).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub emissive: Option<String>,
    /// HDR multiplier of `emissive` (0-20; above 1 feeds bloom).
    #[serde(default = "unit", skip_serializing_if = "is_unit")]
    pub emissive_strength: f32,
    /// A real light at the part's centre: lights props and characters.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub light: Option<PartLight>,
    /// Casts a shadow from the main light (default true).
    #[serde(default = "yes", skip_serializing_if = "is_yes")]
    pub cast_shadow: bool,
    /// Drawn in the camera's picture (default true). `false`: left out of
    /// the camera's view (window, pictures, prop screens, debug views) but
    /// still casts shadows, is hit by ray tracing (sun shadow rays, GI,
    /// reflections) and shows in the reflection probe: a wall or ceiling
    /// that closes a stage-set room for light (see [`offstage_draws`]).
    #[serde(default = "yes", skip_serializing_if = "is_yes")]
    pub camera: bool,
    /// Radius (m) of a soft glow sprite around the part's centre (a bulb's
    /// halo); 0: none. Coloured by `emissive` × `emissive_strength`.
    #[serde(default, skip_serializing_if = "is_zero")]
    pub halo: f32,
    /// Brightness multiplier of `halo` (default 1).
    #[serde(default = "unit", skip_serializing_if = "is_unit")]
    pub halo_strength: f32,
    /// Multiplier on the reflections a `material` part shows (0-2, default 1;
    /// see `render::reflection`).
    #[serde(default = "unit", skip_serializing_if = "is_unit")]
    pub reflect: f32,
    /// `material: "sheer"` only: the share of the light falling on the
    /// cloth that comes out the other side (0-1, default 0.55). The sun and
    /// the lamps behind it arrive that much weaker (times the cloth's
    /// `color`) and soft; 0 is a blackout cloth.
    #[serde(default = "sheer_transmission", skip_serializing_if = "is_sheer_default")]
    pub transmission: f32,
    /// `shape: model`: `props/<file>.glb` (see `crate::prop_model`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model: Option<String>,
    /// `shape: model`: fill `size` on every axis instead of keeping the
    /// model's proportions.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub stretch: bool,
    /// `shape: prefab`: which one (see `crate::prefab::PREFABS`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub prefab: Option<String>,
    /// `shape: prefab`: its options (`legs`, `leaves`, `seed`…).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub params: Option<serde_json::Value>,
    /// `shape: prefab`: colour / material per slot ("frame", "leaf"…).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub slots: Option<BTreeMap<String, crate::prefab::Slot>>,
    /// What the part is (`cushion`, `curtain_rod`, `wall`…, one of
    /// `crate::rough_check::OBJECTS`): lets a check tell whether its
    /// `material` is one that object is made of. Prefab slots keep it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub what: Option<String>,
    /// `"toon"`: keep this part on the old MToon look; `"pbr"` (the
    /// default): physically based. Missing: the prop's `shading`. See
    /// [`group_pbr`].
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub shading: Option<Shading>,
}

/// How a prop part is lit (`shading` of a part or a prop).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Shading {
    /// Physically based (fs_pbr): lamps, sun, sky, GI and reflections.
    Pbr,
    /// The characters' MToon toon shader (fs_main): flat lit / shade.
    Toon,
}

fn unit() -> f32 {
    1.0
}

fn is_unit(v: &f32) -> bool {
    *v == 1.0
}

fn is_zero(v: &f32) -> bool {
    *v == 0.0
}

fn yes() -> bool {
    true
}

fn is_yes(v: &bool) -> bool {
    *v
}

/// What kind of light a part carries.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum LampKind {
    /// All around, from the part's centre (a bulb, a pendant).
    #[default]
    Point,
    /// A cone along `dir` (a desk lamp, a ceiling spot).
    Spot,
    /// Along the part's longest side (an LED strip, a light bar).
    AreaStrip,
}

/// A part's `light`. Numbers may be `"$key"` (the knob dims it live).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct PartLight {
    #[serde(rename = "type", default)]
    pub kind: LampKind,
    /// `RRGGBB`; default: the part's `emissive`, else white.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub color: Option<String>,
    /// Candela (the same scale as a scene file's point lights).
    #[serde(default = "lamp_intensity")]
    pub intensity: Num,
    /// Metres where the light fades out.
    #[serde(default = "lamp_range")]
    pub range: Num,
    /// Spot: the whole cone, degrees.
    #[serde(default = "lamp_angle")]
    pub angle: Num,
    /// Spot: the direction it shines, prop space (default straight down).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub dir: Option<[f32; 3]>,
    /// Casts shadows (up to [`crate::render::MAX_SHADOW_LAMPS`] in the
    /// window; the brightest shadowed lamps win).
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub shadows: bool,
    /// Colour temperature in kelvin (1000–12000); replaces `color`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub kelvin: Option<f32>,
    /// Spot: edge softness 0–1 (inner cone = angle × (1 − softness)).
    #[serde(default = "lamp_softness")]
    pub softness: Num,
    /// Bulb size (m): the soft core of the falloff, 1 / (d² + radius²).
    /// Default 0.05; area strips: the part's thickness.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub radius: Option<f32>,
    /// Area strip: length (m), default the part's longest side.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub length: Option<f32>,
    /// Spot: a pattern projected through the cone.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cookie: Option<Cookie>,
    /// Spot: visible light cone in the air, 0–1.
    #[serde(default, skip_serializing_if = "is_zero")]
    pub haze: f32,
}

/// A spot's projected pattern (`light.cookie`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Cookie {
    /// Venetian-blind bars.
    Slats,
    /// A perforated shade.
    Dots,
    /// Dappled foliage.
    Leaf,
}

impl Cookie {
    /// The shader's code (`spot.w` of a spot `Light`).
    pub fn code(self) -> f32 {
        match self {
            Cookie::Slats => 1.0,
            Cookie::Dots => 2.0,
            Cookie::Leaf => 3.0,
        }
    }
}

fn lamp_softness() -> Num {
    Num::Value(0.3)
}

/// Linear RGB (max channel 1) of a black body at `kelvin` (Tanner
/// Helland's fit of the CIE 1964 data, 1000–40000 K, sRGB, linearised).
pub fn kelvin_rgb(kelvin: f32) -> [f32; 3] {
    let t = kelvin.clamp(1000.0, 40000.0) / 100.0;
    let r = if t <= 66.0 { 255.0 } else { 329.698_73 * (t - 60.0).powf(-0.133_204_76) };
    let g = if t <= 66.0 { 99.470_8 * t.ln() - 161.119_57 } else { 288.122_16 * (t - 60.0).powf(-0.075_514_85) };
    let b = if t >= 66.0 {
        255.0
    } else if t <= 19.0 {
        0.0
    } else {
        138.517_73 * (t - 10.0).ln() - 305.044_8
    };
    let srgb = [r, g, b].map(|c: f32| (c / 255.0).clamp(0.0, 1.0));
    let lin = srgb.map(|c| if c <= 0.04045 { c / 12.92 } else { ((c + 0.055) / 1.055).powf(2.4) });
    let max = lin[0].max(lin[1]).max(lin[2]).max(1e-6);
    lin.map(|c| c / max)
}

fn lamp_intensity() -> Num {
    Num::Value(100.0)
}

fn lamp_range() -> Num {
    Num::Value(6.0)
}

fn lamp_angle() -> Num {
    Num::Value(60.0)
}

/// Point and spot intensities are candela; a lamp gives roughly this many
/// lux where the main light gives 1 (same as a scene file's lamps).
pub const LAMP_LUX: f32 = 300.0;

/// Material name suffix of parts with `cast_shadow: false`.
pub(crate) const NO_SHADOW: &str = " noshadow";
/// Material-name tag of parts with `camera: false` (before [`NO_SHADOW`],
/// which stays the suffix).
pub(crate) const NO_CAMERA: &str = " nocamera";

pub(crate) fn camera_tag(camera: bool) -> &'static str {
    if camera { "" } else { NO_CAMERA }
}

/// Material-name tag of a glowing part that carries its own `light` (an LED
/// strip, a bulb): the lamp brings that light, analytically and without
/// noise, so the ray-traced hits leave its emission out (`rt_props.rs`;
/// else a thin, bright strip that a glossy ray finds now and then shows as
/// flickering dots, and is counted twice). Before [`NO_SHADOW`].
pub(crate) const LAMP_GLOW: &str = " lampglow";

fn lamp_glow_tag(part: &Part) -> &'static str {
    if part.light.is_some() && part.emissive.is_some() { LAMP_GLOW } else { "" }
}

/// The material name says the part's glow is its lamp's ([`LAMP_GLOW`]).
pub(crate) fn lamp_glow_name(material_name: &str) -> bool {
    material_name.split_whitespace().any(|word| word == LAMP_GLOW.trim_start())
}

/// The material name says `camera: false`.
pub(crate) fn offstage_name(material_name: &str) -> bool {
    material_name.split_whitespace().any(|word| word == NO_CAMERA.trim_start())
}
/// Material-name tag of a `material: "sheer"` part: ` sheer=0.550`, its
/// `transmission` (read by the ray-traced shadows, `rt_props.rs`, and the
/// GI bake, `bake::raster`).
pub(crate) const SHEER_TAG: &str = " sheer=";

fn sheer_transmission() -> f32 {
    crate::texgen::SHEER_TRANSMISSION
}

fn is_sheer_default(v: &f32) -> bool {
    (*v - crate::texgen::SHEER_TRANSMISSION).abs() < 1e-6
}

fn sheer_tag(part: &Part) -> String {
    if part.material == crate::texgen::Material::Sheer { format!("{SHEER_TAG}{:.3}", part.transmission.clamp(0.0, 1.0)) } else { String::new() }
}

/// The `transmission` of a sheer material, from its name (`None`: not sheer).
pub fn sheer_of(material_name: &str) -> Option<f32> {
    material_name
        .split_once(SHEER_TAG)
        .and_then(|(_, rest)| rest.split_whitespace().next())
        .and_then(|v| v.parse::<f32>().ok())
        .filter(|v| v.is_finite())
        .map(|v| v.clamp(0.0, 1.0))
}

/// Material-name tag of a part's `reflect` (when not 1): ` reflect=0.50`.
pub(crate) const REFLECT_TAG: &str = " reflect=";

fn reflect_tag(reflect: f32) -> String {
    if (reflect - 1.0).abs() < 1e-4 { String::new() } else { format!("{REFLECT_TAG}{:.3}", reflect.clamp(0.0, 2.0)) }
}

/// The `reflect` multiplier carried in a material name (1 without a tag).
pub fn reflect_of(material_name: &str) -> f32 {
    material_name
        .split_once(REFLECT_TAG)
        .and_then(|(_, rest)| rest.split_whitespace().next())
        .and_then(|v| v.parse::<f32>().ok())
        .filter(|v| v.is_finite())
        .map_or(1.0, |v| v.clamp(0.0, 2.0))
}

fn grey() -> String {
    "808080".to_string()
}

fn half() -> f32 {
    0.5
}

fn one_scale() -> f32 {
    1.0
}

fn is_one(v: &f32) -> bool {
    *v == 1.0
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Follow {
    pub group: String,
    pub row: usize,
    /// How much of the body's turn the group takes (1 = all).
    #[serde(default = "one")]
    pub amount: Num,
    /// What turn to take: the body's (default) or only the row's pose
    /// `sway` (smooth, never the tracked hips' jumps).
    #[serde(default, skip_serializing_if = "FollowSource::is_body")]
    pub source: FollowSource,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum FollowSource {
    #[default]
    Body,
    Sway,
}

impl FollowSource {
    fn is_body(&self) -> bool {
        *self == FollowSource::Body
    }
}

/// A pose's own slow swivel, worked out every frame (no settings writes):
/// an idle sway plus a share of the upper body's tracked twist.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Sway {
    /// Idle sway either way (degrees).
    #[serde(default)]
    pub amplitude: Num,
    /// Seconds for one idle sway (a second, slower wave makes it uneven).
    #[serde(default = "six")]
    pub period: Num,
    /// Share of the tracked spine/chest/neck twist the whole body takes, 0..1.
    #[serde(default)]
    pub follow_twist: Num,
    /// Most the twist share turns (degrees, soft limit).
    #[serde(default = "twenty")]
    pub max: Num,
    /// Seconds to settle on a new twist (smoothing).
    #[serde(default = "smooth_s")]
    pub smooth: Num,
}

fn six() -> Num {
    Num::Value(6.0)
}

fn twenty() -> Num {
    Num::Value(20.0)
}

fn smooth_s() -> Num {
    Num::Value(0.6)
}

/// `Sway` with numbers resolved (degrees, seconds).
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct SwayOverride {
    pub amplitude: f32,
    pub period: f32,
    pub follow_twist: f32,
    pub max: f32,
    pub smooth: f32,
}

/// The running sway of one character (its clock and smoothed twist).
#[derive(Debug, Clone, Copy, Default)]
pub struct SwayState {
    clock: f32,
    twist: f32,
    /// Radians, the turn this frame.
    pub angle: f32,
}

impl SwayState {
    /// Advance by `dt` seconds; `twist` is the tracked upper-body twist
    /// (radians). None (no sway) settles back to rest.
    pub fn step(&mut self, sway: Option<&SwayOverride>, twist: f32, dt: f32) -> f32 {
        let Some(s) = sway else {
            *self = SwayState::default();
            return 0.0;
        };
        let tau = std::f32::consts::TAU;
        self.clock = (self.clock + dt) % 3600.0;
        let k = if s.smooth > 0.0 { 1.0 - (-dt / s.smooth).exp() } else { 1.0 };
        let twist = if twist.is_finite() { twist } else { 0.0 };
        self.twist += (twist - self.twist) * k;
        let max = s.max.to_radians().max(1e-4);
        let follow = max * (self.twist * s.follow_twist / max).tanh();
        let p = s.period.max(0.5);
        let t = self.clock;
        let idle = ((tau * t / p).sin() + 0.35 * (tau * t / (p * 1.618) + 1.7).sin()) / 1.35;
        self.angle = follow + s.amplitude.to_radians() * idle;
        self.angle
    }
}

/// The tracked upper body's twist about +Y (spine, chest, upper chest,
/// neck: what turns when the person turns their shoulders), radians.
pub fn upper_twist(pose: &rig::HumanoidPose) -> f32 {
    use rig::HumanoidBone as B;
    [B::Spine, B::Chest, B::UpperChest, B::Neck]
        .iter()
        .filter_map(|&b| pose.get(b).map(yaw_of))
        .sum()
}

/// Turn the whole body about +Y at the hips (radians).
pub fn turn_hips(pose: &mut rig::HumanoidPose, angle: f32) {
    if angle != 0.0 {
        let hips = pose.get(rig::HumanoidBone::Hips).unwrap_or(Quat::IDENTITY);
        pose.set(rig::HumanoidBone::Hips, Quat::from_rotation_y(angle) * hips);
    }
}

/// A pose override for one character row.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct PoseSpec {
    pub row: usize,
    /// VRM humanoid bone name → Euler XYZ (degrees) in the normalised frame,
    /// replacing what the motion gives that bone. Any other name is a glTF
    /// node of the model (skirt spring joints…), posed the same way; on a
    /// spring joint the angle is where the spring rests.
    #[serde(default)]
    pub bones: BTreeMap<String, Num3>,
    /// Hips position (metres, +Z forward, ground 0) where the character
    /// stands; none keeps the motion's.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub hips: Option<Num3>,
    /// Extra turn of the whole body about +Y at the hips (degrees).
    #[serde(default)]
    pub turn: Num,
    /// How much of the upper body's twist (spine, chest: what body tracking
    /// turns when the person turns) moves down to the hips, 0..1. With 1 the
    /// whole figure turns, legs included, so a chair under it can follow.
    #[serde(default)]
    pub body_to_hips: Num,
    /// A slow swivel of the whole body worked out every frame (see `Sway`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sway: Option<Sway>,
    /// A second set of bone angles the pose goes to and back now and then
    /// (lifting a cup, turning a page), worked out every frame.
    #[serde(default, rename = "loop", skip_serializing_if = "Option::is_none")]
    pub pose_loop: Option<PoseLoop>,
    /// glTF node name → how much of its parent's rotation it follows (0..1,
    /// default 1). The VRoid skirt front/back roots hang from the thighs;
    /// below 1 they stay closer to the hips while the thighs lift to sit.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub follow: BTreeMap<String, Num>,
    /// glTF node name → move from its rest place (metres on the standing
    /// model, +Z forward, +Y up), e.g. the skirt's front roots up to the belt.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub offsets: BTreeMap<String, Num3>,
    /// Extra colliders of the skirt springs while this pose is on (thighs,
    /// seat): see [`SkirtCollider`].
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub colliders: Vec<SkirtCollider>,
    /// Gravity of the skirt springs (power per second, down), replacing the
    /// model's own while this pose is on.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub skirt_gravity: Option<Num>,
}

/// A skirt collider: a capsule `from`→`to` (a sphere without `to`) of
/// `radius`, positions in metres on the standing rest pose (+Z forward,
/// ground 0), carried by `bone` (VRM bone or glTF node name; none = the
/// character's origin). Or a flat floor at height `plane_y` (a seat top)
/// under the character's origin.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SkirtCollider {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub bone: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub from: Option<[f32; 3]>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub to: Option<[f32; 3]>,
    #[serde(default)]
    pub radius: f32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub plane_y: Option<f32>,
}

/// Radius of the capsule standing in for a `plane_y` collider (flat within
/// 1 cm over half a metre).
const PLANE_RADIUS: f32 = 3.0;

impl SkirtCollider {
    /// Bone name (if any), from, to, radius; `None` when incomplete.
    pub fn resolve(&self) -> Option<(Option<String>, Vec3, Vec3, f32)> {
        if let Some(y) = self.plane_y {
            let c = y - PLANE_RADIUS;
            return y.is_finite().then(|| (None, Vec3::new(-1.5, c, 0.0), Vec3::new(1.5, c, 0.0), PLANE_RADIUS));
        }
        let from = Vec3::from_array(self.from?);
        let to = self.to.map_or(from, Vec3::from_array);
        (self.radius > 0.0 && self.radius <= 1.0 && from.is_finite() && to.is_finite()).then(|| (self.bone.clone(), from, to, self.radius))
    }
}

/// Pose A (`bones`) ↔ pose B (`loop.bones`), eased in and out: rest at A,
/// move to B in `move` seconds, hold B for `hold`, move back; one round
/// every `period` seconds.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct PoseLoop {
    /// Humanoid bone name → Euler XYZ (degrees) of pose B. A bone missing
    /// from the pose's `bones` blends from what the motion gives it.
    pub bones: BTreeMap<String, Num3>,
    #[serde(default = "six")]
    pub period: Num,
    #[serde(default = "one")]
    pub hold: Num,
    /// Seconds for each move (A→B and B→A).
    #[serde(default = "move_s", rename = "move")]
    pub move_s: Num,
    /// Seconds into the round at start (so two characters are not in step).
    #[serde(default)]
    pub phase: Num,
}

fn move_s() -> Num {
    Num::Value(0.8)
}

/// `PoseLoop` with numbers resolved (seconds; bones as rotations).
#[derive(Debug, Clone, PartialEq, Default)]
pub struct LoopOverride {
    pub bones: Vec<(rig::HumanoidBone, Quat)>,
    pub period: f32,
    pub hold: f32,
    pub move_s: f32,
    pub phase: f32,
}

impl LoopOverride {
    /// How far towards B (0..1) at `t` seconds.
    pub fn weight(&self, t: f32) -> f32 {
        let m = self.move_s.max(0.05);
        let hold = self.hold.max(0.0);
        let period = self.period.max(2.0 * m + hold + 0.1);
        let rest = period - 2.0 * m - hold;
        let t = (t + self.phase).rem_euclid(period);
        let ease = |x: f32| {
            let x = x.clamp(0.0, 1.0);
            x * x * (3.0 - 2.0 * x)
        };
        if t < rest {
            0.0
        } else if t < rest + m {
            ease((t - rest) / m)
        } else if t < rest + m + hold {
            1.0
        } else {
            ease(1.0 - (t - rest - m - hold) / m)
        }
    }
}

/// The running loop of one character (its clock).
#[derive(Debug, Clone, Copy, Default)]
pub struct LoopState {
    clock: f32,
}

impl LoopState {
    /// Advance by `dt` seconds; the weight of pose B now (0 without a loop).
    pub fn step(&mut self, lp: Option<&LoopOverride>, dt: f32) -> f32 {
        let Some(lp) = lp else {
            self.clock = 0.0;
            return 0.0;
        };
        self.clock = (self.clock + dt) % 36000.0;
        lp.weight(self.clock)
    }
}

/// A feature's pose, ready for the rig (numbers resolved).
#[derive(Debug, Clone, PartialEq, Default)]
pub struct PoseOverride {
    pub bones: Vec<(rig::HumanoidBone, Quat)>,
    /// Non-humanoid nodes by glTF name (normalised frame, like `bones`).
    pub nodes: Vec<(String, Quat)>,
    pub hips: Option<Vec3>,
    /// Radians.
    pub turn: f32,
    pub body_to_hips: f32,
    pub sway: Option<SwayOverride>,
    pub pose_loop: Option<LoopOverride>,
    /// This frame's weight of the loop's pose B (set by the animation).
    pub loop_weight: f32,
    /// glTF node name → share of its parent's rotation it follows.
    pub follow: Vec<(String, f32)>,
    /// glTF node name → move from its rest place (metres, standard frame).
    pub offsets: Vec<(String, Vec3)>,
    /// Skirt colliders: bone or node name (none = origin), from, to, radius.
    pub colliders: Vec<(Option<String>, Vec3, Vec3, f32)>,
    pub skirt_gravity: Option<f32>,
}

fn valid_id(id: &str, what: &str) -> Res<()> {
    if id.is_empty() || id.len() > 48 || !id.chars().all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_') {
        return Err(format!("{what} id {id:?}: use 1–48 letters, digits, - or _"));
    }
    Ok(())
}

pub fn parse_color(text: &str) -> Option<[f32; 3]> {
    let t = text.trim().trim_start_matches('#');
    if t.len() != 6 {
        return None;
    }
    let v = u32::from_str_radix(t, 16).ok()?;
    let c = |s: u32| ((v >> s) & 0xff) as f32 / 255.0;
    Some([c(16), c(8), c(0)])
}

/// One prop: its placement knobs, every part, and its follow links.
fn validate_prop(prop: &Prop, keys: &[String]) -> Res<()> {
    valid_id(&prop.id, "prop")?;
    let w = |f: &str| format!("prop {} {f}", prop.id);
    for (i, n) in prop.offset.iter().enumerate() {
        n.check(keys, &w(&format!("offset[{i}]")))?;
    }
    prop.yaw.check(keys, &w("yaw"))?;
    prop.scale.check(keys, &w("scale"))?;
    if prop.parts.is_empty() || prop.parts.len() > MAX_PARTS {
        return Err(w(&format!("needs 1–{MAX_PARTS} parts")));
    }
    for (i, part) in prop.parts.iter().enumerate() {
        validate_part(part, i, keys, &w)?;
    }
    // `shape: model` parts: the file is checked and loaded (cached).
    crate::prop_model::check_parts(&prop.parts).map_err(|e| w(&e))?;
    for f in &prop.follow {
        if !prop.parts.iter().any(|p| p.group == f.group) {
            return Err(w(&format!("follow: no part in group {:?}", f.group)));
        }
        f.amount.check(keys, &w("follow amount"))?;
    }
    Ok(())
}

/// Part `i` of a prop: size, colours, material numbers, its lamp, prefab.
fn validate_part(part: &Part, i: usize, keys: &[String], w: &dyn Fn(&str) -> String) -> Res<()> {
    // A recipe that fails says which step and why (before the size check,
    // which a failed recipe's missing size would trip).
    match (&part.shape, &part.geom.mesh) {
        (Shape::Mesh, Some(r)) => crate::modeling::check(r).map_err(|e| w(&format!("part {i}: {e}")))?,
        (Shape::Mesh, None) => return Err(w(&format!("part {i}: shape mesh needs \"mesh\": {{\"base\": ..., \"ops\": [...]}}"))),
        (_, Some(_)) => return Err(w(&format!("part {i}: \"mesh\" goes with shape \"mesh\""))),
        _ => {}
    }
    let finite = part.size.iter().chain(&part.pos).chain(&part.rot).all(|v| v.is_finite());
    if !finite || part.size.iter().any(|&s| s <= 0.0 || s > 50.0) {
        return Err(w(&format!("part {i}: sizes 0–50 m, finite numbers")));
    }
    if parse_color(&part.color).is_none() {
        return Err(w(&format!("part {i}: color {:?} is not RRGGBB", part.color)));
    }
    if part.emissive.as_deref().is_some_and(|c| parse_color(c).is_none()) {
        return Err(w(&format!("part {i}: emissive {:?} is not RRGGBB", part.emissive)));
    }
    if !(part.emissive_strength.is_finite() && (0.0..=20.0).contains(&part.emissive_strength)) {
        return Err(w(&format!("part {i}: emissive_strength 0-20")));
    }
    if !(part.transmission.is_finite() && (0.0..=1.0).contains(&part.transmission)) {
        return Err(w(&format!("part {i}: transmission 0-1 (share of light a sheer lets through)")));
    }
    if !(part.reflect.is_finite() && (0.0..=2.0).contains(&part.reflect)) {
        return Err(w(&format!("part {i}: reflect 0-2 (reflection strength multiplier)")));
    }
    if let Some(l) = &part.light {
        validate_part_light(l, i, keys, w)?;
    }
    if !(part.halo.is_finite() && (0.0..=3.0).contains(&part.halo)) {
        return Err(w(&format!("part {i}: halo 0-3 m")));
    }
    if !(part.halo_strength.is_finite() && (0.0..=10.0).contains(&part.halo_strength)) {
        return Err(w(&format!("part {i}: halo_strength 0-10")));
    }
    if !(part.texture_scale.is_finite() && part.texture_scale > 0.0 && part.texture_scale <= 100.0) {
        return Err(w(&format!("part {i}: texture_scale 0..100 (repeats per metre multiplier)")));
    }
    if part.shape == Shape::Prefab || part.prefab.is_some() {
        crate::prefab::check(part).map_err(|e| w(&format!("part {i}: {e}")))?;
    }
    Ok(())
}

/// The lamp on part `i`.
fn validate_part_light(l: &PartLight, i: usize, keys: &[String], w: &dyn Fn(&str) -> String) -> Res<()> {
    if l.color.as_deref().is_some_and(|c| parse_color(c).is_none()) {
        return Err(w(&format!("part {i}: light color {:?} is not RRGGBB", l.color)));
    }
    for (n, what) in [(&l.intensity, "intensity"), (&l.range, "range"), (&l.angle, "angle")] {
        n.check(keys, &w(&format!("part {i} light {what}")))?;
    }
    if l.dir.is_some_and(|d| !d.iter().all(|v| v.is_finite()) || Vec3::from_array(d).length_squared() < 1e-8) {
        return Err(w(&format!("part {i}: light dir must be a non-zero [x, y, z]")));
    }
    l.softness.check(keys, &w(&format!("part {i} light softness")))?;
    if l.kelvin.is_some_and(|k| !(k.is_finite() && (1000.0..=12000.0).contains(&k))) {
        return Err(w(&format!("part {i}: light kelvin 1000-12000")));
    }
    if l.radius.is_some_and(|r| !(r.is_finite() && (0.0..=2.0).contains(&r))) {
        return Err(w(&format!("part {i}: light radius 0-2 m")));
    }
    if l.length.is_some_and(|r| !(r.is_finite() && r > 0.0 && r <= 50.0)) {
        return Err(w(&format!("part {i}: light length 0-50 m")));
    }
    if !(l.haze.is_finite() && (0.0..=1.0).contains(&l.haze)) {
        return Err(w(&format!("part {i}: light haze 0-1")));
    }
    Ok(())
}

/// One character's pose override: bones, body knobs, skirt, loop.
fn validate_pose(pose: &PoseSpec, keys: &[String]) -> Res<()> {
    let w = |f: &str| format!("pose for row {} {f}", pose.row);
    validate_pose_bones(&pose.bones, keys, &w)?;
    if let Some(h) = &pose.hips {
        for n in h {
            n.check(keys, &w("hips"))?;
        }
    }
    pose.turn.check(keys, &w("turn"))?;
    pose.body_to_hips.check(keys, &w("body_to_hips"))?;
    if let Some(s) = &pose.sway {
        for (n, what) in [(&s.amplitude, "amplitude"), (&s.period, "period"), (&s.follow_twist, "follow_twist"), (&s.max, "max"), (&s.smooth, "smooth")] {
            n.check(keys, &w(&format!("sway {what}")))?;
        }
    }
    for (name, n) in &pose.follow {
        n.check(keys, &w(&format!("follow {name}")))?;
    }
    for (name, o) in &pose.offsets {
        for n in o {
            n.check(keys, &w(&format!("offsets {name}")))?;
        }
    }
    if let Some(g) = &pose.skirt_gravity {
        g.check(keys, &w("skirt_gravity"))?;
    }
    if pose.colliders.len() > 16 {
        return Err(w("colliders: at most 16"));
    }
    for (i, c) in pose.colliders.iter().enumerate() {
        if c.resolve().is_none() {
            return Err(w(&format!("colliders[{i}]: needs plane_y, or from (and to) with radius 0–1 m")));
        }
    }
    if let Some(lp) = &pose.pose_loop {
        validate_pose_loop(lp, keys, &w)?;
    }
    Ok(())
}

/// Pose bones: VRM bone names (typos refused) or plain node names.
fn validate_pose_bones(bones: &BTreeMap<String, Num3>, keys: &[String], w: &dyn Fn(&str) -> String) -> Res<()> {
    for (name, euler) in bones {
        if rig::HumanoidBone::from_name(name).is_none() {
            // A near-miss of a humanoid name is a typo, not a node.
            if let Some(b) = rig::HumanoidBone::from_name_loose(name) {
                return Err(w(&format!("unknown bone {name:?}: did you mean {:?}?", b.name())));
            }
            if name.trim().is_empty() || name.len() > 64 || name.chars().any(char::is_control) {
                return Err(w(&format!("bone {name:?}: a VRM bone name (e.g. leftUpperLeg) or a node name of 1–64 characters")));
            }
        }
        for n in euler {
            n.check(keys, &w(name))?;
        }
    }
    Ok(())
}

/// The pose's back-and-forth loop (pose B and its timing).
fn validate_pose_loop(lp: &PoseLoop, keys: &[String], w: &dyn Fn(&str) -> String) -> Res<()> {
    if lp.bones.is_empty() {
        return Err(w("loop: needs bones (pose B)"));
    }
    for (name, euler) in &lp.bones {
        if rig::HumanoidBone::from_name(name).is_none() {
            return Err(w(&format!("loop: {name:?} is not a VRM bone name (e.g. rightUpperArm)")));
        }
        for n in euler {
            n.check(keys, &w(&format!("loop {name}")))?;
        }
    }
    for (n, what) in [(&lp.period, "period"), (&lp.hold, "hold"), (&lp.move_s, "move"), (&lp.phase, "phase")] {
        n.check(keys, &w(&format!("loop {what}")))?;
    }
    Ok(())
}

impl Feature {
    /// Check everything; refuse the whole feature on the first problem.
    pub fn validate(&self) -> Res<()> {
        valid_id(&self.id, "feature")?;
        if self.title.trim().is_empty() {
            return Err("feature title is empty".into());
        }
        let keys: Vec<String> = self.params.iter().map(|p| p.key.clone()).collect();
        if self.props.len() > MAX_PROPS {
            return Err(format!("at most {MAX_PROPS} props"));
        }
        if self.poses.len() > MAX_POSES {
            return Err(format!("at most {MAX_POSES} poses"));
        }
        for prop in &self.props {
            validate_prop(prop, &keys)?;
        }
        for pose in &self.poses {
            validate_pose(pose, &keys)?;
        }
        // The card checks the params themselves.
        crate::roam::validate(&self.routines, &keys)?;
        self.card().normalise()?;
        Ok(())
    }

    /// The feature's AI card: its knobs.
    pub fn card(&self) -> AiCard {
        AiCard {
            id: self.id.clone(),
            title: self.title.clone(),
            icon: self.icon.clone(),
            enabled: true,
            params: self.params.clone(),
        }
    }

    /// Current knob values, from its card when the panel has one.
    pub fn values(&self, card: Option<&AiCard>) -> Params {
        let params = card.map_or(&self.params, |c| &c.params);
        params
            .iter()
            .filter_map(|p| {
                let v = match &p.value {
                    Value::Bool(b) => Some(if *b { 1.0 } else { 0.0 }),
                    v => v.as_f64().map(|v| v as f32),
                }?;
                Some((p.key.clone(), v))
            })
            .collect()
    }

    /// The pose override for character `row`, if this feature has one.
    pub fn pose_for(&self, row: usize, params: &Params) -> Option<PoseOverride> {
        let spec = self.poses.iter().find(|p| p.row == row)?;
        let mut bones = Vec::new();
        let mut nodes = Vec::new();
        for (name, e) in &spec.bones {
            let q = euler_quat(get3(e, params));
            match rig::HumanoidBone::from_name(name) {
                Some(b) => bones.push((b, q)),
                None => nodes.push((name.clone(), q)),
            }
        }
        Some(PoseOverride {
            bones,
            nodes,
            hips: spec.hips.as_ref().map(|h| get3(h, params)),
            turn: spec.turn.get(params).to_radians(),
            body_to_hips: spec.body_to_hips.get(params).clamp(0.0, 1.0),
            sway: spec.sway.as_ref().map(|s| SwayOverride {
                amplitude: s.amplitude.get(params).clamp(0.0, 90.0),
                period: s.period.get(params).clamp(0.5, 600.0),
                follow_twist: s.follow_twist.get(params).clamp(0.0, 1.0),
                max: s.max.get(params).clamp(0.0, 180.0),
                smooth: s.smooth.get(params).clamp(0.0, 30.0),
            }),
            pose_loop: spec.pose_loop.as_ref().map(|lp| LoopOverride {
                bones: lp
                    .bones
                    .iter()
                    .filter_map(|(name, e)| Some((rig::HumanoidBone::from_name(name)?, euler_quat(get3(e, params)))))
                    .collect(),
                period: lp.period.get(params).clamp(0.2, 600.0),
                hold: lp.hold.get(params).clamp(0.0, 600.0),
                move_s: lp.move_s.get(params).clamp(0.05, 60.0),
                phase: lp.phase.get(params),
            }),
            loop_weight: 0.0,
            follow: spec.follow.iter().map(|(name, n)| (name.clone(), n.get(params).clamp(0.0, 1.0))).collect(),
            offsets: spec.offsets.iter().map(|(name, o)| (name.clone(), get3(o, params).clamp(Vec3::splat(-0.5), Vec3::splat(0.5)))).collect(),
            colliders: spec.colliders.iter().filter_map(SkirtCollider::resolve).collect(),
            skirt_gravity: spec.skirt_gravity.as_ref().map(|g| g.get(params).clamp(0.0, 20.0)),
        })
    }
}

pub fn euler_quat(deg: Vec3) -> Quat {
    Quat::from_euler(EulerRot::XYZ, deg.x.to_radians(), deg.y.to_radians(), deg.z.to_radians())
}

/// Twist of `q` about +Y (swing-twist split): the part that turns.
pub fn twist_y(q: Quat) -> Quat {
    let t = Quat::from_xyzw(0.0, q.y, 0.0, q.w);
    if t.length_squared() < 1e-12 { Quat::IDENTITY } else { t.normalize() }
}

/// Signed angle (radians) of a rotation about +Y.
pub fn yaw_of(q: Quat) -> f32 {
    let t = twist_y(q);
    2.0 * t.y.atan2(t.w)
}

/// Turn angle (radians, about +Y) of a horizontal direction, measured from +X.
pub fn heading(v: Vec3) -> f32 {
    (-v.z).atan2(v.x)
}

pub fn wrap_angle(a: f32) -> f32 {
    let tau = std::f32::consts::TAU;
    (a + std::f32::consts::PI).rem_euclid(tau) - std::f32::consts::PI
}

/// Apply a pose override to a pose (normalised frame).
pub fn apply_override(pose: &mut rig::HumanoidPose, o: &PoseOverride) {
    use rig::HumanoidBone as B;
    // Move the upper body's twist down to the hips.
    let mut moved = 0.0;
    if o.body_to_hips > 0.0 {
        for b in [B::Spine, B::Chest, B::UpperChest, B::Neck] {
            if let Some(q) = pose.get(b) {
                let twist = twist_y(q);
                let part = Quat::IDENTITY.slerp(twist, o.body_to_hips);
                moved += yaw_of(part);
                pose.set(b, part.inverse() * q);
            }
        }
    }
    for (b, q) in &o.bones {
        pose.set(*b, *q);
    }
    // The loop's pose B, blended in by this frame's weight.
    if let Some(lp) = o.pose_loop.as_ref().filter(|_| o.loop_weight > 0.0) {
        let w = o.loop_weight.min(1.0);
        for (b, qb) in &lp.bones {
            let qa = pose.get(*b).unwrap_or(Quat::IDENTITY);
            pose.set(*b, qa.slerp(*qb, w));
        }
    }
    let turn = Quat::from_rotation_y(o.turn + moved);
    let hips = pose.get(B::Hips).unwrap_or(Quat::IDENTITY);
    pose.set(B::Hips, turn * hips);
    if let Some(h) = o.hips {
        pose.hips_position = Some(h);
    }
}

// ---------------------------------------------------------------------------
// Shapes → glTF bytes (one .glb per group), read back through the scene path.

// Meshes come from `crate::shapes::build`.

/// The parts of one group as a .glb: one mesh and one node per part, with
/// the part's transform on its node.
pub fn group_glb(parts: &[&Part]) -> Vec<u8> {
    // `model` parts: the other parts first, then the files appended.
    if parts.iter().any(|p| p.shape == Shape::Model) {
        let shapes: Vec<&Part> = parts.iter().copied().filter(|p| p.shape != Shape::Model).collect();
        return crate::prop_model::append(group_glb(&shapes), parts);
    }
    let mut bin: Vec<u8> = Vec::new();
    let mut views = Vec::new();
    let mut accessors = Vec::new();
    let mut meshes = Vec::new();
    let mut materials = Vec::new();
    let mut screen_materials: Vec<serde_json::Value> = Vec::new();
    let mut nodes = Vec::new();
    let mut emissive_used = false;
    // Procedural textures (`material`): one image set per material used in
    // this group, shared by its parts (`texgen` caches the PNGs).
    let mut tex_images: Vec<serde_json::Value> = Vec::new();
    let mut tex_sets: Vec<(crate::texgen::Material, usize)> = Vec::new();
    let mut image_views: Vec<usize> = Vec::new();
    let mut add_view = |bin: &mut Vec<u8>, bytes: &[u8], target: u32| -> usize {
        while bin.len() % 4 != 0 {
            bin.push(0);
        }
        let offset = bin.len();
        bin.extend_from_slice(bytes);
        views.push(json!({"buffer": 0, "byteOffset": offset, "byteLength": bytes.len(), "target": target}));
        views.len() - 1
    };
    // `prefab` parts: one part (mesh + material) per slot.
    let expanded = crate::prefab::expand_parts(parts);
    let n_parts = expanded.len();
    for (i, (part, pre)) in expanded.into_iter().enumerate() {
        let part = &part;
        let half = Vec3::from_array(part.size) * 0.5;
        let m = pre.unwrap_or_else(|| crate::shapes::build(part.shape, half, &part.geom));
        let m = crate::texgen::project_uvs_at(m, part.material, part.texture_scale, half, Vec3::from_array(part.pos));
        let (lo, hi) = m.pos.iter().fold(([f32::MAX; 3], [f32::MIN; 3]), |(lo, hi), p| {
            (
                [lo[0].min(p[0]), lo[1].min(p[1]), lo[2].min(p[2])],
                [hi[0].max(p[0]), hi[1].max(p[1]), hi[2].max(p[2])],
            )
        });
        let vp = add_view(&mut bin, bytemuck::cast_slice(&m.pos), 34962);
        let vn = add_view(&mut bin, bytemuck::cast_slice(&m.nrm), 34962);
        let vu = add_view(&mut bin, bytemuck::cast_slice(&m.uv), 34962);
        let vi = add_view(&mut bin, bytemuck::cast_slice(&m.idx), 34963);
        let a0 = accessors.len();
        accessors.push(json!({"bufferView": vp, "componentType": 5126, "count": m.pos.len(), "type": "VEC3", "min": lo, "max": hi}));
        accessors.push(json!({"bufferView": vn, "componentType": 5126, "count": m.nrm.len(), "type": "VEC3"}));
        accessors.push(json!({"bufferView": vu, "componentType": 5126, "count": m.uv.len(), "type": "VEC2"}));
        accessors.push(json!({"bufferView": vi, "componentType": 5125, "count": m.idx.len(), "type": "SCALAR"}));
        let [r, g, b] = parse_color(&part.color).unwrap_or([0.5; 3]);
        // Non-metals stay inside what real surfaces reflect (sRGB 30-240).
        let [r, g, b] = crate::texgen::albedo_in_range([r, g, b], part.material, part.metallic);
        // glTF colour factors are linear.
        let lin = |c: f32| c.powf(2.2);
        materials.push(json!({
            "name": format!("part{i}{}{}{}{}", reflect_tag(part.reflect), sheer_tag(part), camera_tag(part.camera), lamp_glow_tag(part)),
            "pbrMetallicRoughness": {
                "baseColorFactor": [lin(r), lin(g), lin(b), 1.0],
                "metallicFactor": part.metallic.clamp(0.0, 1.0),
                "roughnessFactor": part.roughness.clamp(0.0, 1.0),
            },
            "doubleSided": true,
        }));
        // `emissive`: glTF emission (scaled by KHR_materials_emissive_strength).
        if let (Some([er, eg, eb]), Some(mat)) = (part.emissive.as_deref().and_then(parse_color), materials.last_mut()) {
            mat["emissiveFactor"] = json!([lin(er), lin(eg), lin(eb)]);
            mat["extensions"] = json!({"KHR_materials_emissive_strength": {"emissiveStrength": part.emissive_strength.clamp(0.0, 20.0)}});
            emissive_used = true;
        }
        if !part.cast_shadow && let Some(mat) = materials.last_mut() {
            mat["name"] = json!(format!("part{i}{}{}{}{}{NO_SHADOW}", reflect_tag(part.reflect), sheer_tag(part), camera_tag(part.camera), lamp_glow_tag(part)));
        }
        if let Some(set) = crate::texgen::set(part.material, part.material.texture_size()) {
            let first = match tex_sets.iter().find(|(mat, _)| *mat == part.material) {
                Some(&(_, t)) => t,
                None => {
                    let t = tex_images.len();
                    for (map, png) in set.pngs() {
                        let v = add_view(&mut bin, png, 0);
                        image_views.push(v);
                        tex_images.push(json!({"name": crate::texgen::image_name(part.material, set.size, map),
                            "bufferView": v, "mimeType": "image/png"}));
                    }
                    tex_sets.push((part.material, t));
                    t
                }
            };
            if let Some(mat) = materials.last_mut() {
                crate::texgen::dress_material(mat, part.material, first);
                if part.material == crate::texgen::Material::Sheer {
                    // What the cloth does not let through (fs_pbr reads it
                    // back as the transmission; other shaders as opacity).
                    mat["pbrMetallicRoughness"]["baseColorFactor"][3] = json!(1.0 - part.transmission.clamp(0.0, 1.0));
                    // One layer of cloth per look: only the faces of the
                    // (closed, thin) shape towards the viewer are drawn.
                    mat["doubleSided"] = json!(false);
                }
            }
        }
        let mut primitives = vec![json!({
            "attributes": {"POSITION": a0, "NORMAL": a0 + 1, "TEXCOORD_0": a0 + 2},
            "indices": a0 + 3, "material": i,
        })];
        // A screen: one more primitive, a picture-sized quad just outside
        // the chosen side, with its own material (appended after the parts').
        if let Some(screen) = part.screen.as_ref().filter(|_| part.shape == Shape::Box) {
            let q = crate::screen::quad(half, screen.face);
            let vp = add_view(&mut bin, bytemuck::cast_slice(&q.pos), 34962);
            let vn = add_view(&mut bin, bytemuck::cast_slice(&q.nrm), 34962);
            let vu = add_view(&mut bin, bytemuck::cast_slice(&q.uv), 34962);
            let vi = add_view(&mut bin, bytemuck::cast_slice(&q.idx), 34963);
            let a = accessors.len();
            accessors.push(json!({"bufferView": vp, "componentType": 5126, "count": 4, "type": "VEC3", "min": q.min, "max": q.max}));
            accessors.push(json!({"bufferView": vn, "componentType": 5126, "count": 4, "type": "VEC3"}));
            accessors.push(json!({"bufferView": vu, "componentType": 5126, "count": 4, "type": "VEC2"}));
            accessors.push(json!({"bufferView": vi, "componentType": 5125, "count": 6, "type": "SCALAR"}));
            primitives.push(json!({
                "attributes": {"POSITION": a, "NORMAL": a + 1, "TEXCOORD_0": a + 2},
                "indices": a + 3, "material": n_parts + screen_materials.len(),
            }));
            screen_materials.push(json!({
                "name": crate::render::SCREEN_MATERIAL,
                "pbrMetallicRoughness": {"baseColorFactor": [0.003, 0.003, 0.004, 1.0], "metallicFactor": 0.0, "roughnessFactor": 0.2},
            }));
        }
        meshes.push(json!({"primitives": primitives}));
        let q = euler_quat(Vec3::from_array(part.rot));
        nodes.push(json!({"name": format!("part{i}"), "mesh": i,
            "translation": part.pos, "rotation": q.to_array()}));
    }
    materials.extend(screen_materials);
    // Image buffer views carry no target.
    for &v in &image_views {
        if let Some(o) = views[v].as_object_mut() {
            o.remove("target");
        }
    }
    while bin.len() % 4 != 0 {
        bin.push(0);
    }
    let mut doc = json!({
        "asset": {"version": "2.0", "generator": "Yugodo feature"},
        "scene": 0,
        "scenes": [{"nodes": (0..nodes.len()).collect::<Vec<_>>()}],
        "nodes": nodes, "meshes": meshes, "materials": materials,
        "accessors": accessors, "bufferViews": views,
        "buffers": [{"byteLength": bin.len()}],
    });
    if emissive_used {
        doc["extensionsUsed"] = json!(["KHR_materials_emissive_strength"]);
    }
    if !tex_images.is_empty() {
        doc["textures"] = json!((0..tex_images.len()).map(|i| json!({"source": i, "sampler": 0})).collect::<Vec<_>>());
        doc["images"] = json!(tex_images);
        // Linear, mipmapped, repeating.
        doc["samplers"] = json!([{"magFilter": 9729, "minFilter": 9987, "wrapS": 10497, "wrapT": 10497}]);
    }
    let mut text = serde_json::to_vec(&doc).unwrap_or_default();
    while text.len() % 4 != 0 {
        text.push(b' ');
    }
    let total = 12 + 8 + text.len() + 8 + bin.len();
    let mut out = Vec::with_capacity(total);
    out.extend_from_slice(b"glTF");
    out.extend_from_slice(&2u32.to_le_bytes());
    out.extend_from_slice(&(total as u32).to_le_bytes());
    out.extend_from_slice(&(text.len() as u32).to_le_bytes());
    out.extend_from_slice(b"JSON");
    out.extend_from_slice(&text);
    out.extend_from_slice(&(bin.len() as u32).to_le_bytes());
    out.extend_from_slice(b"BIN\0");
    out.extend_from_slice(&bin);
    out
}

/// A prop's parts by group (fixed group first), each as a .glb.
pub fn prop_groups(prop: &Prop) -> Vec<(String, Vec<u8>)> {
    group_names(prop)
        .into_iter()
        .map(|g| {
            let bytes = group_bytes(prop, &g);
            (g, bytes)
        })
        .collect()
}

/// A prop's group names, fixed group first.
pub fn group_names(prop: &Prop) -> Vec<String> {
    let mut names: Vec<String> = Vec::new();
    for p in &prop.parts {
        if !names.contains(&p.group) {
            names.push(p.group.clone());
        }
    }
    names.sort_by_key(|n| !n.is_empty());
    names
}

/// One group of a prop as a .glb (build only the groups that changed:
/// textured groups carry their PNGs).
pub fn group_bytes(prop: &Prop, group: &str) -> Vec<u8> {
    let parts: Vec<&Part> = prop.parts.iter().filter(|p| p.group == group).collect();
    group_glb(&parts)
}

/// The group has a part with a `material` or a `model` (drawn with PBR shading).
pub fn group_textured(prop: &Prop, group: &str) -> bool {
    prop.parts.iter().any(|p| p.group == group && (!p.material.is_plain() || p.shape == Shape::Model || crate::prefab::textured(p)))
}

/// The group is drawn with the physically based shader (fs_pbr): every
/// group is, unless all its parts ask for `shading: "toon"` (their own or
/// the prop's). Shading is per group: one GPU model, one shader.
pub fn group_pbr(prop: &Prop, group: &str) -> bool {
    let toon = |p: &Part| p.shading.or(prop.shading) == Some(Shading::Toon);
    let mut parts = prop.parts.iter().filter(|p| p.group == group).peekable();
    parts.peek().is_none() || !parts.all(toon) || group_textured(prop, group)
}

/// Per draw of a group's model: casts no shadow (`cast_shadow: false`).
pub fn shadowless_draws(model: &crate::model::Model) -> Vec<bool> {
    model
        .draws
        .iter()
        .map(|d| model.materials.get(d.material).is_some_and(|m| m.name.ends_with(NO_SHADOW)))
        .collect()
}

/// Per draw of a group's model: not drawn in the camera's picture
/// (`camera: false`); shadows, ray tracing and the reflection probe still
/// have it.
pub fn offstage_draws(model: &crate::model::Model) -> Vec<bool> {
    model
        .draws
        .iter()
        .map(|d| model.materials.get(d.material).is_some_and(|m| offstage_name(&m.name)))
        .collect()
}

/// The lamps (`light`) of one group of a prop, placed by the group's
/// `matrix` (see [`group_matrix`]): world space, radiance relative to the
/// main light.
pub fn group_lamps(prop: &Prop, group: &str, params: &Params, matrix: Mat4) -> Vec<pbr::PunctualLight> {
    group_lamp_list(prop, group, params, matrix).into_iter().map(|l| l.light).collect()
}

/// [`group_lamps`] with what only yugodo draws: soft core, cookie,
/// shadows, haze (see `render::lamp_fx`).
pub fn group_lamp_list(prop: &Prop, group: &str, params: &Params, matrix: Mat4) -> Vec<crate::render::Lamp> {
    if !matrix.is_finite() {
        return Vec::new();
    }
    prop.parts
        .iter()
        .filter(|p| p.group == group)
        .filter_map(|part| {
            let light = part.light.as_ref()?;
            let colour = light.color.as_deref().or(part.emissive.as_deref()).and_then(parse_color).unwrap_or([1.0; 3]);
            let colour = match light.kelvin {
                Some(k) => Vec3::from_array(kelvin_rgb(k)),
                None => Vec3::from_array(colour.map(|c| c.powf(2.2))),
            };
            let local = Mat4::from_translation(Vec3::from_array(part.pos)) * Mat4::from_quat(euler_quat(Vec3::from_array(part.rot)));
            let world = matrix * local;
            let range = light.range.get(params).clamp(0.05, 100.0);
            let mut radius = light.radius.unwrap_or(0.05);
            let kind = match light.kind {
                LampKind::Point => pbr::LightKind::Strip { half: Vec3::ZERO, radius },
                LampKind::AreaStrip => {
                    // Along the longest side of the part (or `length`).
                    let s = Vec3::from_array(part.size);
                    let axis = if s.x >= s.y && s.x >= s.z {
                        Vec3::X * s.x
                    } else if s.y >= s.z {
                        Vec3::Y * s.y
                    } else {
                        Vec3::Z * s.z
                    };
                    radius = light.radius.unwrap_or((s.x + s.y + s.z - axis.length()).max(0.02));
                    let axis = match light.length {
                        Some(l) => axis.normalize_or(Vec3::X) * l,
                        None => axis,
                    };
                    pbr::LightKind::Strip { half: world.transform_vector3(axis * 0.5), radius }
                }
                LampKind::Spot => {
                    let outer = (light.angle.get(params) * 0.5).clamp(1.0, 89.0).to_radians();
                    let softness = light.softness.get(params).clamp(0.0, 1.0);
                    pbr::LightKind::Spot { inner_cone: outer * (1.0 - softness).max(0.0), outer_cone: outer }
                }
            };
            let spot = light.kind == LampKind::Spot;
            // Spots shine along `dir` (default down). A strip with `dir`
            // shines into that half only (`strip_facing` in shading.wgsl);
            // bulbs and strips without one: zero, all around.
            let dir = match (light.kind, light.dir) {
                (LampKind::Spot, d) => d.map_or(Vec3::NEG_Y, Vec3::from_array),
                (LampKind::AreaStrip, Some(d)) => Vec3::from_array(d),
                _ => Vec3::ZERO,
            };
            Some(crate::render::Lamp {
                light: pbr::PunctualLight {
                    kind,
                    position: world.transform_point3(Vec3::ZERO),
                    direction: if spot { matrix.transform_vector3(dir).normalize_or(Vec3::NEG_Y) } else { matrix.transform_vector3(dir).normalize_or_zero() },
                    color: colour,
                    intensity: light.intensity.get(params).max(0.0) / LAMP_LUX,
                    range: Some(range),
                },
                radius,
                cookie: if spot { light.cookie.map_or(0.0, Cookie::code) } else { 0.0 },
                shadows: light.shadows,
                haze: if spot { light.haze.clamp(0.0, 1.0) } else { 0.0 },
                // The emitter: half the part's wider side across the light
                // (a round ceiling fixture's disc), for soft shadows.
                size: {
                    let s = Vec3::from_array(part.size);
                    let scale = matrix.transform_vector3(Vec3::ONE).length() / 3f32.sqrt();
                    (0.5 * s.x.max(s.z) * scale).max(radius)
                },
            })
        })
        .collect()
}

/// The glow sprites (`halo`) of one group of a prop, placed like
/// [`group_lamps`]: world centre, radius, colour (linear, HDR).
pub fn group_halos(prop: &Prop, group: &str, matrix: Mat4) -> Vec<crate::render::Halo> {
    if !matrix.is_finite() {
        return Vec::new();
    }
    let scale = matrix.transform_vector3(Vec3::ONE).length() / 3f32.sqrt();
    prop.parts
        .iter()
        .filter(|p| p.group == group && p.halo > 0.0 && p.halo_strength > 0.0)
        .map(|part| {
            let light_colour = part.light.as_ref().and_then(|l| match l.kelvin {
                Some(k) => Some(kelvin_rgb(k)),
                None => l.color.as_deref().and_then(parse_color).map(|c| c.map(|v| v.powf(2.2))),
            });
            let colour = match part.emissive.as_deref().and_then(parse_color) {
                Some(c) => Vec3::from_array(c.map(|v| v.powf(2.2))) * part.emissive_strength,
                None => Vec3::from_array(light_colour.unwrap_or([1.0; 3])) * 2.0,
            };
            crate::render::Halo {
                position: matrix.transform_point3(Vec3::from_array(part.pos)),
                radius: part.halo * scale,
                color: colour * part.halo_strength,
            }
        })
        .collect()
}

/// Where a prop's group goes this frame. `row_place` is where its
/// character stands (for `attach: character`), `body_turn` how far that
/// character's body has turned (radians, per its `source`) for following groups.
pub fn group_matrix(prop: &Prop, group: &str, params: &Params, row_place: Option<Mat4>, body_turn: impl Fn(&Follow) -> Option<f32>) -> Mat4 {
    let base = match prop.attach {
        Attach::World => Mat4::IDENTITY,
        // For a bone, `row_place` is the bone's frame (see `Attach::Bone`).
        Attach::Character { .. } | Attach::Bone { .. } => row_place.unwrap_or(Mat4::IDENTITY),
    };
    let local = Mat4::from_translation(get3(&prop.offset, params))
        * Mat4::from_rotation_y(prop.yaw.get(params).to_radians())
        * Mat4::from_scale(Vec3::splat(prop.scale.get(params).max(0.001)));
    let turn: f32 = prop
        .follow
        .iter()
        .filter(|f| f.group == group)
        .filter_map(|f| body_turn(f).map(|t| t * f.amount.get(params)))
        .sum();
    base * local * Mat4::from_rotation_y(turn)
}

/// One group's .glb as a model ready for `Gpu::upload_scene`. The shaded
/// side of each part is its own colour darkened (the plain material's shade
/// is a fixed grey, which would turn a black part light where it is shaded).
pub fn group_model(bytes: &[u8], name: &str) -> Res<crate::model::Model> {
    let sc = scene::load_bytes(bytes, name, None, scene::LoadOptions::default()).map_err(|e| e.to_string())?;
    let emissive: Vec<[f32; 3]> = sc.materials.iter().map(|m| m.emissive).collect();
    let (mut model, _) = crate::scenery::to_model(sc, name, bytes.len() as u64);
    // `emissive` (linear, times its strength): MToon adds it for props.
    for (m, e) in model.materials.iter_mut().zip(emissive) {
        m.pbr.emissive = e;
    }
    for m in &mut model.materials {
        m.shade_color = [m.base_color[0] * 0.45, m.base_color[1] * 0.45, m.base_color[2] * 0.5];
        // A `material` texture shows on the shaded side too.
        if m.base_tex.is_some() {
            m.shade_tex = m.base_tex;
        }
        // Sheer cloth is blended but writes depth (it stays in the blended
        // queue, sorted with the glass behind it): the sky and the haze,
        // which go by depth, are then behind the curtain, not drawn over it
        // as they are over glass.
        if sheer_of(&m.name).is_some() {
            m.z_write = true;
        }
    }
    Ok(model)
}

/// The features of a JSON file the audit tools read (normal-audit,
/// rough-check, texel-audit): a list of features, a settings file's
/// `features` (a file with `props` is a scene, read as one feature), or one
/// feature. An error names the feature `id` that failed.
pub fn list_from_json(value: Value) -> Result<Vec<Feature>, String> {
    let list = match value {
        Value::Array(a) => a,
        Value::Object(ref o) if o.contains_key("features") && !o.contains_key("props") => {
            o["features"].as_array().cloned().ok_or("`features` is not a list")?
        }
        v => vec![v],
    };
    let mut out = Vec::new();
    for v in list {
        let id = v.get("id").and_then(|i| i.as_str()).unwrap_or("?").to_owned();
        out.push(serde_json::from_value(v).map_err(|e| format!("{id}: {e}"))?);
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn glb_round_trips_through_the_scene_reader() {
        let part = |shape, group: &str| Part {
            shape,
            size: [0.5, 0.1, 0.5],
            pos: [0.0, 0.5, 0.0],
            rot: [0.0, 30.0, 0.0],
            color: "#202020".into(),
            metallic: 0.0,
            roughness: 0.5,
            group: group.into(),
            screen: None,
            material: Default::default(),
            texture_scale: 1.0,
            geom: Default::default(),
            emissive: None,
            emissive_strength: 1.0,
            light: None,
            cast_shadow: true,
            camera: true,
            halo: 0.0,
            halo_strength: 1.0,
            reflect: 1.0,
            transmission: crate::texgen::SHEER_TRANSMISSION,
            model: None,
            stretch: false,
            prefab: None,
            params: None,
            slots: None,
            what: None,
            shading: None,
        };
        let prop = Prop {
            id: "chair".into(),
            attach: Attach::Character { row: 0 },
            offset: zero3(),
            yaw: Num::Value(0.0),
            scale: one(),
            parts: vec![part(Shape::Box, ""), part(Shape::Cylinder, "seat"), part(Shape::Sphere, "seat")],
            follow: vec![],
            shading: None,
        };
        let groups = prop_groups(&prop);
        assert_eq!(groups.len(), 2);
        assert_eq!(groups[0].0, "");
        for (name, bytes) in groups {
            let scene = scene::load_bytes(&bytes, &name, None, scene::LoadOptions::default()).expect("reads");
            assert!(scene.report.triangles > 0, "{name}");
        }
    }

    #[test]
    fn sheer_parts_carry_their_transmission() {
        let json = r##"{"id":"s","title":"s","icon":"s","props":[{"id":"p","parts":[
            {"shape":"box","size":[1,2,0.004],"color":"#F0ECE4","material":"sheer"},
            {"shape":"box","size":[1,2,0.004],"color":"#F0ECE4","material":"sheer","transmission":0.3,"cast_shadow":false},
            {"shape":"box","size":[1,2,0.1],"color":"#808080"}]}]}"##;
        let f: Feature = serde_json::from_str(json).unwrap();
        f.validate().unwrap();
        // The default is not written back; another value is.
        let back = serde_json::to_string(&f).unwrap();
        assert_eq!(back.matches("transmission").count(), 1, "{back}");
        let sc = scene::load_bytes(&group_bytes(&f.props[0], ""), "s", None, scene::LoadOptions::default()).unwrap();
        let names: Vec<&str> = sc.materials.iter().map(|m| m.name.as_str()).collect();
        assert_eq!(sheer_of(names[0]), Some(crate::texgen::SHEER_TRANSMISSION), "{names:?}");
        assert_eq!(sheer_of(names[1]), Some(0.3));
        assert!(names[1].ends_with(NO_SHADOW));
        assert_eq!(sheer_of(names[2]), None);
        // Blended, and the base colour's alpha is what does not pass.
        assert_eq!(sc.materials[0].alpha_mode, scene::AlphaMode::Blend);
        assert!((sc.materials[0].base_color[3] - (1.0 - crate::texgen::SHEER_TRANSMISSION)).abs() < 1e-4);
        assert!((sc.materials[1].base_color[3] - 0.7).abs() < 1e-4);
        // Out of range is refused.
        let bad = json.replace("0.3", "1.5");
        assert!(serde_json::from_str::<Feature>(&bad).unwrap().validate().is_err());
    }

    #[test]
    fn params_resolve_and_bad_refs_are_refused() {
        let text = r#"{"id":"x","title":"X",
            "params":[{"key":"turn","type":"float","min":-180,"max":180,"value":30}],
            "poses":[{"row":0,"turn":"$turn"}]}"#;
        let f: Feature = serde_json::from_str(text).unwrap();
        f.validate().unwrap();
        let o = f.pose_for(0, &f.values(None)).unwrap();
        assert!((o.turn - 30f32.to_radians()).abs() < 1e-5);
        let bad: Feature = serde_json::from_str(&text.replace("$turn", "$nope")).unwrap();
        assert!(bad.validate().is_err());
    }

    #[test]
    fn pose_names_split_into_bones_and_nodes() {
        let text = r#"{"id":"x","title":"X",
            "params":[{"key":"tilt","type":"float","min":-90,"max":90,"value":25}],
            "poses":[{"row":0,"bones":{"leftUpperLeg":[-85,0,0],"J_Sec_L_SkirtFront0":["$tilt",0,0]}}]}"#;
        let f: Feature = serde_json::from_str(text).unwrap();
        f.validate().unwrap();
        let o = f.pose_for(0, &f.values(None)).unwrap();
        assert_eq!(o.bones.len(), 1);
        assert_eq!(o.nodes.len(), 1);
        assert_eq!(o.nodes[0].0, "J_Sec_L_SkirtFront0");
        assert!(o.nodes[0].1.angle_between(euler_quat(Vec3::new(25.0, 0.0, 0.0))) < 1e-5);
        // A humanoid name with the wrong case is a typo, refused.
        let typo: Feature = serde_json::from_str(&text.replace("leftUpperLeg", "LeftUpperleg")).unwrap();
        assert!(typo.validate().is_err());
    }

    #[test]
    fn pose_skirt_helpers_are_read() {
        let text = r#"{"id":"x","title":"X",
            "params":[{"key":"g","type":"float","min":0,"max":3,"value":0.5}],
            "poses":[{"row":0,"follow":{"J_Sec_L_SkirtFront0":0.35},"skirt_gravity":"$g",
              "colliders":[{"bone":"leftUpperLeg","from":[0.08,0.9,0],"to":[0.06,0.55,0],"radius":0.057},
                           {"bone":"hips","from":[0,0.95,0.05],"radius":0.1},{"plane_y":0.52}]}]}"#;
        let f: Feature = serde_json::from_str(text).unwrap();
        f.validate().unwrap();
        let o = f.pose_for(0, &f.values(None)).unwrap();
        assert_eq!(o.follow, vec![("J_Sec_L_SkirtFront0".to_string(), 0.35)]);
        assert_eq!(o.skirt_gravity, Some(0.5));
        let moved: Feature = serde_json::from_str(&text.replace(r#""skirt_gravity""#, r#""offsets":{"J_Sec_L_SkirtFront0":[0,0.1,-0.02]},"skirt_gravity""#)).unwrap();
        moved.validate().unwrap();
        assert_eq!(moved.pose_for(0, &moved.values(None)).unwrap().offsets, vec![("J_Sec_L_SkirtFront0".to_string(), Vec3::new(0.0, 0.1, -0.02))]);
        assert_eq!(o.colliders.len(), 3);
        assert_eq!(o.colliders[1].1, o.colliders[1].2, "no `to`: a sphere");
        let (bone, from, _, r) = &o.colliders[2];
        assert!(bone.is_none() && (from.y + r - 0.52).abs() < 1e-5, "plane top at 0.52");
        // A collider without a size is refused.
        let bad: Feature = serde_json::from_str(&text.replace(r#","radius":0.1"#, "")).unwrap();
        assert!(bad.validate().is_err());
    }

    #[test]
    fn body_twist_moves_to_hips() {
        let mut pose = rig::HumanoidPose::new();
        pose.set(rig::HumanoidBone::Chest, Quat::from_rotation_y(0.5));
        let o = PoseOverride { body_to_hips: 1.0, ..Default::default() };
        apply_override(&mut pose, &o);
        let hips = pose.get(rig::HumanoidBone::Hips).unwrap();
        assert!((yaw_of(hips) - 0.5).abs() < 1e-4);
        assert!(yaw_of(pose.get(rig::HumanoidBone::Chest).unwrap()).abs() < 1e-4);
    }

    #[test]
    fn sway_follows_twist_softly_and_idles() {
        let text = r#"{"id":"x","title":"X",
            "params":[{"key":"amp","type":"float","min":0,"max":15,"value":5}],
            "props":[{"id":"seat","parts":[{"shape":"box","size":[1,1,1],"group":"swivel"}],
                      "follow":[{"group":"swivel","row":0,"source":"sway"}]}],
            "poses":[{"row":0,"sway":{"amplitude":"$amp","period":6,"follow_twist":0.5,"max":20,"smooth":0.5}}]}"#;
        let f: Feature = serde_json::from_str(text).unwrap();
        f.validate().unwrap();
        assert_eq!(f.props[0].follow[0].source, FollowSource::Sway);
        let s = f.pose_for(0, &f.values(None)).unwrap().sway.unwrap();
        assert_eq!(s.amplitude, 5.0);
        // A huge tracked twist stays under the limit; idle adds at most 5°.
        let mut st = SwayState::default();
        let mut most: f32 = 0.0;
        for _ in 0..600 {
            most = most.max(st.step(Some(&s), 3.0, 1.0 / 60.0).abs());
        }
        assert!(most.to_degrees() < 25.5 && most.to_degrees() > 15.0, "{}", most.to_degrees());
        // No twist: only the idle sway, which moves.
        let mut st = SwayState::default();
        let a: Vec<f32> = (0..240).map(|_| st.step(Some(&s), 0.0, 1.0 / 60.0).to_degrees()).collect();
        assert!(a.iter().all(|v| v.abs() <= 5.01));
        assert!(a.iter().cloned().fold(f32::MIN, f32::max) > 2.0);
        // Without sway it rests.
        assert_eq!(st.step(None, 1.0, 0.1), 0.0);
    }

    #[test]
    fn pose_loop_eases_between_a_and_b_and_props_ride_bones() {
        let text = r#"{"id":"x","title":"X",
            "params":[{"key":"every","type":"float","min":2,"max":30,"value":6}],
            "props":[{"id":"cup","attach":{"to":"bone","row":0,"bone":"rightHand"},
                      "parts":[{"shape":"cylinder","size":[0.06,0.06,0.06]}]}],
            "poses":[{"row":0,"bones":{"rightLowerArm":[0,90,0]},
                      "loop":{"period":"$every","hold":1,"move":1,"bones":{"rightLowerArm":[0,140,0]}}}]}"#;
        let f: Feature = serde_json::from_str(text).unwrap();
        f.validate().unwrap();
        assert_eq!(f.props[0].attach, Attach::Bone { row: 0, bone: BoneRef(rig::HumanoidBone::RightHand) });
        assert_eq!(f.props[0].attach.row(), Some(0));
        let lp = f.pose_for(0, &f.values(None)).unwrap().pose_loop.unwrap();
        // 6 s round: rest 3 s at A, 1 s up, 1 s at B, 1 s down.
        assert_eq!(lp.weight(1.0), 0.0);
        assert!((lp.weight(3.5) - 0.5).abs() < 1e-4);
        assert_eq!(lp.weight(4.5), 1.0);
        assert!(lp.weight(5.9) < 0.05);
        // Blending: halfway between A and B.
        let mut o = f.pose_for(0, &f.values(None)).unwrap();
        o.loop_weight = 0.5;
        let mut pose = rig::HumanoidPose::new();
        apply_override(&mut pose, &o);
        let q = pose.get(rig::HumanoidBone::RightLowerArm).unwrap();
        assert!(q.angle_between(euler_quat(Vec3::new(0.0, 115.0, 0.0))) < 1e-3);
        // A bad bone name is refused when read.
        assert!(serde_json::from_str::<Feature>(&text.replace("\"rightHand\"", "\"rightHnd\"")).is_err());
        let bad: Feature = serde_json::from_str(&text.replace("\"bones\":{\"rightLowerArm\":[0,140", "\"bones\":{\"skirt\":[0,140")).unwrap();
        assert!(bad.validate().is_err());
    }
}
