//! TOON: the character layer of the render architecture
//! (`docs/render-layers.md`: BASE, then TOON on the characters, then a
//! STYLE such as YugoStylePost on top).
//!
//! These are the values of how a toon (MToon) character takes the scene's
//! light. They belong to the character, not to a style: every character
//! has them whatever style it wears (or none), and choosing, changing or
//! removing a style leaves them alone. They were YugoStylePost's
//! "⓪ 場景光照" group (`yugo_style_post.light_*`); those keys still work
//! everywhere a key is looked up ([`crate::settings::LEGACY_KEYS`]).
//!
//! Nothing here draws: the viewer reads [`ToonLight`] when it shades the
//! character (`mtoon_scene` in yugodo's `shader.wgsl`).

use crate::settings::{Kind, Param, adv, float, p, param, toggle};

/// Prefix of the parameter keys.
pub const ID: &str = "toon";
/// Display name (not translated).
pub const NAME: &str = "TOON";
/// Card of these parameters: each character's TOON card.
pub const CARD: &str = "TOON";
/// Group heading.
const LIGHT: &str = "場景光照";

/// Every TOON parameter (all numbers: toggles 0 / 1, choices as index).
pub const PARAMS: &[Param] = &[
    p("toon.light_scene", CARD, LIGHT, "開啟", "", toggle(true)),
    p("toon.light_env", CARD, LIGHT, "環境補光強度", "×", float(0.0, 3.0, 0.05, 1.0)),
    adv(p("toon.light_shade_env", CARD, LIGHT, "暗面取自環境光", "", float(0.0, 1.0, 0.05, 1.0))),
    p("toon.light_floor", CARD, LIGHT, "補光", "", float(0.0, 1.0, 0.05, 0.3)),
    adv(p("toon.light_key", CARD, LIGHT, "主光", "", Kind::Choice { options: &["自動（最亮的光）", "太陽優先", "只用太陽"], default: 0 })),
    adv(p("toon.light_rim", CARD, LIGHT, "環境邊緣光", "", float(0.0, 2.0, 0.05, 0.35))),
    p("toon.light_exposure", CARD, LIGHT, "曝光", "EV", float(-3.0, 3.0, 0.1, -0.4)),
    adv(p("toon.light_cap", CARD, LIGHT, "亮面上限", "", float(0.8, 4.0, 0.05, 1.6))),
    adv(p("toon.light_shade2", CARD, LIGHT, "雙層影", "", float(0.0, 1.0, 0.05, 0.35))),
];

/// Whether `key` (already migrated) is a TOON parameter.
pub fn is_key(key: &str) -> bool {
    PARAMS.iter().any(|p| p.key == key)
}

/// How a toon character takes the scene's light (the viewer's
/// `mtoon_scene`): the shade side from the environment light where the
/// character stands, the terminator from the brightest light there, on the
/// props' exposure scale. Numbers are kept as the settings store them
/// (f64), so a value reads back exactly as it was set.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ToonLight {
    /// Off: classic MToon (shade colour × the light's colour, whatever the
    /// room).
    pub on: bool,
    /// Multiplier on the environment light (sky, probes, bounced light).
    pub environment: f64,
    /// 0..1: how much of the shade side's light is the environment (0 =
    /// the key light's colour, classic MToon).
    pub shade_from_environment: f64,
    /// 0..1: fill from the camera side on the shade side, this share of the
    /// light present (key + environment).
    pub minimum_fill: f64,
    /// 0 the brightest light at each spot, 1 the sun first, 2 only the sun.
    pub key: u32,
    /// Rim from the environment and lights behind.
    pub rim: f64,
    /// Character exposure in EV (the same default as "PBR 寫實").
    pub exposure: f64,
    /// Lit-side light (per light and in total) bends towards this.
    pub highlight_limit: f64,
    /// 0..1: how much darker the second shade layer (雙層影) is than the
    /// first, inside the shade side (0 off).
    pub second_shade: f64,
}

