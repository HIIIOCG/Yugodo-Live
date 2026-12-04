//! Procedural daylight sky.
//!
//! The radiance model is three.js's `Sky` shader (Preetham et al. 1999 as
//! adapted by Simon Wallner and zz85; three.js is MIT, see
//! `LICENSE-THREEJS.txt`), the model behind the Hubs `skybox` component that
//! two of the test scenes carry. It is evaluated here on the CPU, so the
//! environment cube, its spherical harmonics and the background all come
//! from one function. Its absolute scale is arbitrary; [`crate::env`]
//! rescales it to a chosen ambient illuminance.
//!
//! Coordinates: +Y up, right-handed (glTF).

use glam::Vec3;

/// Parameters of the sky.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct SkyParams {
    /// Unit vector towards the sun. Normally the opposite of the main
    /// directional light's travel direction ([`SkyParams::with_sun_from_light`]).
    pub sun_direction: Vec3,
    /// Haze; 2 is a clear day, 10 hazy.
    pub turbidity: f32,
    /// Rayleigh (blue sky) scattering scale.
    pub rayleigh: f32,
    pub mie_coefficient: f32,
    /// Forward scattering of the Mie lobe (sun halo), 0..1.
    pub mie_directional_g: f32,
    /// three.js places the sun this far away; it only affects `sunfade`
    /// (low values keep the sky saturated).
    pub sun_distance: f32,
    /// Linear albedo of the ground below the horizon.
    pub ground_albedo: Vec3,
}

impl Default for SkyParams {
    fn default() -> Self {
        SkyParams {
            sun_direction: Vec3::new(0.35, 0.75, 0.55).normalize(),
            turbidity: 2.5,
            rayleigh: 1.5,
            mie_coefficient: 0.005,
            mie_directional_g: 0.8,
            sun_distance: 400_000.0,
            ground_albedo: Vec3::new(0.25, 0.24, 0.22),
        }
    }
}

const E: f32 = std::f32::consts::E;
const PI: f32 = std::f32::consts::PI;
const TOTAL_RAYLEIGH: Vec3 = Vec3::new(5.804_543e-6, 1.356_291_1e-5, 3.026_590_3e-5);
const MIE_CONST: Vec3 = Vec3::new(1.839_991_9e14, 2.779_802_4e14, 4.079_048e14);
const CUTOFF_ANGLE: f32 = 1.611_073_2;
const STEEPNESS: f32 = 1.5;
const EE: f32 = 1000.0;
const RAYLEIGH_ZENITH_LENGTH: f32 = 8.4e3;
const MIE_ZENITH_LENGTH: f32 = 1.25e3;

fn sun_intensity(zenith_cos: f32) -> f32 {
    let zenith_cos = zenith_cos.clamp(-1.0, 1.0);
    EE * (1.0 - E.powf(-((CUTOFF_ANGLE - zenith_cos.acos()) / STEEPNESS))).max(0.0)
}

fn total_mie(turbidity: f32) -> Vec3 {
    let c = 0.2 * turbidity * 10e-18;
    0.434 * c * MIE_CONST
}

fn rayleigh_phase(cos_theta: f32) -> f32 {
    3.0 / (16.0 * PI) * (1.0 + cos_theta * cos_theta)
}

fn hg_phase(cos_theta: f32, g: f32) -> f32 {
    let g2 = g * g;
    let inverse = 1.0 / (1.0 - 2.0 * g * cos_theta + g2).powf(1.5);
    (1.0 - g2) * inverse / (4.0 * PI)
}

fn pow3(v: Vec3, e: f32) -> Vec3 {
    Vec3::new(v.x.max(0.0).powf(e), v.y.max(0.0).powf(e), v.z.max(0.0).powf(e))
}

impl SkyParams {
    /// Sun opposite to a light's travel direction (`light_forward` points
    /// from the light into the scene, like a glTF light's -Z).
    pub fn with_sun_from_light(mut self, light_forward: Vec3) -> SkyParams {
        if let Some(d) = (-light_forward).try_normalize() {
            self.sun_direction = d;
        }
        self
    }

