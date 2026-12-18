//! Everything the panel can change, as one value that can be saved, compared,
//! undone and patched.
//!
//! The window's live state (view, light, display options, characters, AI
//! cards) is copied into a [`Settings`] snapshot every frame. The panel edits
//! the snapshot; when it differs from the live state the window applies it.
//! The undo history ([`History`]) stores pairs of snapshots, so the panel,
//! the mouse and the control interface (the AI) all land in the same record.
//!
//! A workspace is a folder under `workspaces/` with one `workspace.json`
//! holding a [`Settings`]; switching workspaces loads the whole set.
//!
//! Nothing in here depends on the window or the UI library.

use crate::Res;
use crate::camera::{self, Preset, View};
use crate::light::Lighting;
use glam::Vec3;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};

/// Name of the settings file inside a workspace folder.
pub const WORKSPACE_FILE: &str = "workspace.json";
/// Undo steps kept; the oldest are dropped first.
pub const HISTORY_LIMIT: usize = 200;
/// Largest settings document accepted from a file or the control interface.
pub const MAX_SETTINGS_BYTES: usize = 256 * 1024;

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Settings {
    /// Interface language: `en` (default) or `zh-TW`. Not part of a
    /// workspace: switching workspaces keeps the language.
    pub language: String,
    pub display: Display,
    /// One row per character, standing side by side.
    pub characters: Vec<Character>,
    /// The scene the characters stand in.
    pub scene: SceneSettings,
    /// Character rows transparent mode shows (row indices); character 1
    /// by default.
    pub transparent_rows: Vec<usize>,
    pub camera: CameraSettings,
    pub light: LightSettings,
    /// Inverse kinematics on top of the motion (feet on the ground).
    pub ik: IkSettings,
    /// Cards described by data, added by the AI (see [`AiCard`]).
    pub ai_cards: Vec<AiCard>,
    /// Feature packs the AI added (see [`crate::feature`]): props, poses,
    /// and knobs (their knobs are the AI card with the same id).
    /// Shared, copied only when changed: the window copies its settings a
    /// few times every frame (undo, the panel, the last drawn state), and
    /// a room of feature packs made each copy 1.4 ms and each drop 0.6 ms.
    #[serde(skip_serializing_if = "Shared::is_empty")]
    pub features: Shared<Vec<crate::feature::Feature>>,
    /// Post-processing parameters (`fx` crate keys, see `fx::settings::PARAMS`)
    /// that differ from the plain picture: numbers, or `[r, g, b]` for colours.
    #[serde(skip_serializing_if = "BTreeMap::is_empty")]
    pub fx: BTreeMap<String, Value>,
    /// Shader presets the user saved in this workspace.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub shader_presets: Vec<SavedPreset>,
    /// The workspace's workflow (`flow` crate document): what moves the
    /// characters. The idle and expression cards edit its parameters.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub flow: Option<Value>,
    /// Folder of the workspace these settings came from. Not saved in the
    /// file; kept here so that undoing a workspace switch also puts the
    /// folder back.
    #[serde(skip)]
    pub workspace: Option<String>,
}

/// A value shared between copies of the settings: cloning shares it,
/// changing it (through `DerefMut`) copies it first if others share it, and
/// comparing two copies that still share it is immediate. Serialised as the
/// value itself.
#[derive(Debug, Default)]
pub struct Shared<T>(std::sync::Arc<T>);

impl<T: Serialize> Serialize for Shared<T> {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        (*self.0).serialize(serializer)
    }
}

impl<'de, T: Deserialize<'de>> Deserialize<'de> for Shared<T> {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        T::deserialize(deserializer).map(|v| Shared(std::sync::Arc::new(v)))
    }
}

impl<T> Clone for Shared<T> {
    fn clone(&self) -> Self {
        Shared(self.0.clone())
    }
}

impl<T: PartialEq> PartialEq for Shared<T> {
    fn eq(&self, other: &Self) -> bool {
        std::sync::Arc::ptr_eq(&self.0, &other.0) || *self.0 == *other.0
    }
}

impl<T: PartialEq> PartialEq<T> for Shared<T> {
    fn eq(&self, other: &T) -> bool {
        *self.0 == *other
    }
}

impl<T> std::ops::Deref for Shared<T> {
    type Target = T;
    fn deref(&self) -> &T {
        &self.0
    }
}

impl<T: Clone> std::ops::DerefMut for Shared<T> {
    fn deref_mut(&mut self) -> &mut T {
        std::sync::Arc::make_mut(&mut self.0)
    }
}

impl<T> From<T> for Shared<T> {
    fn from(value: T) -> Self {
        Shared(std::sync::Arc::new(value))
    }
}

impl<T> Shared<Vec<T>> {
    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }
}

impl Default for Settings {
    fn default() -> Self {
        Settings {
            language: "en".to_string(),
            display: Display::default(),
            characters: vec![Character::default()],
            scene: SceneSettings::default(),
            transparent_rows: vec![0],
            camera: CameraSettings::from(&View::studio()),
            light: LightSettings::from(&Lighting::studio()),
            ik: IkSettings::default(),
            ai_cards: Vec::new(),
            features: Shared::default(),
            fx: BTreeMap::new(),
            shader_presets: Vec::new(),
            flow: None,
            workspace: None,
        }
    }
}

/// Inverse kinematics applied after the motion has posed a character.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct IkSettings {
    /// Keep the feet on the ground (src/foot_ik.rs): no foot under the
    /// floor, a foot close to it planted flat on it, the pelvis lowered
    /// when a leg cannot reach. On unless switched off; workspaces saved
    /// before it existed get it too.
    pub foot_grounding: bool,
}

