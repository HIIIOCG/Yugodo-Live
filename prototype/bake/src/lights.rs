//! Lights the bake uses besides the sun and sky: the file's point and spot
//! lights (KHR_lights_punctual, candela). The file's directional lights are
//! not used; the main light (`BakeSettings::sun`) takes their place, as in
//! yugodo, where the light card drives the sun.

use bytemuck::{Pod, Zeroable};
use glam::Vec3;
use scene::Scene;

/// Radius of point and spot lights, for soft shadows (meters).
pub const LIGHT_RADIUS: f32 = 0.05;

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Light {
    pub position: Vec3,
    /// Direction the light travels (spot lights).
    pub direction: Vec3,
    /// Linear RGB x intensity (candela).
    pub color: Vec3,
    pub range: Option<f32>,
    /// `(cos inner, cos outer)` for spot lights.
    pub cone: Option<(f32, f32)>,
    /// Shadow rays stop this far before the light (m): the light's own
    /// fixture (a lamp shade, a paper lantern around the bulb) does not
    /// block it. 0 for the file's lights.
    pub clearance: f32,
}

/// GPU layout (std430), 64 bytes.
#[repr(C)]
#[derive(Clone, Copy, Debug, Pod, Zeroable)]
pub struct GpuLight {
    /// xyz position, w = 1 for spot lights.
    pub position: [f32; 4],
    /// xyz travel direction, w = range (0: none).
    pub direction: [f32; 4],
    /// rgb = colour x intensity, w = radius.
    pub color: [f32; 4],
    /// cos inner, cos outer, clearance (m).
    pub cone: [f32; 4],
}

impl Light {
    pub fn from_scene(scene: &Scene) -> Vec<Light> {
        scene
            .lights
            .iter()
            .filter_map(|l| {
                let cone = match l.kind {
                    scene::LightKind::Directional => return None,
                    scene::LightKind::Point => None,
                    scene::LightKind::Spot {
                        inner_cone,
                        outer_cone,
                    } => Some((inner_cone.cos(), outer_cone.cos())),
                };
                Some(Light {
                    position: l.position(),
                    direction: l.direction(),
                    color: Vec3::from(l.color) * l.intensity,
                    range: l.range.filter(|r| *r > 0.0),
                    cone,
                    clearance: 0.0,
                })
            })
            .collect()
    }

    pub fn gpu(&self) -> GpuLight {
        let (inner, outer) = self.cone.unwrap_or((-2.0, -3.0));
        GpuLight {
            position: self
                .position
                .extend(if self.cone.is_some() { 1.0 } else { 0.0 })
                .to_array(),
            direction: self.direction.extend(self.range.unwrap_or(0.0)).to_array(),
            color: self.color.extend(LIGHT_RADIUS).to_array(),
            cone: [inner, outer, self.clearance, 0.0],
        }
    }

    /// Distance and cone falloff (KHR_lights_punctual) towards `p`, at
    /// distance `d`, without the cosine term.
    pub fn falloff(&self, p: Vec3, d: f32) -> f32 {
        let mut f = 1.0 / (d * d).max(1e-4);
        if let Some(r) = self.range {
            f *= (1.0 - (d / r).powi(4)).clamp(0.0, 1.0).powi(2);
        }
        if let Some((inner, outer)) = self.cone {
            let cos = (p - self.position).normalize_or_zero().dot(self.direction);
            let t = ((cos - outer) / (inner - outer).max(1e-4)).clamp(0.0, 1.0);
            f *= t * t;
        }
        f
    }
}