    /// The Hubs `skybox` component's parameters. Its sun position follows the
    /// old three.js example (`inclination`, `azimuth` in turns); its
    /// `luminance` belonged to a tone mapping step that is not reproduced.
    pub fn from_hubs(
        turbidity: f32,
        rayleigh: f32,
        mie_coefficient: f32,
        mie_directional_g: f32,
        inclination: f32,
        azimuth: f32,
        distance: f32,
    ) -> SkyParams {
        let theta = PI * (inclination - 0.5);
        let phi = 2.0 * PI * (azimuth - 0.5);
        let sun = Vec3::new(phi.cos(), phi.sin() * theta.sin(), phi.sin() * theta.cos());
        SkyParams {
            sun_direction: sun.try_normalize().unwrap_or(Vec3::Y),
            turbidity,
            rayleigh,
            mie_coefficient,
            mie_directional_g,
            sun_distance: distance.max(1.0),
            ..SkyParams::default()
        }
    }

    /// Unnormalised sky radiance (linear RGB) seen along `direction`, without
    /// the sun disc (the sun is the directional light). Below the horizon the
    /// sky is continued at its horizon value; [`crate::env`] replaces it with
    /// the ground.
    pub fn radiance(&self, direction: Vec3) -> Vec3 {
        let up = Vec3::Y;
        let sun = self.sun_direction.normalize_or(Vec3::Y);
        let sun_e = sun_intensity(sun.dot(up));
        let sunfade = 1.0 - (1.0 - (sun.y * self.sun_distance / 450_000.0).exp()).clamp(0.0, 1.0);
        let rayleigh_coefficient = (self.rayleigh - (1.0 - sunfade)).max(0.0);
        let beta_r = TOTAL_RAYLEIGH * rayleigh_coefficient;
        let beta_m = total_mie(self.turbidity) * self.mie_coefficient;

        let direction = direction.normalize_or(up);
        let zenith_angle = up.dot(direction).max(0.0).acos();
        let inverse =
            1.0 / (zenith_angle.cos() + 0.15 * (93.885 - zenith_angle.to_degrees()).powf(-1.253));
        let s_r = RAYLEIGH_ZENITH_LENGTH * inverse;
        let s_m = MIE_ZENITH_LENGTH * inverse;
        let fex = (-(beta_r * s_r + beta_m * s_m)).exp();

        let cos_theta = direction.dot(sun);
        let beta_r_theta = beta_r * rayleigh_phase(cos_theta * 0.5 + 0.5);
        let beta_m_theta = beta_m * hg_phase(cos_theta, self.mie_directional_g);
        let ratio = (beta_r_theta + beta_m_theta) / (beta_r + beta_m).max(Vec3::splat(1e-30));
        let mut lin = pow3(sun_e * ratio * (Vec3::ONE - fex), 1.5);
        let horizon = (1.0 - up.dot(sun)).powf(5.0).clamp(0.0, 1.0);
        lin *= Vec3::ONE.lerp(pow3(sun_e * ratio * fex, 0.5), horizon);
        let l0 = Vec3::splat(0.1) * fex;
        let tex = (lin + l0) * 0.04 + Vec3::new(0.0, 0.0003, 0.00075);
        pow3(tex, 1.0 / (1.2 + 1.2 * sunfade))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn zenith_is_blue_and_sun_side_is_brighter() {
        let sky = SkyParams::default();
        let zenith = sky.radiance(Vec3::Y);
        assert!(zenith.z > zenith.x, "zenith {zenith:?} should be blue");
        let toward = sky.radiance((sky.sun_direction + Vec3::Y * 0.0).normalize());
        let away = sky.radiance(Vec3::new(-sky.sun_direction.x, 0.3, -sky.sun_direction.z).normalize());
        assert!(toward.length() > away.length());
        for v in [zenith, toward, away] {
            assert!(v.is_finite() && v.min_element() >= 0.0);
        }
    }

    #[test]
    fn sun_below_horizon_darkens_the_sky() {
        let day = SkyParams::default();
        let night = SkyParams { sun_direction: Vec3::new(0.0, -0.5, 0.86).normalize(), ..day };
        assert!(night.radiance(Vec3::Y).length() < day.radiance(Vec3::Y).length() * 0.2);
    }

    #[test]
    fn hubs_parameters_give_a_unit_sun() {
        let sky = SkyParams::from_hubs(1.0, 3.36, 0.073, 0.702, 0.4887, 0.175, 8000.0);
        assert!((sky.sun_direction.length() - 1.0).abs() < 1e-5);
        assert!(sky.radiance(Vec3::Y).is_finite());
    }
}
