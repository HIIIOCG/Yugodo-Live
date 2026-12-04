//! Character shaders: a complete way of rendering a character after the
//! scene is drawn (YugoStylePost is the first). Every character picks one
//! shader (or none) from a dropdown, with that shader's own values; the
//! picture is put together per character, so two characters can use
//! different shaders, or the same one with different settings.
//!
//! A shader is a [`ShaderDescriptor`] (id, display name, parameters,
//! built-in presets, factory) plus a [`ShaderPass`] for its GPU work. To add
//! one:
//!
//! 1. write a module with `pub const PARAMS: &[Param]` (keys `<id>.<name>`,
//!    card [`crate::settings::STYLE`]), `pub const SWITCH: Param` (key
//!    `<id>`, only for settings saved before shaders were per character),
//!    and `pub const DESCRIPTOR: ShaderDescriptor`;
//! 2. implement [`ShaderPass`];
//! 3. add the module to `register_shaders!` in `settings.rs`.
//!
//! Nothing else changes: the per-character choice, presets, user presets,
//! saving and the compositing in [`crate::PostFx`] work for every shader.
//!
//! **Which character a pixel belongs to** comes from the renderer's
//! part-ID / mask texture ([`crate::Inputs::mask_id`]): alpha is the
//! character mask (coverage), and blue carries the character's slot,
//! `(slot + 1) / CHARACTER_CODES` ([`slot_code`]). Red and green stay the
//! part colour. When every character uses the same shader and values, the
//! slot is not needed and not read.

use crate::post::Inputs;
use crate::settings::{Kind, Param, Settings, param};
use crate::timer::GpuTimer;

/// Characters the compositing tells apart (slots 0..CHARACTER_CODES-1).
pub const CHARACTER_CODES: u32 = 16;

/// Blue channel of the part-ID colour for character `slot`: what the
/// renderer writes so each character gets its own shader.
pub fn slot_code(slot: usize) -> f32 {
    (slot.min(CHARACTER_CODES as usize - 1) + 1) as f32 / CHARACTER_CODES as f32
}

/// A stored parameter value.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Value {
    Number(f64),
    Color([f32; 3]),
}

/// Which optional inputs the renderer provides this frame.
#[derive(Debug, Clone, Copy, Default)]
pub struct Availability {
    pub mask_id: bool,
    pub depth: bool,
    pub ao: bool,
    /// [`crate::PostFx::set_camera`] was given a camera.
    pub camera: bool,
}

/// Camera projection, for shaders that reconstruct positions from depth.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Camera {
    /// `tan(fov_x / 2)` and `tan(fov_y / 2)` of the perspective projection.
    pub tan_half_fov_x: f32,
    pub tan_half_fov_y: f32,
}

impl Camera {
    /// From a vertical field of view (radians) and the aspect ratio (w / h).
    pub fn from_fov_y(fov_y: f32, aspect: f32) -> Camera {
        let t = (fov_y * 0.5).tan();
        Camera { tan_half_fov_x: t * aspect, tan_half_fov_y: t }
    }
}

/// Everything a shader pass gets for one frame.
pub struct ShaderFrame<'a> {
    pub device: &'a wgpu::Device,
    pub queue: &'a wgpu::Queue,
    pub encoder: &'a mut wgpu::CommandEncoder,
    /// Linear HDR colour to process (the previous shader's output, or the scene).
    pub color: &'a wgpu::TextureView,
    /// The renderer's inputs (mask / ID, depth, AO, size). `mask_id` only
    /// holds the characters this run is for.
    pub inputs: &'a Inputs<'a>,
    pub camera: Option<Camera>,
    /// The renderer drew a room around the characters
    /// ([`crate::PostFx::set_scene_present`]).
    pub scene_present: bool,
    /// The picture's exposure (2^EV) when nothing is metered, and the
    /// grade's metering result when it meters (texel 2's alpha is then the
    /// exposure the composite uses).
    pub exposure: f32,
    pub grade_state: Option<&'a wgpu::TextureView>,
    /// The values (already clamped).
    pub state: &'a ShaderState,
    pub timer: Option<&'a mut GpuTimer>,
}