impl Default for IkSettings {
    fn default() -> Self {
        IkSettings { foot_grounding: true }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Display {
    /// Multisample anti-aliasing on or off.
    pub msaa: bool,
    /// Samples per pixel when on; rounded down to what the GPU supports.
    pub msaa_samples: u32,
    /// Scene background, sRGB. With the studio backdrop, the colour of its
    /// middle.
    pub background: [u8; 3],
    /// Behind the characters when no scene file is shown: `studio` (a soft
    /// gradient and a grid floor with the characters' shadows) or `flat`
    /// (the background colour alone).
    pub backdrop: String,
    pub vsync: bool,
    /// Render debug view (index into `crate::debug_view::VIEWS`; 0 the
    /// final picture). Saved only when not 0.
    #[serde(skip_serializing_if = "is_zero_u32")]
    pub debug_view: u32,
}

fn is_zero_u32(value: &u32) -> bool {
    *value == 0
}

impl Default for Display {
    fn default() -> Self {
        Display {
            msaa: true,
            msaa_samples: crate::render::SAMPLE_COUNT,
            background: STUDIO_BACKGROUND,
            backdrop: BACKDROP_STUDIO.to_string(),
            vsync: true,
            debug_view: 0,
        }
    }
}

/// The window's default background: the middle of the studio backdrop.
pub const STUDIO_BACKGROUND: [u8; 3] = [0x3c, 0x3e, 0x42];
/// [`Display::backdrop`] values.
pub const BACKDROP_STUDIO: &str = "studio";
pub const BACKDROP_FLAT: &str = "flat";

impl Display {
    /// The studio backdrop is on (anything but `flat`).
    pub fn studio(&self) -> bool {
        self.backdrop != BACKDROP_FLAT
    }

    /// The sample count to draw with.
    pub fn samples(&self) -> u32 {
        if self.msaa { self.msaa_samples.max(1) } else { 1 }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Character {
    /// Model name relative to the models folder; none shows nothing.
    pub model: Option<String>,
    /// Hidden characters stay in the list but are not drawn.
    pub visible: bool,
    /// Objects of this character hidden in the object list (keys of
    /// [`crate::model::Outline`]: `n<node>` or `n<node>/m<material>`).
    #[serde(skip_serializing_if = "BTreeSet::is_empty")]
    pub hidden: BTreeSet<String>,
    /// Where the character stands, set by hand; none stands it beside the
    /// others automatically.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub placement: Option<Placement>,
    /// Its shader (the Shader card): none draws it plain.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub shader: Option<ShaderChoice>,
    /// Its TOON layer (the TOON card): the `toon.*` values changed from
    /// their defaults. The character's own, whatever its shader.
    #[serde(skip_serializing_if = "BTreeMap::is_empty")]
    pub toon: BTreeMap<String, f64>,
}

impl Character {
    /// `light` with this character's stored TOON values on top.
    fn toon_onto(&self, light: &mut fx::toon::ToonLight) {
        for (key, value) in &self.toon {
            light.set(key, *value);
        }
    }

    /// Store `light` (what differs from the defaults).
    fn store_toon(&mut self, light: &fx::toon::ToonLight) {
        self.toon = light.overrides().into_iter().map(|(key, value)| (key.to_string(), value)).collect();
    }
}

/// One character's shader as the workspace keeps it: which shader, the
/// preset its values started from (a built-in preset id or the name of a
/// user preset), and the values changed since.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Default)]
#[serde(default)]
pub struct ShaderChoice {
    /// Shader id (`fx::settings::SHADERS`); none is no shader.
    pub shader: Option<String>,
    pub preset: String,
    /// Parameter key to value: a number, or `[r, g, b]` for colours.
    #[serde(skip_serializing_if = "BTreeMap::is_empty")]
    pub overrides: BTreeMap<String, Value>,
}

impl ShaderChoice {
    /// What to save for a character's shader.
    pub fn from_fx(shader: &fx::shaders::CharacterShader) -> ShaderChoice {
        ShaderChoice {
            shader: shader.shader().map(str::to_string),
            preset: shader.preset.clone(),
            overrides: shader
                .overrides()
                .into_iter()
                .map(|(key, value)| (key.to_string(), fx_value_to_json(value)))
                .collect(),
        }
    }

    /// The character's shader, with the workspace's user presets.
    pub fn to_fx(&self, user_presets: &[fx::shaders::UserPreset]) -> fx::shaders::CharacterShader {
        let overrides: Vec<(String, fx::shaders::Value)> = self
            .overrides
            .iter()
            .filter_map(|(key, value)| Some((key.clone(), fx_value_from_json(value)?)))
            .collect();
        fx::shaders::CharacterShader::restore(self.shader.as_deref(), &self.preset, &overrides, user_presets)
    }
}

/// A shader preset saved by the user in this workspace.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Default)]
#[serde(default)]
pub struct SavedPreset {
    pub shader: String,
    pub name: String,
    pub values: BTreeMap<String, Value>,
}

/// User presets kept per workspace at most.
pub const MAX_SHADER_PRESETS: usize = 64;

fn fx_value_to_json(value: fx::shaders::Value) -> Value {
    match value {
        fx::shaders::Value::Number(n) => Value::from(n),
        fx::shaders::Value::Color(rgb) => Value::from(rgb.iter().map(|&c| c as f64).collect::<Vec<_>>()),
    }
}

fn fx_value_from_json(value: &Value) -> Option<fx::shaders::Value> {
    match value {
        Value::Array(rgb) if rgb.len() == 3 => {
            let c = |i: usize| rgb[i].as_f64().unwrap_or(0.0).clamp(0.0, 1.0) as f32;
            Some(fx::shaders::Value::Color([c(0), c(1), c(2)]))
        }
        Value::Bool(on) => Some(fx::shaders::Value::Number(f64::from(u8::from(*on)))),
        other => other.as_f64().filter(|n| n.is_finite()).map(fx::shaders::Value::Number),
    }
}

/// Whether an `fx` key belongs to a character shader (its old global switch
/// or one of its parameters), not to the whole picture.
pub fn is_shader_key(key: &str) -> bool {
    let key = fx::settings::migrate_key(key);
    let id = key.split_once('.').map_or(key.as_ref(), |(id, _)| id);
    fx::settings::shader_descriptor(id).is_some()
}

/// A character's place, relative to the scene (its position, turn and
/// scale apply), or to the world when there is no scene: metres on the
/// floor plane, height above it, and facing (degrees about the vertical).
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize, Default)]
#[serde(default)]
pub struct Placement {
    pub x: f32,
    pub z: f32,
    pub height: f32,
    pub yaw: f32,
}

impl Placement {
    /// Values brought into range (finite, inside the scene limits).
    pub fn clamped(self) -> Placement {
        let f = |v: f32, limit: f32| if v.is_finite() { v.clamp(-limit, limit) } else { 0.0 };
        Placement {
            x: f(self.x, SCENE_MAX_OFFSET),
            z: f(self.z, SCENE_MAX_OFFSET),
            height: f(self.height, SCENE_MAX_OFFSET),
            yaw: f(self.yaw, 180.0),
        }
    }
}

impl Default for Character {
    fn default() -> Self {
        Character {
            model: None,
            visible: true,
            hidden: BTreeSet::new(),
            placement: None,
            shader: None,
            toon: BTreeMap::new(),
        }
    }
}

/// The scene card: which scene file, shown or not, and where it goes.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct SceneSettings {
    /// Scene file relative to the scenes folder (`folder/file.glb`); none
    /// shows no scene.
    pub file: Option<String>,
    pub visible: bool,
    /// Where the scene's origin goes, metres. The characters stand around
    /// the world origin.
    pub position: [f32; 3],
    /// Turn about the vertical axis, degrees.
    pub yaw: f32,
    pub scale: f32,
    /// Scene brightness, EV (the characters are not changed).
    pub exposure: f32,
    /// The procedural sky behind the scene (off: the background colour).
    pub sky: bool,
    /// Sky light on the scene, as a fraction of the main light.
    pub ambient: f32,
    /// Leave out walls and furniture that hide the characters.
    pub cutaway: bool,
}

impl Default for SceneSettings {
    fn default() -> Self {
        SceneSettings {
            file: None,
            visible: true,
            position: [0.0; 3],
            yaw: 0.0,
            scale: 1.0,
            exposure: 0.0,
            sky: true,
            ambient: 0.3,
            cutaway: true,
        }
    }
}

/// Limits of the scene card's exposure (EV) and ambient light.
pub const SCENE_EXPOSURE: (f32, f32) = (-4.0, 4.0);
pub const SCENE_AMBIENT: (f32, f32) = (0.0, 2.0);

/// Limits of the scene placement.
pub const SCENE_MAX_OFFSET: f32 = 500.0;
pub const SCENE_SCALE: (f32, f32) = (0.01, 100.0);

/// Saved views kept at most (`camera.views`).
pub const MAX_SAVED_VIEWS: usize = 32;
/// Longest name of a saved view, in characters.
pub const MAX_VIEW_NAME: usize = 40;

/// A camera anchored in the world, in a form that serialises: the fixed
/// view in use (`camera.fixed`) or a saved one (`camera.views`). Metres and
/// degrees; see [`camera::Fixed`].
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct SavedView {
    pub eye: [f32; 3],
    pub target: [f32; 3],
    /// Vertical field of view, degrees.
    #[serde(default = "default_view_fov")]
    pub fov: f32,
}

fn default_view_fov() -> f32 {
    camera::FIXED_FOV_DEGREES
}

impl SavedView {
    /// The camera it describes; none when the numbers cannot be a camera.
    pub fn fixed(&self) -> Option<camera::Fixed> {
        camera::Fixed::new(Vec3::from_array(self.eye), Vec3::from_array(self.target), self.fov)
    }
}

impl From<camera::Fixed> for SavedView {
    fn from(fixed: camera::Fixed) -> Self {
        SavedView { eye: fixed.eye.to_array(), target: fixed.target.to_array(), fov: fixed.fov_degrees }
    }
}

/// The `display/quality` values a shot rig may override.
pub const SHOT_GRADE_KEYS: [&str; 5] = ["exposure_compensation", "auto_wb_strength", "contrast", "saturation", "atmosphere_haze"];
/// Shot lights a rig carries at most (key, rim, fill).
pub const MAX_SHOT_LIGHTS: usize = 3;

/// One light of a shot rig, placed relative to the camera so it moves with
/// the view: meant to light the characters only (key / rim / fill).
///
/// Stored and passed through the control interface, but not drawn yet: the
/// engine has no light that reaches the characters without the room (see
/// the README, "視角的燈光設定").
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct ShotLight {
    /// `key`, `rim` or `fill`.
    pub role: String,
    /// Where the light comes from, as seen from the subject, relative to
    /// the camera: degrees around the vertical axis (0 from the camera,
    /// positive towards the camera's right, 180 from behind the subject)
    /// and degrees above the horizon.
    pub azimuth: f32,
    pub elevation: f32,
    /// Colour temperature, kelvin (6500 is white).
    pub kelvin: f32,
    /// A colour instead of the temperature, linear RGB 0 to 1.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub color: Option<[f32; 3]>,
    /// Brightness relative to the sun (1 = as bright).
    pub intensity: f32,
    /// 0 hard (a small source) to 1 soft (a large one).
    pub softness: f32,
}

impl Default for ShotLight {
    fn default() -> Self {
        ShotLight { role: "key".to_string(), azimuth: 40.0, elevation: 30.0, kelvin: 6500.0, color: None, intensity: 1.0, softness: 0.5 }
    }
}

impl ShotLight {
    /// Every value inside its range; an unknown role becomes `key`.
    fn normalised(&self) -> ShotLight {
        let finite = |value: f32, fallback: f32| if value.is_finite() { value } else { fallback };
        ShotLight {
            role: if ["key", "rim", "fill"].contains(&self.role.as_str()) { self.role.clone() } else { "key".to_string() },
            azimuth: (finite(self.azimuth, 0.0) + 180.0).rem_euclid(360.0) - 180.0,
            elevation: finite(self.elevation, 0.0).clamp(-89.0, 89.0),
            kelvin: finite(self.kelvin, 6500.0).clamp(1000.0, 20000.0),
            color: self.color.filter(|c| c.iter().all(|v| v.is_finite())).map(|c| c.map(|v| v.clamp(0.0, 1.0))),
            intensity: finite(self.intensity, 1.0).clamp(0.0, 16.0),
            softness: finite(self.softness, 0.5).clamp(0.0, 1.0),
        }
    }
}

/// The light a saved view brings along: put on when the view is recalled,
/// taken off again when the camera leaves it (see [`Settings::apply_shot`]).
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct ShotRig {
    /// `display/quality` values for this view, by key ([`SHOT_GRADE_KEYS`]).
    #[serde(skip_serializing_if = "BTreeMap::is_empty")]
    pub grade: BTreeMap<String, f64>,
    /// The sun for this view: azimuth and elevation, degrees (as
    /// `POST /api/window/light?az=&el=`).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub sun: Option<[f32; 2]>,
    /// Lights for the characters, relative to the camera (not drawn yet).
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub lights: Vec<ShotLight>,
}

impl ShotRig {
    /// Known keys with values in their range, at most [`MAX_SHOT_LIGHTS`]
    /// lights.
    pub fn normalised(&self) -> ShotRig {
        let grade = SHOT_GRADE_KEYS
            .iter()
            .filter_map(|key| {
                let value = self.grade.get(*key).copied().filter(|v| v.is_finite())?;
                let value = match fx::settings::param(key).map(|p| p.kind) {
                    Some(fx::settings::Kind::Float { min, max, .. }) => value.clamp(min as f64, max as f64),
                    _ => value,
                };
                Some((key.to_string(), value))
            })
            .collect();
        ShotRig {
            grade,
            sun: self.sun.filter(|s| s.iter().all(|v| v.is_finite())),
            lights: self.lights.iter().take(MAX_SHOT_LIGHTS).map(ShotLight::normalised).collect(),
        }
    }
}

/// A saved view: where the camera is and, when it has one, its shot rig.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Bookmark {
    pub eye: [f32; 3],
    pub target: [f32; 3],
    /// Vertical field of view, degrees.
    #[serde(default = "default_view_fov")]
    pub fov: f32,
    /// The light this view brings along.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub rig: Option<ShotRig>,
}

impl Bookmark {
    pub fn view(&self) -> SavedView {
        SavedView { eye: self.eye, target: self.target, fov: self.fov }
    }

    /// The camera it describes; none when the numbers cannot be a camera.
    pub fn fixed(&self) -> Option<camera::Fixed> {
        self.view().fixed()
    }
}

/// The shot rig that is on: whose it is and what it replaced, so leaving
/// the view puts everything back.
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct ActiveShot {
    /// The saved view it came from.
    pub name: String,
    /// The stored `display/quality` values it replaced (null: none stored,
    /// the default).
    pub base_grade: BTreeMap<String, Option<Value>>,
    /// The sun direction it replaced, when the rig moved the sun.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub base_sun: Option<[f32; 3]>,
}

/// The name of a saved view as it is stored: trimmed, 1 to
/// [`MAX_VIEW_NAME`] characters, nothing unprintable.
pub fn view_name(text: &str) -> Res<String> {
    let name = text.trim();
    if name.is_empty() || name.chars().count() > MAX_VIEW_NAME || name.chars().any(char::is_control) {
        return Err(format!("a view name is 1 to {MAX_VIEW_NAME} characters"));
    }
    Ok(name.to_string())
}

/// [`View`] in a form that serialises.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct CameraSettings {
    /// `body`, `face` or `fixed` (then `fixed` says where the camera is).
    pub preset: String,
    pub yaw: f32,
    pub pitch: f32,
    pub distance: f32,
    pub pan: [f32; 3],
    /// Mouse rotation, panning and zoom in the 3D area.
    pub mouse: bool,
    /// Preset `fixed`: the camera anchored in the world (it does not follow
    /// the characters).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub fixed: Option<SavedView>,
    /// Saved views by name (bookmarks). Recalling one makes it the fixed
    /// camera.
    #[serde(skip_serializing_if = "BTreeMap::is_empty")]
    pub views: BTreeMap<String, Bookmark>,
    /// The shot rig that is on (from a recalled view), with what it
    /// replaced.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub shot: Option<ActiveShot>,
}

impl Default for CameraSettings {
    fn default() -> Self {
        CameraSettings::from(&View::studio())
    }
}

impl From<&View> for CameraSettings {
    fn from(view: &View) -> Self {
        CameraSettings {
            preset: view.preset.name().to_string(),
            yaw: view.yaw_degrees,
            pitch: view.pitch_degrees,
            distance: view.distance,
            pan: view.pan.to_array(),
            mouse: true,
            fixed: view.preset.fixed().map(SavedView::from),
            views: BTreeMap::new(),
            shot: None,
        }
    }
}

