//! "PBR 寫實": the character's own glTF materials drawn with physically
//! based shading (the `pbr` crate's BRDF), lit like the scene (same sun,
//! sky light and scene lights), instead of MToon.
//!
//! This is a way of drawing the character, not a post-processing effect:
//! its pass does nothing here, and the viewer reads the values
//! ([`PbrRealistic`]) when it draws the character. The parameters adjust
//! how the character sits in the light: exposure and ambient on top of the
//! scene's, material offsets, and two lights of its own (fill and rim) that
//! only this character receives, like a small studio rig.

use crate::settings::{Param, adv, float, p, toggle};
use crate::shaders::{ShaderDescriptor, ShaderFrame, ShaderPass, ShaderPreset, ShaderState};

/// Shader id: saved in workspaces, prefix of the parameter keys.
pub const ID: &str = "pbr_realistic";
/// Display name (not translated).
pub const NAME: &str = "PBR 寫實";

/// Card of these parameters. Not the old global "shader 風格" card: they
/// belong on each character's shader card, which reads
/// [`DESCRIPTOR`]`.params` (a viewer still showing the old global card by
/// card name does not pick them up).
pub const CARD: &str = "PBR 寫實";

/// The global on/off switch, only for settings written before shaders were
/// per character (this shader never had one; kept for the registry).
pub const SWITCH: Param = p("pbr_realistic", CARD, NAME, "開啟", "", toggle(false));

pub const PARAMS: &[Param] = &[
    // -0.4 EV: a white surface in full sun plus sky light stays below 1.0
    // (MToon's lit white), so a picture without a tone curve does not clip.
    p("pbr_realistic.exposure", CARD, "光量", "曝光", "EV", float(-3.0, 3.0, 0.1, -0.4)),
    p("pbr_realistic.ambient", CARD, "光量", "環境光", "×", float(0.0, 3.0, 0.05, 1.0)),
    p("pbr_realistic.roughness_offset", CARD, "材質", "粗糙度偏移", "", float(-0.5, 0.5, 0.05, 0.0)),
    adv(p("pbr_realistic.metallic_offset", CARD, "材質", "金屬度偏移", "", float(-0.5, 0.5, 0.05, 0.0))),
    adv(p("pbr_realistic.normal_strength", CARD, "材質", "法線強度", "×", float(0.0, 2.0, 0.05, 1.0))),
    p("pbr_realistic.fill", CARD, "補光", "補光", "", float(0.0, 1.0, 0.05, 0.15)),
    p("pbr_realistic.rim", CARD, "補光", "輪廓光", "", float(0.0, 2.0, 0.05, 0.0)),
];

/// Built-in presets.
pub const PRESETS: &[ShaderPreset] = &[
    // The light of the scene (or the default sun and sky) as it is, a hint
    // of fill so faces are not pitch black on the shadow side.
    ShaderPreset { id: "natural", name: "自然光", apply: |_| {} },
    // Three-point lighting: brighter fill from the other side, a rim from
    // behind that separates the character from the background, less sky.
    ShaderPreset {
        id: "studio",
        name: "攝影棚",
        apply: |s| {
            s.set_number("pbr_realistic.fill", 0.45);
            s.set_number("pbr_realistic.rim", 0.8);
            s.set_number("pbr_realistic.ambient", 0.6);
            s.set_number("pbr_realistic.exposure", -0.2);
        },
    },
    // Overcast: strong sky light, rougher surfaces, no hard rim.
    ShaderPreset {
        id: "soft",
        name: "柔和",
        apply: |s| {
            s.set_number("pbr_realistic.ambient", 1.8);
            s.set_number("pbr_realistic.fill", 0.35);
            s.set_number("pbr_realistic.roughness_offset", 0.15);
            s.set_number("pbr_realistic.exposure", -0.6);
        },
    },
];

/// Draws nothing: the viewer shades the character itself.
struct NoPass;

impl ShaderPass for NoPass {
    fn encode(&mut self, _frame: ShaderFrame<'_>) -> Option<wgpu::TextureView> {
        None
    }
}

pub const DESCRIPTOR: ShaderDescriptor = ShaderDescriptor {
    id: ID,
    name: NAME,
    summary: "角色的材質用 glTF PBR（金屬度／粗糙度）著色，和場景同一套光：太陽、天空環境光、場景燈光；不用 MToon",
    params: PARAMS,
    presets: PRESETS,
    create: |_| Box::new(NoPass),
    picture: |_| {},
    unavailable: |_, _| Vec::new(),
};

/// Typed view of the values (what the viewer's renderer reads).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct PbrRealistic {
    /// Character brightness in EV, on top of the scene's exposure.
    pub exposure: f32,
    /// Multiplier on the sky / environment light.
    pub ambient: f32,
    /// Added to every material's roughness (then clamped).
    pub roughness_offset: f32,
    /// Added to every material's metallic (then clamped).
    pub metallic_offset: f32,
    /// Multiplier on normal-map strength.
    pub normal_strength: f32,
    /// Fill light from the camera's other side, relative to the main light.
    pub fill: f32,
    /// Rim light from behind, relative to the main light.
    pub rim: f32,
}

impl PbrRealistic {
    pub fn from_state(state: &ShaderState) -> PbrRealistic {
        let f = |name: &str, fallback: f32| state.f32_or(&format!("{ID}.{name}"), fallback);
        PbrRealistic {
            exposure: f("exposure", -0.4),
            ambient: f("ambient", 1.0),
            roughness_offset: f("roughness_offset", 0.0),
            metallic_offset: f("metallic_offset", 0.0),
            normal_strength: f("normal_strength", 1.0),
            fill: f("fill", 0.15),
            rim: f("rim", 0.0),
        }
    }
}

impl Default for PbrRealistic {
    fn default() -> Self {
        PbrRealistic::from_state(&ShaderState::defaults(&DESCRIPTOR))
    }
}