/// A shader's GPU work. One instance runs once per frame; the compositing
/// keeps one instance per group of characters with the same values.
pub trait ShaderPass: Send {
    /// Record the passes and return the output colour (linear HDR, same size
    /// and format as the input), or `None` when the shader could not run
    /// (the picture then continues with its input).
    fn encode(&mut self, frame: ShaderFrame<'_>) -> Option<wgpu::TextureView>;

    /// Readable texture of the last output (`COPY_SRC`), for comparisons.
    fn output_texture(&self) -> Option<&wgpu::Texture> {
        None
    }
}

/// A built-in preset: values on top of the parameter defaults.
pub struct ShaderPreset {
    /// Stable id, saved in workspaces.
    pub id: &'static str,
    /// Shown in the preset dropdown.
    pub name: &'static str,
    /// Changes from the defaults (an empty function is the defaults).
    pub apply: fn(&mut ShaderState),
}

/// A registered shader.
pub struct ShaderDescriptor {
    /// Stable id: saved in workspaces, prefix of the parameter keys.
    pub id: &'static str,
    /// Display name, shown as is (not translated).
    pub name: &'static str,
    /// One line for the dropdown's tooltip.
    pub summary: &'static str,
    /// The parameters (keys `<id>.<name>`).
    pub params: &'static [Param],
    /// Built-in presets; the first is the default when the shader is picked.
    pub presets: &'static [ShaderPreset],
    /// Build the GPU side (called on first use).
    pub create: fn(&wgpu::Device) -> Box<dyn ShaderPass>,
    /// Picture settings (tone curve, dither) that go with this shader, for
    /// its "回到預設" of the whole picture ([`Settings::shader_preset`]).
    pub picture: fn(&mut Settings),
    /// Parameter keys that are on but cannot run with these inputs (the
    /// shader id when nothing can run).
    pub unavailable: fn(&ShaderState, &Availability) -> Vec<&'static str>,
}

impl ShaderDescriptor {
    pub fn preset(&self, id: &str) -> Option<&'static ShaderPreset> {
        self.presets.iter().find(|p| p.id == id)
    }
}

/// One shader's values.
#[derive(Debug, Clone, PartialEq)]
pub struct ShaderState {
    pub id: &'static str,
    pub name: &'static str,
    values: Vec<(&'static str, Value)>,
}

impl ShaderState {
    /// Every parameter at its default.
    pub fn defaults(descriptor: &ShaderDescriptor) -> ShaderState {
        let values = descriptor
            .params
            .iter()
            .map(|p| {
                let value = match p.kind {
                    Kind::Color { default } => Value::Color(default),
                    _ => Value::Number(p.default()),
                };
                (p.key, value)
            })
            .collect();
        ShaderState { id: descriptor.id, name: descriptor.name, values }
    }

    /// The defaults with a built-in preset applied (the defaults for an
    /// unknown preset id).
    pub fn with_preset(descriptor: &ShaderDescriptor, preset: &str) -> ShaderState {
        let mut state = ShaderState::defaults(descriptor);
        if let Some(p) = descriptor.preset(preset) {
            (p.apply)(&mut state);
        }
        state
    }

    pub fn number(&self, key: &str) -> Option<f64> {
        self.values.iter().find(|(k, _)| *k == key).and_then(|(_, v)| match v {
            Value::Number(n) => Some(*n),
            Value::Color(_) => None,
        })
    }

    pub fn color(&self, key: &str) -> Option<[f32; 3]> {
        self.values.iter().find(|(k, _)| *k == key).and_then(|(_, v)| match v {
            Value::Color(c) => Some(*c),
            Value::Number(_) => None,
        })
    }

    /// Number as f32, or `fallback` for a missing key.
    pub fn f32_or(&self, key: &str, fallback: f32) -> f32 {
        self.number(key).map_or(fallback, |v| v as f32)
    }