impl CameraSettings {
    /// The view these settings describe, with every value inside the range
    /// the camera accepts.
    pub fn view(&self) -> View {
        let finite = |value: f32, fallback: f32| if value.is_finite() { value } else { fallback };
        View {
            preset: match (self.preset.as_str(), self.fixed.and_then(|saved| saved.fixed())) {
                ("fixed", Some(fixed)) => Preset::Fixed(fixed),
                _ => Preset::parse(&self.preset).unwrap_or(Preset::Body),
            },
            yaw_degrees: finite(self.yaw, 0.0).rem_euclid(360.0),
            pitch_degrees: finite(self.pitch, 0.0).clamp(-camera::MAX_PITCH, camera::MAX_PITCH),
            distance: finite(self.distance, 1.0).clamp(camera::MIN_DISTANCE, camera::MAX_DISTANCE),
            pan: Vec3::from_array(self.pan.map(|v| finite(v, 0.0))),
        }
    }

    /// These settings showing `view`: the mouse switch and the saved views
    /// stay.
    pub fn with_view(&self, view: &View) -> CameraSettings {
        CameraSettings { mouse: self.mouse, views: self.views.clone(), shot: self.shot.clone(), ..CameraSettings::from(view) }
    }

    /// Make the saved view `name` the camera. False when there is none.
    pub fn recall(&mut self, name: &str) -> bool {
        let Some(saved) = self.views.get(name).map(Bookmark::view).filter(|saved| saved.fixed().is_some()) else {
            return false;
        };
        self.preset = "fixed".to_string();
        self.fixed = Some(saved);
        true
    }

    /// Keep `fixed` under `name` (replacing the camera of a view of that
    /// name; its shot rig stays).
    pub fn save_view(&mut self, name: &str, fixed: camera::Fixed) -> Res<String> {
        let name = view_name(name)?;
        if !self.views.contains_key(&name) && self.views.len() >= MAX_SAVED_VIEWS {
            return Err(format!("at most {MAX_SAVED_VIEWS} saved views; remove one first"));
        }
        let saved = SavedView::from(fixed);
        let rig = self.views.get(&name).and_then(|old| old.rig.clone());
        self.views.insert(name.clone(), Bookmark { eye: saved.eye, target: saved.target, fov: saved.fov, rig });
        Ok(name)
    }
}

/// [`Lighting`] in a form that serialises. The direction vector is stored as
/// it is, so the default light survives a round trip bit for bit.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct LightSettings {
    /// Unit vector from the model towards the light.
    pub direction: [f32; 3],
}

impl Default for LightSettings {
    fn default() -> Self {
        LightSettings::from(&Lighting::studio())
    }
}

impl From<&Lighting> for LightSettings {
    fn from(light: &Lighting) -> Self {
        LightSettings {
            direction: light.direction().to_array(),
        }
    }
}

impl LightSettings {
    pub fn lighting(&self) -> Lighting {
        Lighting::from_direction(self.direction).unwrap_or_default()
    }

    pub fn from_angles(azimuth: f32, elevation: f32) -> LightSettings {
        LightSettings::from(&Lighting::from_angles(azimuth, elevation))
    }
}

/// A card the AI describes with data. The panel draws one control per
/// parameter, so a new feature needs a new card, not new panel code.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct AiCard {
    /// Unique among the cards; letters, digits, `-` and `_`.
    pub id: String,
    pub title: String,
    /// One or two characters shown in the card's icon box.
    #[serde(default)]
    pub icon: String,
    #[serde(default = "yes")]
    pub enabled: bool,
    #[serde(default)]
    pub params: Vec<AiParam>,
}