impl Default for ToonLight {
    /// Every parameter at its default.
    fn default() -> Self {
        let mut out = ToonLight {
            on: true,
            environment: 0.0,
            shade_from_environment: 0.0,
            minimum_fill: 0.0,
            key: 0,
            rim: 0.0,
            exposure: 0.0,
            highlight_limit: 0.0,
            second_shade: 0.0,
        };
        for p in PARAMS {
            out.store(p.key, p.default());
        }
        out
    }
}

impl ToonLight {
    /// Value of a TOON parameter (current key); `None` for other keys.
    pub fn get(&self, key: &str) -> Option<f64> {
        Some(match key {
            "toon.light_scene" => f64::from(u8::from(self.on)),
            "toon.light_env" => self.environment,
            "toon.light_shade_env" => self.shade_from_environment,
            "toon.light_floor" => self.minimum_fill,
            "toon.light_key" => f64::from(self.key),
            "toon.light_rim" => self.rim,
            "toon.light_exposure" => self.exposure,
            "toon.light_cap" => self.highlight_limit,
            "toon.light_shade2" => self.second_shade,
            _ => return None,
        })
    }

    /// Set a TOON parameter (current key), clamped to its range. `false`
    /// for other keys.
    pub fn set(&mut self, key: &str, value: f64) -> bool {
        match param(key) {
            Some(p) if is_key(p.key) => self.store(p.key, p.clamp(value)),
            _ => false,
        }
    }

    fn store(&mut self, key: &str, value: f64) -> bool {
        match key {
            "toon.light_scene" => self.on = value >= 0.5,
            "toon.light_env" => self.environment = value,
            "toon.light_shade_env" => self.shade_from_environment = value,
            "toon.light_floor" => self.minimum_fill = value,
            "toon.light_key" => self.key = value.round().clamp(0.0, 2.0) as u32,
            "toon.light_rim" => self.rim = value,
            "toon.light_exposure" => self.exposure = value,
            "toon.light_cap" => self.highlight_limit = value,
            "toon.light_shade2" => self.second_shade = value,
            _ => return false,
        }
        true
    }

    /// Values that differ from the defaults (key, value), for saving.
    pub fn overrides(&self) -> Vec<(&'static str, f64)> {
        let base = ToonLight::default();
        PARAMS
            .iter()
            .filter_map(|p| {
                let value = self.get(p.key)?;
                (base.get(p.key) != Some(value)).then_some((p.key, value))
            })
            .collect()
    }

    /// Copy with every value clamped into its parameter's range.
    pub fn clamped(&self) -> ToonLight {
        let mut out = *self;
        for p in PARAMS {
            if let Some(value) = self.get(p.key) {
                out.store(p.key, p.clamp(value));
            }
        }
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn defaults_are_the_parameter_defaults() {
        let light = ToonLight::default();
        assert!(light.on);
        assert_eq!(light.environment, 1.0);
        assert_eq!(light.minimum_fill, 0.3);
        assert_eq!(light.exposure, -0.4);
        assert_eq!(light.highlight_limit, 1.6);
        assert_eq!(light.second_shade, 0.35);
        assert!(light.overrides().is_empty());
        for p in PARAMS {
            assert_eq!(light.get(p.key), Some(p.default()), "{}", p.key);
        }
    }

    #[test]
    fn values_are_set_by_key_clamped_and_reported_as_overrides() {
        let mut light = ToonLight::default();
        assert!(light.set("toon.light_env", 9.0));
        assert_eq!(light.environment, 3.0, "clamped to the range");
        assert!(light.set("toon.light_scene", 0.0));
        assert!(!light.on);
        // The keys from when these sat under YugoStylePost still work.
        assert!(light.set("yugo_style_post.light_exposure", 1.0));
        assert_eq!(light.exposure, 1.0);
        assert!(!light.set("yugo_style_post.tint_strength", 1.0), "a style's own key is not TOON's");
        assert!(!light.set("toon.nope", 1.0));
        let keys: Vec<&str> = light.overrides().iter().map(|(k, _)| *k).collect();
        assert_eq!(keys, ["toon.light_scene", "toon.light_env", "toon.light_exposure"]);
    }
}