    pub fn flag(&self, key: &str) -> bool {
        self.number(key).is_some_and(|v| v >= 0.5)
    }

    /// Set a number (toggles 0 / 1), clamped to the parameter's range.
    /// `false` for an unknown key or a colour.
    pub fn set_number(&mut self, key: &str, value: f64) -> bool {
        let value = match param(key) {
            Some(p) if !matches!(p.kind, Kind::Color { .. }) => p.clamp(value),
            _ => return false,
        };
        match self.values.iter_mut().find(|(k, _)| *k == key) {
            Some((_, v @ Value::Number(_))) => {
                *v = Value::Number(value);
                true
            }
            _ => false,
        }
    }

    /// Set a colour, each channel clamped to 0..1.
    pub fn set_color(&mut self, key: &str, rgb: [f32; 3]) -> bool {
        let rgb = rgb.map(|c| if c.is_finite() { c.clamp(0.0, 1.0) } else { 0.0 });
        match self.values.iter_mut().find(|(k, _)| *k == key) {
            Some((_, v @ Value::Color(_))) => {
                *v = Value::Color(rgb);
                true
            }
            _ => false,
        }
    }

    /// Set any stored value; unknown keys and mismatched kinds are skipped.
    pub fn set_value(&mut self, key: &str, value: Value) -> bool {
        match value {
            Value::Number(n) => self.set_number(key, n),
            Value::Color(c) => self.set_color(key, c),
        }
    }

    /// Every stored value (key, value), for saving.
    pub fn values(&self) -> &[(&'static str, Value)] {
        &self.values
    }

    /// Values that differ from `base` (same shader), for saving overrides.
    pub fn differences(&self, base: &ShaderState) -> Vec<(&'static str, Value)> {
        self.values.iter().filter(|(k, v)| base.values.iter().find(|(bk, _)| bk == k).is_none_or(|(_, bv)| bv != v)).copied().collect()
    }
}

/// A character's shader: which one, from which preset, and its values;
/// and, under whatever shader it has, its TOON layer.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct CharacterShader {
    /// The TOON layer: how the character takes the scene's light when it
    /// is drawn as a toon character. Its own values: choosing, changing or
    /// removing the shader leaves them alone (keys `toon.*`, read and set
    /// with [`CharacterShader::get`] / [`CharacterShader::set`]).
    pub toon: crate::toon::ToonLight,
    /// The chosen shader and its values; `None` draws the character plain.
    pub state: Option<ShaderState>,
    /// The preset the values came from: a built-in preset id, or the name of
    /// a user preset. The dropdown shows it; [`CharacterShader::overrides`]
    /// are measured against it when it is built in.
    pub preset: String,
}

impl CharacterShader {
    /// No shader.
    pub fn none() -> CharacterShader {
        CharacterShader::default()
    }

    /// `shader` with its first built-in preset (unknown ids give none).
    pub fn new(shader: &str) -> CharacterShader {
        let mut out = CharacterShader::none();
        out.choose(Some(shader));
        out
    }

    /// The chosen shader's id.
    pub fn shader(&self) -> Option<&'static str> {
        self.state.as_ref().map(|s| s.id)
    }