fn yes() -> bool {
    true
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct AiParam {
    pub key: String,
    #[serde(default)]
    pub label: String,
    #[serde(flatten)]
    pub kind: ParamKind,
    /// Current value; checked and corrected by [`AiParam::normalise`].
    #[serde(default)]
    pub value: Value,
    /// Value the parameter starts at and goes back to; the current value
    /// when the card does not give one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub default: Option<Value>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum ParamKind {
    Float {
        min: f64,
        max: f64,
        #[serde(default)]
        step: f64,
    },
    Int {
        min: i64,
        max: i64,
    },
    Bool,
    Choice {
        options: Vec<String>,
    },
    /// `RRGGBB`.
    Color,
    Text,
}

impl AiParam {
    /// Make the value fit the kind: numbers clamped to the range, choices
    /// limited to the options, missing values set to the lowest choice.
    pub fn normalise(&mut self) {
        self.value = match &self.kind {
            ParamKind::Float { min, max, .. } => {
                let (lo, hi) = (min.min(*max), min.max(*max));
                let value = self.value.as_f64().filter(|v| v.is_finite()).unwrap_or(lo);
                Value::from(value.clamp(lo, hi))
            }
            ParamKind::Int { min, max } => {
                let (lo, hi) = ((*min).min(*max), (*min).max(*max));
                let value = self.value.as_i64().unwrap_or(lo);
                Value::from(value.clamp(lo, hi))
            }
            ParamKind::Bool => Value::from(self.value.as_bool().unwrap_or(false)),
            ParamKind::Choice { options } => {
                let current = self.value.as_str().unwrap_or_default();
                match options.iter().find(|o| *o == current).or(options.first()) {
                    Some(option) => Value::from(option.clone()),
                    None => Value::Null,
                }
            }
            ParamKind::Color => {
                let text = self.value.as_str().unwrap_or_default();
                Value::from(match parse_hex_color(text) {
                    Some(rgb) => hex_color(rgb),
                    None => "808080".to_string(),
                })
            }
            ParamKind::Text => {
                let text: String = match &self.value {
                    Value::String(text) => text.chars().take(200).collect(),
                    _ => String::new(),
                };
                Value::from(text)
            }
        };
    }

    /// Short form of the value for the card's one-line summary.
    pub fn summary(&self) -> String {
        match (&self.kind, &self.value) {
            (ParamKind::Float { .. }, Value::Number(n)) => {
                format!("{:.2}", n.as_f64().unwrap_or_default())
            }
            (ParamKind::Bool, Value::Bool(b)) => (if *b { "ON" } else { "OFF" }).to_string(),
            (ParamKind::Color, Value::String(s)) => format!("#{s}"),
            (_, Value::String(s)) => s.clone(),
            (_, value) => value.to_string(),
        }
    }
}

impl AiCard {
    /// Check the card and correct its values. Refuses cards that cannot be
    /// shown: a bad id, no title, or duplicate parameter keys.
    pub fn normalise(&mut self) -> Res<()> {
        if !valid_id(&self.id) {
            return Err(format!(
                "card id \"{}\" must be 1 to 48 letters, digits, - or _",
                self.id
            ));
        }
        self.title = self.title.trim().chars().take(40).collect();
        if self.title.is_empty() {
            return Err("a card needs a title".to_string());
        }
        self.icon = self.icon.chars().take(2).collect();
        if self.params.len() > 16 {
            return Err("a card has at most 16 parameters".to_string());
        }
        for (i, param) in self.params.iter().enumerate() {
            if !valid_id(&param.key) {
                return Err(format!("parameter key \"{}\" is not valid", param.key));
            }
            if self.params[..i].iter().any(|p| p.key == param.key) {
                return Err(format!("parameter key \"{}\" appears twice", param.key));
            }
        }
        for param in &mut self.params {
            param.label = param.label.chars().take(40).collect();
            if param.label.is_empty() {
                param.label = param.key.clone();
            }
            if param.value.is_null()
                && let Some(default) = &param.default
            {
                param.value = default.clone();
            }
            if let Some(default) = param.default.take() {
                let mut probe = param.clone();
                probe.value = default;
                probe.normalise();
                param.default = Some(probe.value);
            } else {
                param.normalise();
                param.default = Some(param.value.clone());
            }
            param.normalise();
        }
        Ok(())
    }

    /// Cards whose values can be pasted into each other: the same keys of
    /// the same kinds.
    pub fn same_shape(&self, other: &AiCard) -> bool {
        self.params.len() == other.params.len()
            && self
                .params
                .iter()
                .zip(&other.params)
                .all(|(a, b)| a.key == b.key && a.kind == b.kind)
    }

    pub fn summary(&self) -> String {
        self.params
            .iter()
            .take(2)
            .map(AiParam::summary)
            .collect::<Vec<_>>()
            .join(" · ")
    }
}

fn valid_id(id: &str) -> bool {
    (1..=48).contains(&id.len())
        && id
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_')
}

pub fn parse_hex_color(text: &str) -> Option<[u8; 3]> {
    let text = text.trim().trim_start_matches('#');
    if text.len() != 6 || !text.chars().all(|c| c.is_ascii_hexdigit()) {
        return None;
    }
    let byte = |i: usize| u8::from_str_radix(&text[i..i + 2], 16).ok();
    Some([byte(0)?, byte(2)?, byte(4)?])
}

pub fn hex_color(rgb: [u8; 3]) -> String {
    format!("{:02X}{:02X}{:02X}", rgb[0], rgb[1], rgb[2])
}

impl Settings {
    /// Correct everything that came from outside (a file, the control
    /// interface): ranges, card shapes, at least one character.
    pub fn normalise(&mut self) -> Res<()> {
        if !["en", "zh-TW"].contains(&self.language.as_str()) {
            self.language = "en".to_string();
        }
        self.camera = {
            let mut camera = self.camera.with_view(&self.camera.view());
            // Saved views that cannot be a camera, or with a bad name, go.
            camera.views.retain(|name, saved| saved.fixed().is_some() && view_name(name).is_ok_and(|n| n == *name));
            while camera.views.len() > MAX_SAVED_VIEWS {
                camera.views.pop_last();
            }
            for saved in camera.views.values_mut() {
                if let Some(fixed) = saved.fixed() {
                    let view = SavedView::from(fixed);
                    (saved.eye, saved.target, saved.fov) = (view.eye, view.target, view.fov);
                }
                saved.rig = saved.rig.as_ref().map(ShotRig::normalised);
            }
            camera
        };
        self.light = LightSettings::from(&self.light.lighting());
        self.display.msaa_samples = self.display.msaa_samples.clamp(1, 16);
        if self.display.debug_view as usize >= crate::debug_view::VIEWS.len() {
            self.display.debug_view = 0;
        }
        if self.characters.is_empty() {
            self.characters.push(Character::default());
        }
        self.characters.truncate(8);
        for character in &mut self.characters {
            if let Some(name) = &character.model
                && crate::server::validate_name(name).is_err()
            {
                return Err(format!("model name \"{name}\" is not valid"));
            }
            // Object keys: n<node> or n<node>/m<material>, a bounded number.
            let key_ok = |key: &str| {
                let Some(rest) = key.strip_prefix('n') else { return false };
                let digits = |t: &str| !t.is_empty() && t.len() <= 6 && t.bytes().all(|b| b.is_ascii_digit());
                match rest.split_once("/m") {
                    None => digits(rest),
                    Some((n, m)) => digits(n) && digits(m),
                }
            };
            character.hidden.retain(|key| key_ok(key));
            character.placement = character.placement.map(Placement::clamped);
            if character.hidden.len() > 4096 {
                return Err("at most 4096 hidden objects per character".to_string());
            }
        }
        if self.ai_cards.len() > 64 {
            return Err("at most 64 AI cards".to_string());
        }
        self.transparent_rows.retain(|&row| row < 8);
        self.transparent_rows.sort_unstable();
        self.transparent_rows.dedup();
        if let Some(file) = &self.scene.file {
            crate::scenery::validate_scene_name(file)?;
        }
        let finite = |v: f32, default: f32| if v.is_finite() { v } else { default };
        self.scene.position = self
            .scene
            .position
            .map(|v| finite(v, 0.0).clamp(-SCENE_MAX_OFFSET, SCENE_MAX_OFFSET));
        self.scene.yaw = finite(self.scene.yaw, 0.0).clamp(-180.0, 180.0);
        self.scene.scale = finite(self.scene.scale, 1.0).clamp(SCENE_SCALE.0, SCENE_SCALE.1);
        self.scene.exposure = finite(self.scene.exposure, 0.0).clamp(SCENE_EXPOSURE.0, SCENE_EXPOSURE.1);
        self.scene.ambient = finite(self.scene.ambient, 0.3).clamp(SCENE_AMBIENT.0, SCENE_AMBIENT.1);
        // Each character row has its own workflow nodes.
        if let Some(flow) = self.flow.as_mut() {
            crate::animate::fit_characters(flow, self.characters.len());
        }
        // Post-processing: known keys only, values brought into range.
        let stored = std::mem::take(&mut self.fx);
        for (key, value) in stored {
            let Some(param) = fx::settings::param(&key) else {
                continue;
            };
            let value = match (param.kind, value) {
                (fx::settings::Kind::Color { .. }, Value::Array(rgb)) if rgb.len() == 3 => {
                    Value::from(
                        rgb.iter()
                            .map(|c| c.as_f64().unwrap_or(0.0).clamp(0.0, 1.0))
                            .collect::<Vec<_>>(),
                    )
                }
                (fx::settings::Kind::Color { .. }, _) => continue,
                (_, v) => match v.as_f64().or_else(|| v.as_bool().map(f64::from)) {
                    Some(n) => Value::from(param.clamp(n)),
                    None => continue,
                },
            };
            self.set_post(&key, value);
        }
        // Shaders are per character. A workspace from before keeps them as
        // flat keys with one global switch: every character without its own
        // shader gets what those keys gave it, then the keys go.
        if self.fx.keys().any(|key| is_shader_key(key)) {
            let legacy = self.post();
            for (row, character) in self.characters.iter_mut().enumerate() {
                if character.shader.is_none() && legacy.character(row).shader().is_some() {
                    character.shader = Some(ShaderChoice::from_fx(legacy.character(row)));
                }
            }
            self.fx.retain(|key, _| !is_shader_key(key));
        }
        self.shader_presets.retain(|p| fx::settings::shader_descriptor(&p.shader).is_some());
        for preset in &mut self.shader_presets {
            preset.name = preset.name.trim().chars().take(40).collect();
            preset.values.retain(|key, value| fx_value_from_json(value).is_some() && is_shader_key(key));
        }
        self.shader_presets.retain(|p| !p.name.is_empty());
        self.shader_presets.truncate(MAX_SHADER_PRESETS);
        // Each character's shader as fx reads it back (unknown shaders,
        // presets and keys drop out).
        // The TOON layer likewise; a workspace from when the toon light was
        // among YugoStylePost's values gets it moved to the character.
        let users = self.user_presets();
        for character in &mut self.characters {
            let mut shader = match &character.shader {
                Some(choice) => choice.to_fx(&users),
                None => fx::shaders::CharacterShader::none(),
            };
            character.toon_onto(&mut shader.toon);
            character.store_toon(&shader.toon);
            if character.shader.is_some() {
                character.shader = shader.shader().is_some().then(|| ShaderChoice::from_fx(&shader));
            }
        }
        for card in &mut self.ai_cards {
            card.normalise()?;
        }
        for (i, card) in self.ai_cards.iter().enumerate() {
            if self.ai_cards[..i].iter().any(|c| c.id == card.id) {
                return Err(format!("card id \"{}\" appears twice", card.id));
            }
        }
        if self.features.len() > crate::feature::MAX_FEATURES {
            return Err(format!("at most {} features", crate::feature::MAX_FEATURES));
        }
        for (i, feature) in self.features.iter().enumerate() {
            feature.validate()?;
            if self.features[..i].iter().any(|f| f.id == feature.id) {
                return Err(format!("feature id \"{}\" appears twice", feature.id));
            }
        }
        Ok(())
    }

    /// The post-processing settings: the quality card defaults
    /// (`render::window_fx`) with the stored parameters on top.
    pub fn post(&self) -> fx::Settings {
        let mut post = crate::render::window_fx();
        for (key, value) in &self.fx {
            match value {
                Value::Array(rgb) if rgb.len() == 3 => {
                    let c = |i: usize| rgb[i].as_f64().unwrap_or(0.0) as f32;
                    post.set_color(key, [c(0), c(1), c(2)]);
                }
                other => {
                    if let Some(number) = other.as_f64().or_else(|| other.as_bool().map(f64::from)) {
                        post.set(key, number);
                    }
                }
            }
        }
        // Each character's own shader (slot = character row).
        if self.characters.iter().any(|c| c.shader.is_some()) {
            let users = self.user_presets();
            for (row, character) in self.characters.iter().enumerate() {
                if let Some(choice) = &character.shader {
                    *post.character_mut(row) = choice.to_fx(&users);
                }
            }
        }
        // And its own TOON layer, with or without a shader.
        for (row, character) in self.characters.iter().enumerate() {
            if !character.toon.is_empty() {
                character.toon_onto(&mut post.character_mut(row).toon);
            }
        }
        post
    }

    /// The workspace's user presets, as fx reads them.
    pub fn user_presets(&self) -> Vec<fx::shaders::UserPreset> {
        self.shader_presets
            .iter()
            .map(|p| fx::shaders::UserPreset {
                shader: p.shader.clone(),
                name: p.name.clone(),
                values: p
                    .values
                    .iter()
                    .filter_map(|(key, value)| Some((key.clone(), fx_value_from_json(value)?)))
                    .collect(),
            })
            .collect()
    }

    /// Character `row`'s shader (none when it has none) and TOON layer.
    pub fn character_shader(&self, row: usize) -> fx::shaders::CharacterShader {
        let Some(character) = self.characters.get(row) else {
            return fx::shaders::CharacterShader::none();
        };
        let mut shader = match &character.shader {
            Some(choice) => choice.to_fx(&self.user_presets()),
            None => fx::shaders::CharacterShader::none(),
        };
        character.toon_onto(&mut shader.toon);
        shader
    }

    /// Store character `row`'s shader and TOON layer.
    pub fn set_character_shader(&mut self, row: usize, shader: &fx::shaders::CharacterShader) {
        if let Some(character) = self.characters.get_mut(row) {
            character.shader = shader.shader().is_some().then(|| ShaderChoice::from_fx(shader));
            character.store_toon(&shader.toon);
        }
    }

    /// Save character `row`'s current values as a user preset `name` (an
    /// existing one of the same shader and name is replaced), and make it
    /// the character's preset.
    pub fn save_shader_preset(&mut self, row: usize, name: &str) -> Res<()> {
        let name: String = name.trim().chars().take(40).collect();
        if name.is_empty() {
            return Err("a preset needs a name".to_string());
        }
        let mut shader = self.character_shader(row);
        let preset = shader.save_preset(&name).ok_or("this character has no shader")?;
        let saved = SavedPreset {
            shader: preset.shader.clone(),
            name: preset.name.clone(),
            values: preset
                .values
                .iter()
                .map(|(key, value)| (key.clone(), fx_value_to_json(*value)))
                .collect(),
        };
        match self.shader_presets.iter_mut().find(|p| p.shader == saved.shader && p.name == saved.name) {
            Some(old) => *old = saved,
            None => {
                if self.shader_presets.len() >= MAX_SHADER_PRESETS {
                    return Err(format!("at most {MAX_SHADER_PRESETS} presets"));
                }
                self.shader_presets.push(saved);
            }
        }
        shader.apply_user_preset(&preset);
        self.set_character_shader(row, &shader);
        Ok(())
    }

    /// What a shot rig taken now would hold: the current values of
    /// [`SHOT_GRADE_KEYS`] and the sun's angles. No shot lights.
    pub fn capture_rig(&self) -> ShotRig {
        let post = self.post();
        let light = self.light.lighting();
        let round = |v: f64| (v * 1e4).round() / 1e4;
        ShotRig {
            grade: SHOT_GRADE_KEYS.iter().filter_map(|key| Some((key.to_string(), round(post.get(key)?)))).collect(),
            sun: Some([light.azimuth_degrees(), light.elevation_degrees()].map(|v| (v * 100.0).round() / 100.0)),
            lights: Vec::new(),
        }
    }

    /// Take the shot rig that is on off again: the `display/quality` values
    /// and the sun it replaced come back. Nothing when none is on.
    pub fn leave_shot(&mut self) {
        let Some(shot) = self.camera.shot.take() else {
            return;
        };
        for (key, value) in shot.base_grade {
            match value {
                Some(value) => self.fx.insert(key, value),
                None => self.fx.remove(&key),
            };
        }
        if let Some(direction) = shot.base_sun {
            self.light.direction = direction;
        }
    }

    /// Put the shot rig of the saved view `name` on, after taking off the
    /// one that was on. A view without a rig just takes the old one off.
    /// What the rig replaces is remembered ([`ActiveShot`]).
    pub fn apply_shot(&mut self, name: &str) {
        self.leave_shot();
        let Some(rig) = self.camera.views.get(name).and_then(|saved| saved.rig.as_ref()).map(ShotRig::normalised) else {
            return;
        };
        let mut shot = ActiveShot { name: name.to_string(), ..ActiveShot::default() };
        for (key, value) in &rig.grade {
            shot.base_grade.insert(key.clone(), self.fx.get(key).cloned());
            self.set_post(key, Value::from(*value));
        }
        if let Some([azimuth, elevation]) = rig.sun {
            shot.base_sun = Some(self.light.direction);
            self.light = LightSettings::from_angles(azimuth, elevation);
        }
        self.camera.shot = Some(shot);
    }

    /// Store one post-processing value: kept only when it differs from the
    /// window_fx defaults, so a workspace file lists what was changed.
    pub fn set_post(&mut self, key: &str, value: Value) {
        let plain = crate::render::window_fx();
        let same = match (&value, fx::settings::param(key).map(|p| p.kind)) {
            (Value::Array(rgb), Some(fx::settings::Kind::Color { .. })) => {
                plain.get_color(key).is_some_and(|c| {
                    rgb.len() == 3 && (0..3).all(|i| (rgb[i].as_f64().unwrap_or(-1.0) - c[i] as f64).abs() < 1e-6)
                })
            }
            (v, Some(_)) => plain.get(key).zip(v.as_f64()).is_some_and(|(a, b)| (a - b).abs() < 1e-9),
            _ => true,
        };
        if same {
            self.fx.remove(key);
        } else {
            self.fx.insert(key.to_string(), value);
        }
    }

    /// Parse and check a settings document.
    pub fn from_json(text: &str) -> Res<Settings> {
        if text.len() > MAX_SETTINGS_BYTES {
            return Err("the settings document is too large".to_string());
        }
        let mut settings: Settings =
            serde_json::from_str(text).map_err(|e| format!("bad settings: {e}"))?;
        settings.normalise()?;
        Ok(settings)
    }

    /// Apply a JSON merge patch (RFC 7386): objects merge key by key, any
    /// other value (arrays included) replaces, `null` removes (back to the
    /// default). The result is checked; on error nothing changes.
    pub fn patched(&self, patch: &Value) -> Res<Settings> {
        if !patch.is_object() {
            return Err("the patch must be a JSON object".to_string());
        }
        let mut document = serde_json::to_value(self).map_err(|e| e.to_string())?;
        merge_patch(&mut document, patch);
        let mut settings: Settings =
            serde_json::from_value(document).map_err(|e| format!("bad settings: {e}"))?;
        // The workspace folder is not part of the JSON; a patch keeps it
        // (it used to drop it, which broke paths relative to the workspace).
        settings.workspace = self.workspace.clone();
        settings.normalise()?;
        Ok(settings)
    }

    /// Add a card, or replace the one with the same id.
    /// Add a feature pack, or replace the one with the same id; its knobs
    /// become (or replace) the AI card with that id, keeping values the
    /// customer already set when the knob is still there.
    pub fn upsert_feature(&mut self, feature: crate::feature::Feature) -> Res<()> {
        feature.validate()?;
        // `shape: model` files: present in the props folder and loadable.
        crate::prop_model::check_files(&feature)?;
        let mut card = feature.card();
        if let Some(old) = self.ai_cards.iter().find(|c| c.id == card.id) {
            card.enabled = old.enabled;
        }
        self.upsert_card(card)?;
        match self.features.iter_mut().find(|f| f.id == feature.id) {
            Some(existing) => *existing = feature,
            None => {
                if self.features.len() >= crate::feature::MAX_FEATURES {
                    return Err(format!("at most {} features", crate::feature::MAX_FEATURES));
                }
                self.features.push(feature);
            }
        }
        Ok(())
    }

    /// Take a feature pack out, with its card.
    pub fn remove_feature(&mut self, id: &str) -> Res<()> {
        let before = self.features.len();
        self.features.retain(|f| f.id != id);
        if self.features.len() == before {
            return Err(format!("no feature with id {id}"));
        }
        self.ai_cards.retain(|c| c.id != id);
        Ok(())
    }

    /// Features that are on (their card's switch), with their knob values.
    pub fn active_features(&self) -> Vec<(&crate::feature::Feature, crate::feature::Params)> {
        self.features
            .iter()
            .filter_map(|f| {
                let card = self.ai_cards.iter().find(|c| c.id == f.id);
                if card.is_some_and(|c| !c.enabled) {
                    return None;
                }
                Some((f, f.values(card)))
            })
            .collect()
    }

    pub fn upsert_card(&mut self, mut card: AiCard) -> Res<()> {
        card.normalise()?;
        match self.ai_cards.iter_mut().find(|c| c.id == card.id) {
            Some(existing) => *existing = card,
            None => {
                if self.ai_cards.len() >= 64 {
                    return Err("at most 64 AI cards".to_string());
                }
                self.ai_cards.push(card);
            }
        }
        Ok(())
    }

    /// Words for what changed between two snapshots, for the undo list.
    pub fn describe_change(&self, after: &Settings) -> String {
        let mut parts = Vec::new();
        if self.language != after.language {
            parts.push("語言".to_string());
        }
        if self.display.msaa != after.display.msaa
            || self.display.msaa_samples != after.display.msaa_samples
        {
            parts.push("抗鋸齒".to_string());
        }
        if self.display.background != after.display.background {
            parts.push("背景色".to_string());
        }
        if self.display.backdrop != after.display.backdrop {
            parts.push("背景".to_string());
        }
        if self.display.vsync != after.display.vsync {
            parts.push("垂直同步".to_string());
        }
        if self.display.debug_view != after.display.debug_view {
            parts.push("除錯畫面".to_string());
        }
        if self.characters != after.characters {
            parts.push("角色".to_string());
        }
        if self.scene != after.scene {
            parts.push("場景".to_string());
        }
        if self.transparent_rows != after.transparent_rows {
            parts.push("透明模式".to_string());
        }
        if self.camera != after.camera {
            parts.push("攝影機".to_string());
        }
        if self.light != after.light {
            parts.push("光".to_string());
        }
        if self.ik != after.ik {
            parts.push("腳貼地".to_string());
        }
        if self.features != after.features {
            let titles: Vec<String> = after
                .features
                .iter()
                .filter(|f| !self.features.contains(f))
                .map(|f| format!("功能 {}", f.title))
                .chain(
                    self.features
                        .iter()
                        .filter(|f| !after.features.iter().any(|a| a.id == f.id))
                        .map(|f| format!("移除功能 {}", f.title)),
                )
                .collect();
            parts.push(if titles.is_empty() { "功能".to_string() } else { titles.join("、") });
        }
        if self.ai_cards != after.ai_cards {
            let titles: Vec<String> = after
                .ai_cards
                .iter()
                .filter(|card| !self.ai_cards.contains(card))
                .map(|card| card.title.clone())
                .chain(
                    self.ai_cards
                        .iter()
                        .filter(|card| !after.ai_cards.iter().any(|c| c.id == card.id))
                        .map(|card| format!("移除 {}", card.title)),
                )
                .collect();
            parts.push(if titles.is_empty() {
                "AI 卡片".to_string()
            } else {
                titles.join("、")
            });
        }
        if self.fx != after.fx {
            parts.push("後製".to_string());
        }
        if self.flow != after.flow {
            parts.push("工作流".to_string());
        }
        if self.workspace != after.workspace {
            parts.push("工作資料夾".to_string());
        }
        if parts.is_empty() {
            "設定".to_string()
        } else {
            parts.join("、")
        }
    }
}

impl Settings {
    /// Names in `patch` that are not settings, as dotted paths
    /// (`light.color`): serde drops them, so the patch "works" but changes
    /// nothing, and an AI goes looking for why. Reported back with the
    /// answer instead. `null` (back to the default) and empty or zero values
    /// are not reported: some settings leave those out of the JSON.
    pub fn unknown_keys(&self, patch: &Value) -> Vec<String> {
        let doc = serde_json::to_value(self).unwrap_or(Value::Null);
        let mut out = Vec::new();
        unknown_walk(&doc, patch, "", &mut out);
        out
    }
}

fn unknown_walk(doc: &Value, patch: &Value, at: &str, out: &mut Vec<String>) {
    let Value::Object(fields) = patch else { return };
    for (key, value) in fields {
        let empty = match value {
            Value::Null => true,
            Value::Array(a) => a.is_empty(),
            Value::Object(o) => o.is_empty(),
            Value::Number(n) => n.as_f64() == Some(0.0),
            _ => false,
        };
        if empty {
            continue;
        }
        let path = if at.is_empty() { key.clone() } else { format!("{at}.{key}") };
        match doc.get(key) {
            None => out.push(path),
            Some(d) if value.is_object() && d.is_object() => unknown_walk(d, value, &path, out),
            _ => {}
        }
    }
}

fn merge_patch(target: &mut Value, patch: &Value) {
    match patch {
        Value::Object(fields) => {
            if !target.is_object() {
                *target = Value::Object(Default::default());
            }
            if let Value::Object(map) = target {
                for (key, value) in fields {
                    if value.is_null() {
                        map.remove(key);
                    } else {
                        merge_patch(map.entry(key.clone()).or_insert(Value::Null), value);
                    }
                }
            }
        }
        other => *target = other.clone(),
    }
}

/// One undoable change.
#[derive(Debug, Clone)]
pub struct Entry {
    pub label: String,
    /// Who made it: `panel`, `mouse`, `keyboard`, `ai`, `workspace`.
    pub source: &'static str,
    /// The AI that made it, when it said who it is (`X-Agent`).
    pub author: Option<crate::agents::Author>,
    /// The node parameters the step changed.
    pub changes: Vec<crate::nodes::ParamChange>,
    pub before: Settings,
    pub after: Settings,
}

/// Undo and redo over snapshots.
#[derive(Debug, Default)]
pub struct History {
    entries: Vec<Entry>,
    /// Entries before this index are applied; those after it can be redone.
    applied: usize,
}

impl History {
    /// Record a change. Nothing is recorded when nothing changed. Anything
    /// that could be redone is forgotten.
    pub fn record(&mut self, source: &'static str, before: &Settings, after: &Settings) -> bool {
        self.record_by(source, None, before, after)
    }

    /// [`History::record`], made by an AI that said who it is.
    pub fn record_by(
        &mut self,
        source: &'static str,
        author: Option<crate::agents::Author>,
        before: &Settings,
        after: &Settings,
    ) -> bool {
        if before == after {
            return false;
        }
        self.entries.truncate(self.applied);
        self.entries.push(Entry {
            label: before.describe_change(after),
            source,
            author,
            changes: crate::nodes::diff(before, after),
            before: before.clone(),
            after: after.clone(),
        });
        if self.entries.len() > HISTORY_LIMIT {
            self.entries.remove(0);
        }
        self.applied = self.entries.len();
        true
    }

    /// Make the last step also lead to `after` (what a follow-up of the
    /// same change did: a pack and the pose fitted to it are one step).
    /// Only a step an AI made, and only the same AI's (`author`: its id);
    /// false when the last step is someone else's.
    pub fn amend(&mut self, author: Option<&str>, after: &Settings) -> bool {
        let Some(entry) = self.applied.checked_sub(1).and_then(|i| self.entries.get_mut(i)) else { return false };
        if entry.source != "ai" || entry.author.as_ref().map(|a| a.id.as_str()) != author {
            return false;
        }
        entry.label = entry.before.describe_change(after);
        entry.changes = crate::nodes::diff(&entry.before, after);
        entry.after = after.clone();
        self.entries.truncate(self.applied);
        true
    }

    /// The state to go back to, if there is one.
    pub fn undo(&mut self) -> Option<&Entry> {
        if self.applied == 0 {
            return None;
        }
        self.applied -= 1;
        self.entries.get(self.applied)
    }

    /// The state to go forward to, if there is one.
    pub fn redo(&mut self) -> Option<&Entry> {
        let entry = self.entries.get(self.applied)?;
        self.applied += 1;
        Some(entry)
    }

    pub fn can_undo(&self) -> usize {
        self.applied
    }

    pub fn can_redo(&self) -> usize {
        self.entries.len() - self.applied
    }

    /// The steps, oldest first, with whether each is applied.
    pub fn list(&self) -> Vec<(&Entry, bool)> {
        self.entries
            .iter()
            .enumerate()
            .map(|(i, e)| (e, i < self.applied))
            .collect()
    }
}

/// What can be copied from one card and pasted into another of the same kind.
#[derive(Debug, Clone, PartialEq)]
pub enum CardClip {
    Language(String),
    Quality(Display),
    Camera(CameraSettings),
    Light(LightSettings),
    Character(Character),
    /// The values of an AI card (pasted into a card of the same shape).
    AiValues(AiCard),
    /// A whole AI card that was cut; pasting adds it back.
    AiCard(AiCard),
    /// A character row's expression shortcuts (the expression card).
    Shortcuts(Vec<crate::animate::Shortcut>),
}

impl CardClip {
    pub fn describe(&self) -> &'static str {
        match self {
            CardClip::Language(_) => "語言",
            CardClip::Quality(_) => "畫質",
            CardClip::Camera(_) => "攝影機",
            CardClip::Light(_) => "光",
            CardClip::Character(_) => "角色",
            CardClip::AiValues(_) => "AI 卡片的值",
            CardClip::AiCard(_) => "AI 卡片",
            CardClip::Shortcuts(_) => "表情快捷鍵",
        }
    }
}

/// A free id for a pasted card: the same id, or the id with `-2`, `-3`...
pub fn free_card_id(settings: &Settings, id: &str) -> String {
    if !settings.ai_cards.iter().any(|c| c.id == id) {
        return id.to_string();
    }
    (2..)
        .map(|n| format!("{}-{n}", &id[..id.len().min(44)]))
        .find(|candidate| !settings.ai_cards.iter().any(|c| c.id == *candidate))
        .unwrap_or_else(|| id.to_string())
}

// ---------------------------------------------------------------------------
// Workspaces

/// The workspaces folder: `workspaces` next to the models folder.
pub fn workspaces_dir(models_dir: &Path) -> PathBuf {
    let dir = models_dir
        .parent()
        .map(|parent| parent.join("workspaces"))
        .unwrap_or_else(|| PathBuf::from("workspaces"));
    PathBuf::from(plain_path(&dir.display().to_string()))
}

/// For a signed macOS app, keep writable files beside the user's workspaces.
pub fn window_workspaces(models_dir: &Path) -> Res<PathBuf> {
    let bundled = workspaces_dir(models_dir);
    let Some(resources) = models_dir.parent().filter(|dir| {
        cfg!(target_os = "macos")
            && dir.ends_with("Contents/Resources")
            && dir.parent().and_then(Path::parent)
                .is_some_and(|app| app.extension().is_some_and(|ext| ext == "app"))
    }) else {
        return Ok(bundled);
    };
    let data_dir = match std::env::var_os("YUGODO_DATA_DIR").filter(|path| !path.is_empty()) {
        Some(path) => PathBuf::from(path),
        None => std::env::var_os("HOME").map(PathBuf::from)
            .ok_or("HOME is required to locate Yugodo's app data")?
            .join("Library/Application Support/Yugodo Live"),
    };
    let workspaces = data_dir.join("workspaces");
    let default = workspaces.join("default");
    std::fs::create_dir_all(&default)
        .map_err(|error| format!("cannot create {}: {error}", default.display()))?;
    let template = resources.join("workspaces/default/workspace.json");
    let config = default.join("workspace.json");
    if template.is_file() && !config.exists() {
        // Publish a complete file without replacing a workspace another window created.
        let temporary = default.join(format!(".workspace-{}.tmp", std::process::id()));
        let install = std::fs::copy(&template, &temporary)
            .and_then(|_| std::fs::hard_link(&temporary, &config));
        let _ = std::fs::remove_file(temporary);
        match install {
            Ok(()) => {}
            Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => {}
            Err(error) => return Err(format!("cannot create {}: {error}", config.display())),
        }
    }
    Ok(workspaces)
}