    pub fn descriptor(&self) -> Option<&'static ShaderDescriptor> {
        crate::settings::shader_descriptor(self.shader()?)
    }

    /// The dropdown: pick a shader (its first preset) or none. Picking the
    /// shader already chosen keeps the values.
    pub fn choose(&mut self, shader: Option<&str>) {
        if shader == self.shader() {
            return;
        }
        match shader.and_then(crate::settings::shader_descriptor) {
            Some(d) => {
                let preset = d.presets.first().map_or("", |p| p.id);
                self.state = Some(ShaderState::with_preset(d, preset));
                self.preset = preset.to_string();
            }
            None => {
                self.state = None;
                self.preset.clear();
            }
        }
    }

    /// The TOON layer back to its defaults.
    pub fn reset_toon(&mut self) {
        self.toon = crate::toon::ToonLight::default();
    }

    /// Apply a built-in preset of the chosen shader. `false` when unknown.
    pub fn apply_preset(&mut self, preset: &str) -> bool {
        let Some(d) = self.descriptor() else {
            return false;
        };
        if d.preset(preset).is_none() {
            return false;
        }
        self.state = Some(ShaderState::with_preset(d, preset));
        self.preset = preset.to_string();
        true
    }

    /// Save the current values as a user preset called `name`.
    pub fn save_preset(&self, name: &str) -> Option<UserPreset> {
        let state = self.state.as_ref()?;
        Some(UserPreset {
            shader: state.id.to_string(),
            name: name.to_string(),
            values: state.values.iter().map(|(k, v)| (k.to_string(), *v)).collect(),
        })
    }

    /// Switch to a user preset (its shader, its values; parameters it does
    /// not mention keep their defaults). `false` for an unknown shader.
    pub fn apply_user_preset(&mut self, preset: &UserPreset) -> bool {
        let Some(d) = crate::settings::shader_descriptor(&preset.shader) else {
            return false;
        };
        let mut state = ShaderState::defaults(d);
        for (key, value) in &preset.values {
            state.set_value(&crate::settings::migrate_key(key), *value);
        }
        self.state = Some(state);
        self.preset = preset.name.clone();
        true
    }

    /// Values that differ from the preset (when it is built in) or from the
    /// defaults (a user preset is saved in full on its own).
    pub fn overrides(&self) -> Vec<(&'static str, Value)> {
        let (Some(state), Some(d)) = (&self.state, self.descriptor()) else {
            return Vec::new();
        };
        state.differences(&ShaderState::with_preset(d, &self.preset))
    }

    /// Rebuild from what [`CharacterShader::overrides`] saved: shader, preset
    /// (built-in id or user preset name), changed values. A user preset is
    /// looked up in `user_presets`.
    pub fn restore(shader: Option<&str>, preset: &str, overrides: &[(String, Value)], user_presets: &[UserPreset]) -> CharacterShader {
        let mut out = CharacterShader::none();
        let Some(d) = shader.and_then(crate::settings::shader_descriptor) else {
            return out;
        };
        out.choose(Some(d.id));
        if !out.apply_preset(preset)
            && let Some(user) = user_presets.iter().find(|u| u.name == preset && u.shader == d.id)
        {
            out.apply_user_preset(user);
        }
        for (key, value) in overrides {
            let key = crate::settings::migrate_key(key);
            // Saved while the toon light sat under YugoStylePost: it is
            // the character's TOON layer now.
            if let (true, Value::Number(n)) = (crate::toon::is_key(&key), value) {
                out.toon.set(&key, *n);
            } else if let Some(state) = &mut out.state {
                state.set_value(&key, *value);
            }
        }
        out
    }

    /// A value of the TOON layer or of the chosen shader (number or
    /// toggle); `None` for a shader's key without that shader.
    pub fn get(&self, key: &str) -> Option<f64> {
        let key = crate::settings::migrate_key(key);
        if crate::toon::is_key(&key) {
            return self.toon.get(&key);
        }
        self.state.as_ref()?.number(&key)
    }

    pub fn set(&mut self, key: &str, value: f64) -> bool {
        let key = crate::settings::migrate_key(key);
        if crate::toon::is_key(&key) {
            return self.toon.set(&key, value);
        }
        self.state.as_mut().is_some_and(|s| s.set_number(&key, value))
    }

    pub fn get_color(&self, key: &str) -> Option<[f32; 3]> {
        self.state.as_ref()?.color(&crate::settings::migrate_key(key))
    }

    pub fn set_color(&mut self, key: &str, rgb: [f32; 3]) -> bool {
        let key = crate::settings::migrate_key(key);
        self.state.as_mut().is_some_and(|s| s.set_color(&key, rgb))
    }
}

/// Values saved under a name by the user (stored in the workspace by the
/// viewer).
#[derive(Debug, Clone, PartialEq)]
pub struct UserPreset {
    /// Shader id.
    pub shader: String,
    pub name: String,
    pub values: Vec<(String, Value)>,
}