/// A path as people write it: without the `\\?\` prefix that canonical
/// Windows paths carry.
pub fn plain_path(path: &str) -> String {
    path.strip_prefix(r"\\?\").unwrap_or(path).to_string()
}

/// A workspace name is one folder name: no separators, no leading dot,
/// nothing Windows refuses in a file name.
pub fn validate_workspace_name(name: &str) -> Res<()> {
    let bad = name.is_empty()
        || name.chars().count() > 48
        || name.starts_with('.')
        || name.ends_with(' ')
        || name.ends_with('.')
        || name
            .chars()
            .any(|c| c.is_control() || "/\\:*?\"<>|".contains(c));
    if bad {
        Err(format!("\"{name}\" cannot be a workspace name"))
    } else {
        Ok(())
    }
}

/// Workspace folders that hold a settings file, in name order.
pub fn list_workspaces(dir: &Path) -> Vec<String> {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return Vec::new();
    };
    let mut names: Vec<String> = entries
        .flatten()
        .filter(|entry| entry.path().join(WORKSPACE_FILE).is_file())
        .filter_map(|entry| entry.file_name().into_string().ok())
        .filter(|name| validate_workspace_name(name).is_ok())
        .collect();
    names.sort();
    names
}

pub fn load_workspace(dir: &Path, name: &str) -> Res<Settings> {
    validate_workspace_name(name)?;
    load_workspace_folder(&dir.join(name))
}

pub fn save_workspace(dir: &Path, name: &str, settings: &Settings) -> Res<()> {
    validate_workspace_name(name)?;
    save_workspace_folder(&dir.join(name), settings)
}

/// Whether a folder holds a workspace.
pub fn is_workspace(folder: &Path) -> bool {
    folder.join(WORKSPACE_FILE).is_file()
}

/// The settings saved in any folder (one the user picked).
pub fn load_workspace_folder(folder: &Path) -> Res<Settings> {
    let path = folder.join(WORKSPACE_FILE);
    let text = std::fs::read_to_string(&path)
        .map_err(|e| format!("cannot read {}: {e}", path.display()))?;
    let mut settings = Settings::from_json(&text)?;
    settings.workspace = Some(plain_path(&folder.display().to_string()));
    Ok(settings)
}

/// The name a workspace folder is shown with: its last path part.
pub fn workspace_name(folder: &str) -> String {
    Path::new(folder)
        .file_name()
        .map(|name| name.to_string_lossy().into_owned())
        .unwrap_or_else(|| folder.to_string())
}

/// Publish a separate recovery workspace. An open desktop window can be
/// editing the same named workspace, so panel cleanup must not overwrite it.
pub(crate) fn save_panel_recovery(root: &Path, old_base: &Path, mut settings: Settings) -> Res<PathBuf> {
    use std::io::Write;
    let stamp = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH)
        .map_err(|e| e.to_string())?.as_nanos();
    let folder = root.join(format!("Panel-Recovery-{stamp}-{}", std::process::id()));
    std::fs::create_dir_all(root).and_then(|()| std::fs::create_dir(&folder))
        .map_err(|e| format!("cannot create panel recovery {}: {e}", folder.display()))?;
    if let Some(flow) = settings.flow.as_mut() {
        crate::animate::rebase_flow(flow, old_base, &folder);
    }
    settings.workspace = Some(plain_path(&folder.display().to_string()));
    // The workspace list discovers workspace.json. Publish it only after the
    // entire snapshot reached disk, leaving the live scene intact on error.
    let staging = folder.join("workspace.pending");
    let character_dir = crate::catalog::workspace_characters(&folder);
    let text = serde_json::to_vec_pretty(&settings).map_err(|e| e.to_string())?;
    let write = || -> std::io::Result<()> {
        // Imported models resolve under the workspace's own characters folder.
        // Preserve the catalogue and require each live workspace model to resolve.
        let mut names: BTreeSet<String> = crate::catalog::scan_workspace(old_base).into_iter().collect();
        names.extend(settings.characters.iter().filter_map(|row| row.model.as_ref())
            .filter(|name| name.starts_with(crate::catalog::WORKSPACE_PREFIX)).cloned());
        for name in names {
            let source = crate::catalog::resolve(old_base, Some(old_base), &name)
                .map_err(std::io::Error::other)?;
            let target = character_dir.join(&name[crate::catalog::WORKSPACE_PREFIX.len()..]);
            std::fs::create_dir_all(target.parent().unwrap_or(&character_dir))?;
            if std::fs::hard_link(&source, &target).is_err() {
                std::fs::copy(source, target)?;
            }
        }
        let mut file = std::fs::File::create_new(&staging)?;
        file.write_all(&text)?;
        file.sync_all()?;
        drop(file);
        std::fs::rename(&staging, folder.join(WORKSPACE_FILE))
    };
    if let Err(error) = write() {
        let _ = std::fs::remove_file(&staging);
        let _ = std::fs::remove_dir_all(&character_dir);
        let _ = std::fs::remove_dir(&folder);
        return Err(format!("cannot save panel recovery {}: {error}", folder.display()));
    }
    Ok(folder)
}

/// Save settings into a folder, creating it if needed.
pub fn save_workspace_folder(folder: &Path, settings: &Settings) -> Res<()> {
    std::fs::create_dir_all(folder)
        .map_err(|e| format!("cannot create {}: {e}", folder.display()))?;
    let text = serde_json::to_string_pretty(settings).map_err(|e| e.to_string())?;
    let path = folder.join(WORKSPACE_FILE);
    std::fs::write(&path, text + "\n").map_err(|e| format!("cannot write {}: {e}", path.display()))
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn default_settings_round_trip_exactly() {
        let settings = Settings::default();
        let text = serde_json::to_string(&settings).unwrap();
        let back = Settings::from_json(&text).unwrap();
        assert_eq!(back, settings);
        // The window starts on the studio stage: its light and view,
        // exactly.
        assert_eq!(back.light.lighting(), Lighting::studio());
        let view = back.camera.view();
        assert_eq!(view.distance, crate::camera::STUDIO_DISTANCE);
        assert_eq!(view.pitch_degrees, crate::camera::STUDIO_PITCH_DEGREES);
        assert!(back.display.studio());
        assert_eq!(back.display.background, STUDIO_BACKGROUND);
    }

    #[test]
    fn foot_grounding_is_on_unless_switched_off() {
        // Default, and a workspace saved before the setting existed.
        assert!(Settings::default().ik.foot_grounding);
        assert!(Settings::from_json(r#"{"display": {"msaa": false}}"#).unwrap().ik.foot_grounding);
        // Off stays off through a save, and a patch switches it.
        let off = Settings::default().patched(&json!({"ik": {"foot_grounding": false}})).unwrap();
        assert!(!off.ik.foot_grounding);
        let text = serde_json::to_string(&off).unwrap();
        assert!(!Settings::from_json(&text).unwrap().ik.foot_grounding);
        assert!(off.patched(&json!({"ik": null})).unwrap().ik.foot_grounding);
        assert_eq!(Settings::default().describe_change(&off), "腳貼地");
    }

    #[test]
    fn old_workspaces_get_the_studio_backdrop_and_flat_stays_flat() {
        // Saved before the backdrop existed: the studio stage.
        let old = Settings::from_json(r#"{"display":{"background":[38,42,51]}}"#).unwrap();
        assert!(old.display.studio());
        assert_eq!(old.display.background, [38, 42, 51]);
        // The plain colour is kept when chosen.
        let mut flat = Settings::default();
        flat.display.backdrop = BACKDROP_FLAT.to_string();
        let back = Settings::from_json(&serde_json::to_string(&flat).unwrap()).unwrap();
        assert!(!back.display.studio());
    }

    /// A fixed camera and the saved views come back from a file exactly as
    /// they went in, and a file from before they existed still loads.
    #[test]
    fn fixed_and_saved_views_round_trip_and_old_files_load() {
        let fixed = camera::Fixed::new(Vec3::new(-1.3704135, 2.0512907, 9.812345), Vec3::new(0.1234567, 1.0000001, 1.6), 30.0).unwrap();
        let other = camera::Fixed::new(Vec3::new(3.3, 1.4, 4.1), Vec3::new(-2.4, 0.9, 0.2), 24.5).unwrap();
        let mut settings = Settings::default();
        settings.camera = settings.camera.with_view(&View { preset: Preset::Fixed(fixed), ..View::default() });
        assert_eq!(settings.camera.save_view("  沙發角 ", other).unwrap(), "沙發角");
        settings.camera.save_view("measure", fixed).unwrap();
        settings.normalise().unwrap();
        assert_eq!(settings.camera.preset, "fixed");
        assert_eq!(settings.camera.view().preset, Preset::Fixed(fixed));

        // Through a file and through the control interface's JSON values.
        let text = serde_json::to_string(&settings).unwrap();
        let back = Settings::from_json(&text).unwrap();
        assert_eq!(back.camera, settings.camera);
        assert_eq!(back.camera.view().preset.fixed(), Some(fixed));
        assert_eq!(back.camera.views["沙發角"].fixed(), Some(other));
        let patched = Settings::default()
            .patched(&json!({"camera": serde_json::to_value(&settings.camera).unwrap()}))
            .unwrap();
        assert_eq!(patched.camera.view().preset.fixed(), Some(fixed));
        assert_eq!(patched.camera.views, settings.camera.views);

        // Recalling a saved view makes it the camera; the list stays.
        let mut camera = back.camera.clone();
        assert!(camera.recall("沙發角"));
        assert!(!camera.recall("nowhere"));
        assert_eq!(camera.view().preset.fixed(), Some(other));
        assert_eq!(camera.with_view(&View::default()).views.len(), 2);
        // Back to following: the fixed place is not kept, the list is.
        let following = camera.with_view(&View::default());
        assert_eq!((following.preset.as_str(), following.fixed), ("body", None));
        // A merge patch adds one view and removes another.
        let patched = back
            .patched(&json!({"camera": {"views": {"measure": null, "desk": {"eye": [1.0, 1.5, 5.0], "target": [0.6, 1.0, 0.0]}}}}))
            .unwrap();
        assert_eq!(patched.camera.views.keys().map(String::as_str).collect::<Vec<_>>(), ["desk", "沙發角"]);
        assert_eq!(patched.camera.views["desk"].fov, camera::FIXED_FOV_DEGREES);
        assert!(patched.camera.views["desk"].rig.is_none());

        // A settings file written before fixed views existed.
        let old = Settings::from_json(r#"{"camera": {"preset": "face", "yaw": 20.0, "pitch": 5.0, "distance": 1.5, "pan": [0.1, 0.0, 0.0], "mouse": false}}"#).unwrap();
        assert_eq!(old.camera.view().preset, Preset::Face);
        assert!(old.camera.fixed.is_none() && old.camera.views.is_empty() && !old.camera.mouse);
        // And the default settings do not mention them at all.
        let plain = serde_json::to_string(&Settings::default()).unwrap();
        assert!(!plain.contains("\"views\"") && !plain.contains("\"fixed\""), "{plain}");

        // Nonsense from outside: "fixed" without a place follows the body,
        // bad saved views are dropped, names are checked.
        let odd = Settings::from_json(
            r#"{"camera": {"preset": "fixed", "views": {"same": {"eye": [0, 1, 2], "target": [0, 1, 2]}, " padded": {"eye": [0, 1, 2], "target": [0, 1, 0]}, "ok": {"eye": [0, 1, 2], "target": [0, 1, 0], "fov": 900}}}}"#,
        )
        .unwrap();
        assert_eq!(odd.camera.preset, "body");
        assert_eq!(odd.camera.views.keys().map(String::as_str).collect::<Vec<_>>(), ["ok"]);
        let mut full = CameraSettings::default();
        for i in 0..MAX_SAVED_VIEWS {
            full.save_view(&format!("v{i}"), fixed).unwrap();
        }
        assert!(full.save_view("one more", fixed).is_err());
        assert!(full.save_view("v3", other).is_ok());
        assert!(full.save_view("   ", fixed).is_err());
        assert!(full.save_view(&"x".repeat(MAX_VIEW_NAME + 1), fixed).is_err());
    }

    /// A saved view's shot rig goes on with the view and comes off when the
    /// view is left: everything it replaced is back exactly.
    #[test]
    fn a_shot_rig_goes_on_and_comes_off_without_a_trace() {
        let here = camera::Fixed::new(Vec3::new(0.3, 1.5, 5.2), Vec3::new(-2.4, 0.9, 0.0), 30.0).unwrap();
        let mut settings = Settings::default();
        settings.set_post("contrast", json!(1.1));
        settings.light = LightSettings::from_angles(197.0, 38.0);
        settings.camera.save_view("sofa", here).unwrap();
        settings.camera.save_view("plain", here).unwrap();
        // What a rig taken now holds: the five values and the sun.
        let now = settings.capture_rig();
        assert_eq!(now.grade.keys().map(String::as_str).collect::<Vec<_>>(), {
            let mut keys = SHOT_GRADE_KEYS.to_vec();
            keys.sort();
            keys
        });
        assert_eq!(now.grade["contrast"], 1.1);
        assert_eq!(now.sun, Some([-163.0, 38.0]));
        assert!(now.lights.is_empty());

        let rig = ShotRig {
            grade: [("exposure_compensation", 0.4), ("contrast", 1.25), ("saturation", 99.0), ("bloom", 1.0)]
                .into_iter()
                .map(|(k, v)| (k.to_string(), v))
                .collect(),
            sun: Some([150.0, 20.0]),
            lights: vec![
                ShotLight { role: "key".into(), azimuth: 400.0, elevation: 120.0, ..ShotLight::default() },
                ShotLight { role: "rim".into(), azimuth: 160.0, kelvin: 4000.0, ..ShotLight::default() },
                ShotLight { role: "fill".into(), intensity: -1.0, ..ShotLight::default() },
                ShotLight { role: "extra".into(), ..ShotLight::default() },
            ],
        };
        settings.camera.views.get_mut("sofa").unwrap().rig = Some(rig);
        settings.normalise().unwrap();
        let stored = settings.camera.views["sofa"].rig.clone().unwrap();
        // Unknown keys go, values come into range, three lights at most.
        assert!(!stored.grade.contains_key("bloom"));
        assert_eq!(stored.grade["saturation"], 2.0);
        assert_eq!(stored.lights.len(), MAX_SHOT_LIGHTS);
        assert_eq!((stored.lights[0].azimuth, stored.lights[0].elevation), (40.0, 89.0));
        assert_eq!(stored.lights[2].intensity, 0.0);

        let before = settings.clone();
        settings.apply_shot("sofa");
        let post = settings.post();
        assert_eq!((post.exposure_compensation, post.contrast, post.saturation), (0.4, 1.25, 2.0));
        let sun = settings.light.lighting();
        assert!((sun.azimuth_degrees() - 150.0).abs() < 1e-3 && (sun.elevation_degrees() - 20.0).abs() < 1e-3);
        let shot = settings.camera.shot.clone().unwrap();
        assert_eq!(shot.name, "sofa");
        assert_eq!(shot.base_grade["contrast"], Some(json!(1.1)));
        assert_eq!(shot.base_grade["exposure_compensation"], None);
        // It survives a file and a change of view within the fixed camera.
        let text = serde_json::to_string(&settings).unwrap();
        let mut back = Settings::from_json(&text).unwrap();
        assert_eq!(back.camera.shot, settings.camera.shot);
        assert_eq!(back.camera.views, settings.camera.views);
        assert_eq!(back.camera.with_view(&View::default()).shot, settings.camera.shot);
        // Leaving: exactly as before.
        back.leave_shot();
        assert_eq!(back.fx, before.fx);
        assert_eq!(back.light, before.light);
        assert_eq!(back.camera, before.camera);
        back.leave_shot();
        assert_eq!(back.fx, before.fx);

        // Going to a view without a rig takes the old rig off; going from
        // one rig to another does not pile up.
        settings.apply_shot("plain");
        assert!(settings.camera.shot.is_none());
        assert_eq!((settings.fx.clone(), settings.light.clone()), (before.fx.clone(), before.light.clone()));
        settings.apply_shot("sofa");
        settings.apply_shot("sofa");
        settings.leave_shot();
        assert_eq!((settings.fx.clone(), settings.light.clone()), (before.fx.clone(), before.light.clone()));
        // Saving the camera again keeps the rig.
        settings.camera.save_view("sofa", here.moved(Vec3::X)).unwrap();
        assert!(settings.camera.views["sofa"].rig.is_some());

        // A views entry written before rigs existed still loads.
        let old = Settings::from_json(r#"{"camera": {"views": {"a": {"eye": [0, 1, 5], "target": [0, 1, 0], "fov": 30}}}}"#).unwrap();
        assert!(old.camera.views["a"].rig.is_none() && old.camera.shot.is_none());
        let text = serde_json::to_string(&old).unwrap();
        assert!(!text.contains("\"rig\"") && !text.contains("\"shot\""), "{text}");
    }

    #[test]
    fn a_merge_patch_changes_only_what_it_names_and_is_checked() {
        let settings = Settings::default();
        let patched = settings
            .patched(&json!({"camera": {"yaw": 400.0, "pitch": 120.0}, "display": {"msaa": false}}))
            .unwrap();
        assert_eq!(patched.camera.yaw, 40.0);
        assert_eq!(patched.camera.pitch, camera::MAX_PITCH);
        assert!(!patched.display.msaa);
        assert_eq!(patched.light, settings.light);
        assert_eq!(patched.display.background, settings.display.background);

        assert!(settings.patched(&json!([1, 2])).is_err());
        let p = json!({"camera": {"yaw": 10.0, "colour": 1}, "light": {"color": [1, 0.8, 0.6]}, "display": {"msaa": false}, "grade": null});
        let after = settings.patched(&p).unwrap();
        assert_eq!(after.unknown_keys(&p), vec!["camera.colour".to_string(), "light.color".to_string()]);
        assert!(settings.patched(&json!({"camera": {"yaw": "left"}})).is_err());
        assert!(
            settings
                .patched(&json!({"characters": [{"model": "../x.vrm"}]}))
                .is_err()
        );
        // null removes a field, which brings back its default.
        let back = patched.patched(&json!({"display": null})).unwrap();
        assert_eq!(back.display, Display::default());
    }

    #[test]
    fn history_undoes_and_redoes_in_order() {
        let mut history = History::default();
        let a = Settings::default();
        let mut b = a.clone();
        b.camera.yaw = 10.0;
        let mut c = b.clone();
        c.display.msaa = false;

        assert!(!history.record("panel", &a, &a));
        assert!(history.record("mouse", &a, &b));
        assert!(history.record("panel", &b, &c));
        assert_eq!(history.list()[0].0.label, "攝影機");
        assert_eq!(history.list()[1].0.label, "抗鋸齒");
        let change = &history.list()[0].0.changes[0];
        assert_eq!((change.node.as_str(), change.param.as_str()), ("camera", "yaw"));

        assert_eq!(history.undo().unwrap().before, b);
        assert_eq!(history.undo().unwrap().before, a);
        assert!(history.undo().is_none());
        assert_eq!(history.redo().unwrap().after, b);
        assert_eq!((history.can_undo(), history.can_redo()), (1, 1));

        // A new change drops what could be redone.
        let mut d = b.clone();
        d.light = LightSettings::from_angles(90.0, 0.0);
        history.record("ai", &b, &d);
        assert_eq!(history.can_redo(), 0);
        assert_eq!(history.list().len(), 2);
    }

    #[test]
    fn ai_cards_are_checked_and_values_corrected() {
        let mut settings = Settings::default();
        let card: AiCard = serde_json::from_value(json!({
            "id": "rim-light",
            "title": "輪廓光",
            "icon": "輪",
            "params": [
                {"key": "strength", "label": "強度", "type": "float", "min": 0, "max": 2, "value": 5},
                {"key": "mode", "type": "choice", "options": ["soft", "hard"], "value": "nope"},
                {"key": "tint", "type": "color", "value": "#ff8800"},
                {"key": "on", "type": "bool"}
            ]
        }))
        .unwrap();
        settings.upsert_card(card).unwrap();
        let card = &settings.ai_cards[0];
        assert_eq!(card.params[0].value, json!(2.0));
        assert_eq!(card.params[1].value, json!("soft"));
        assert_eq!(card.params[2].value, json!("FF8800"));
        assert_eq!(card.params[3].value, json!(false));
        assert_eq!(card.params[1].label, "mode");
        assert_eq!(card.summary(), "2.00 · soft");

        let bad: AiCard = serde_json::from_value(json!({"id": "a b", "title": "x"})).unwrap();
        assert!(settings.clone().upsert_card(bad).is_err());
        let twice: AiCard = serde_json::from_value(json!({"id": "t", "title": "x", "params": [
            {"key": "k", "type": "bool"}, {"key": "k", "type": "text"}]}))
        .unwrap();
        assert!(settings.clone().upsert_card(twice).is_err());

        // Replacing by id keeps one card; a pasted copy gets a new id.
        let mut again = settings.ai_cards[0].clone();
        again.title = "輪廓光 2".to_string();
        settings.upsert_card(again).unwrap();
        assert_eq!(settings.ai_cards.len(), 1);
        assert_eq!(free_card_id(&settings, "rim-light"), "rim-light-2");
        assert_eq!(free_card_id(&settings, "other"), "other");
    }

    #[test]
    fn folder_paths_are_shown_without_the_windows_prefix() {
        assert_eq!(plain_path(r"\\?\D:\work\show"), r"D:\work\show");
        assert_eq!(plain_path("/Users/a/show"), "/Users/a/show");
        assert_eq!(workspace_name(r"D:\work\show"), if cfg!(windows) { "show" } else { r"D:\work\show" });
    }

    #[test]
    fn workspace_names_are_single_folder_names() {
        for good in ["default", "臉部特寫", "show_2026-11"] {
            assert!(validate_workspace_name(good).is_ok(), "{good}");
        }
        for bad in ["", ".hidden", "a/b", "a\\b", "..", "c:", "x?", "end."] {
            assert!(validate_workspace_name(bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn panel_recovery_preserves_shared_workspace_and_rebases_flow() {
        let dir = std::env::temp_dir().join(format!("yugodo-panel-save-{}", std::process::id()));
        let shared = dir.join("shared");
        let original = Settings::default();
        save_workspace_folder(&shared, &original).unwrap();
        let original_bytes = std::fs::read(shared.join(WORKSPACE_FILE)).unwrap();
        let mut changed = original;
        let characters = crate::catalog::workspace_characters(&shared);
        std::fs::create_dir_all(&characters).unwrap();
        std::fs::write(characters.join("sample.vrm"), b"local model bytes").unwrap();
        changed.characters[0].model = Some("@workspace/sample.vrm".into());
        changed.camera.yaw = 42.0;
        changed.flow = Some(json!({"nodes":[{"type":"source.vrma","params":{"path":"test.vrma"}}]}));
        let recovery = save_panel_recovery(&dir, &shared, changed.clone()).unwrap();
        let loaded = load_workspace_folder(&recovery).unwrap();
        assert_eq!(loaded.camera.yaw, 42.0);
        let model = crate::catalog::resolve(&dir, Some(&recovery), loaded.characters[0].model.as_deref().unwrap()).unwrap();
        assert_eq!(std::fs::read(model).unwrap(), b"local model bytes");
        assert_eq!(loaded.flow.unwrap()["nodes"][0]["params"]["path"], "../shared/test.vrma");
        assert_eq!(std::fs::read(shared.join(WORKSPACE_FILE)).unwrap(), original_bytes);
        assert!(save_panel_recovery(&shared.join(WORKSPACE_FILE), &shared, changed).is_err());
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn workspaces_save_list_and_load() {
        let dir = std::env::temp_dir().join(format!("yugodo-ws-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        assert!(list_workspaces(&dir).is_empty());
        let mut settings = Settings::default();
        settings.camera.yaw = 33.0;
        save_workspace(&dir, "b", &settings).unwrap();
        save_workspace(&dir, "a", &Settings::default()).unwrap();
        std::fs::create_dir_all(dir.join("empty")).unwrap();
        assert_eq!(list_workspaces(&dir), vec!["a", "b"]);
        let loaded = load_workspace(&dir, "b").unwrap();
        assert_eq!(loaded.camera, settings.camera);
        assert_eq!(workspace_name(loaded.workspace.as_deref().unwrap()), "b");
        assert!(load_workspace(&dir, "../b").is_err());
        assert!(save_workspace(&dir, "x/y", &settings).is_err());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn toon_layer_is_saved_per_character_apart_from_the_shader() {
        // A workspace from when the toon light was among YugoStylePost's
        // values: row 0 changed it, row 1 has no shader.
        let old = r#"{"characters":[
            {"model":"a.vrm","shader":{"shader":"yugo_style_post","preset":"yugo",
              "overrides":{"yugo_style_post.light_env":2.0,"yugo_style_post.light_scene":0,"yugo_style_post.tint_strength":0.9}}},
            {"model":"b.vrm"}]}"#;
        let settings = Settings::from_json(old).unwrap();
        // The light moved to the character's TOON values; the style kept its own.
        let row = &settings.characters[0];
        assert_eq!(row.toon.get("toon.light_env"), Some(&2.0));
        assert_eq!(row.toon.get("toon.light_scene"), Some(&0.0));
        let overrides = &row.shader.as_ref().unwrap().overrides;
        assert_eq!(overrides.keys().collect::<Vec<_>>(), ["yugo_style_post.tint_strength"]);
        assert!(settings.characters[1].toon.is_empty());
        let post = settings.post();
        assert_eq!(post.character(0).toon.environment, 2.0);
        assert!(!post.character(0).toon.on);
        assert_eq!(post.character(1).toon, fx::toon::ToonLight::default());

        // Taking the style off, or changing it, leaves TOON as it is.
        let mut changed = settings.clone();
        let mut shader = changed.character_shader(0);
        shader.choose(None);
        changed.set_character_shader(0, &shader);
        assert!(changed.characters[0].shader.is_none());
        assert_eq!(changed.post().character(0).toon, post.character(0).toon);

        // A character without a shader has TOON values of its own.
        let mut shader = changed.character_shader(1);
        assert!(shader.set("toon.light_shade2", 0.0));
        changed.set_character_shader(1, &shader);
        assert!(changed.characters[1].shader.is_none());
        assert_eq!(changed.post().character(1).toon.second_shade, 0.0);
        assert_eq!(changed.post().character(0).toon, post.character(0).toon, "row 0 untouched");

        // Saved and read back the same; defaults are not written.
        let text = serde_json::to_string(&changed).unwrap();
        let back = Settings::from_json(&text).unwrap();
        assert_eq!(back.characters, changed.characters);
        assert!(!serde_json::to_string(&Settings::default()).unwrap().contains("toon"));
    }

    #[test]
    fn shaders_are_per_character_and_old_keys_convert() {
        // An old workspace: one global Yugo switch and a changed value.
        let old = r#"{"characters":[{"model":"a.vrm"},{"model":"b.vrm"}],
            "fx":{"yugo":1,"yugo_style_post.drop_shadow_y":0.02,"bloom":1}}"#;
        let settings = Settings::from_json(old).unwrap();
        // Shader keys left the flat map; picture keys stayed.
        assert!(settings.fx.keys().all(|k| !is_shader_key(k)), "{:?}", settings.fx);
        assert!(settings.fx.contains_key("bloom"));
        for row in 0..2 {
            let shader = settings.character_shader(row);
            assert_eq!(shader.shader(), Some("yugo_style_post"));
            let y = shader.get("yugo_style_post.drop_shadow_y").unwrap();
            assert!((y - 0.02).abs() < 1e-6, "{y}");
        }
        let post = settings.post();
        assert_eq!(post.character(1).shader(), Some("yugo_style_post"));

        // Character 2 alone switches to PBR: character 1 keeps Yugo.
        let mut changed = settings.clone();
        let mut pbr = changed.character_shader(1);
        pbr.choose(Some("pbr_realistic"));
        assert!(pbr.apply_preset("studio"));
        changed.set_character_shader(1, &pbr);
        let post = changed.post();
        assert_eq!(post.character(0).shader(), Some("yugo_style_post"));
        assert_eq!(post.character(1).shader(), Some("pbr_realistic"));
        assert_eq!(post.character(1).preset, "studio");

        // Saved and read back the same.
        let text = serde_json::to_string(&changed).unwrap();
        let back = Settings::from_json(&text).unwrap();
        assert_eq!(back.characters, changed.characters);

        // A user preset: saved with the workspace, applied by name.
        let mut with_preset = changed.clone();
        let mut shader = with_preset.character_shader(1);
        shader.set("pbr_realistic.rim", 1.5);
        with_preset.set_character_shader(1, &shader);
        with_preset.save_shader_preset(1, "  my look ").unwrap();
        assert_eq!(with_preset.shader_presets.len(), 1);
        assert_eq!(with_preset.characters[1].shader.as_ref().unwrap().preset, "my look");
        let text = serde_json::to_string(&with_preset).unwrap();
        let back = Settings::from_json(&text).unwrap();
        let rim = back.character_shader(1).get("pbr_realistic.rim").unwrap();
        assert!((rim - 1.5).abs() < 1e-6, "{rim}");

        // None: drawn plain, nothing saved.
        let mut none = back.clone();
        let mut shader = none.character_shader(0);
        shader.choose(None);
        none.set_character_shader(0, &shader);
        assert!(none.characters[0].shader.is_none());
        assert!(none.post().character(0).shader().is_none());

        // Unknown shaders and keys drop out on reading.
        let odd = r#"{"characters":[{"shader":{"shader":"nope","preset":"x"}},
            {"shader":{"shader":"pbr_realistic","preset":"natural","overrides":{"nope.x":1,"pbr_realistic.fill":0.5}}}]}"#;
        let odd = Settings::from_json(odd).unwrap();
        assert!(odd.characters[0].shader.is_none());
        let fill = odd.character_shader(1).get("pbr_realistic.fill").unwrap();
        assert!((fill - 0.5).abs() < 1e-6);
        assert_eq!(odd.characters[1].shader.as_ref().unwrap().overrides.len(), 1);
    }
}
