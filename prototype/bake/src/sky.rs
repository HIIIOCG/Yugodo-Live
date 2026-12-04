//! The sky as rays see it: `pbr`'s environment (procedural sky rescaled to
//! the requested illuminance, ground below the horizon) resampled into a
//! small latitude-longitude table that the GPU and CPU bakers both read.

use glam::Vec3;

pub const SKY_WIDTH: u32 = 256;
pub const SKY_HEIGHT: u32 = 128;

/// Radiance per direction, row-major, `SKY_WIDTH` x `SKY_HEIGHT`. Row 0 is
/// straight up; column 0 is +X, going towards +Z.
#[derive(Clone)]
pub struct SkyTable {
    pub texels: Vec<Vec3>,
}

/// Cube face and face coordinates `(s, t)` in -1..1 of a direction, the
/// inverse of `pbr::env::face_direction`.
pub fn cube_coords(d: Vec3) -> (u32, f32, f32) {
    let a = d.abs();
    if a.x >= a.y && a.x >= a.z {
        if d.x > 0.0 { (0, -d.z / a.x, -d.y / a.x) } else { (1, d.z / a.x, -d.y / a.x) }
    } else if a.y >= a.z {
        if d.y > 0.0 { (2, d.x / a.y, d.z / a.y) } else { (3, d.x / a.y, -d.z / a.y) }
    } else if d.z > 0.0 {
        (4, d.x / a.z, -d.y / a.z)
    } else {
        (5, -d.x / a.z, -d.y / a.z)
    }
}

/// Direction of a table texel centre.
pub fn table_direction(x: u32, y: u32) -> Vec3 {
    let phi = std::f32::consts::TAU * (x as f32 + 0.5) / SKY_WIDTH as f32;
    let theta = std::f32::consts::PI * (y as f32 + 0.5) / SKY_HEIGHT as f32;
    Vec3::new(theta.sin() * phi.cos(), theta.cos(), theta.sin() * phi.sin())
}

/// Table texel of a direction (nearest).
pub fn table_index(d: Vec3) -> usize {
    let theta = d.y.clamp(-1.0, 1.0).acos();
    let mut phi = d.z.atan2(d.x);
    if phi < 0.0 {
        phi += std::f32::consts::TAU;
    }
    let x = ((phi / std::f32::consts::TAU * SKY_WIDTH as f32) as u32).min(SKY_WIDTH - 1);
    let y = ((theta / std::f32::consts::PI * SKY_HEIGHT as f32) as u32).min(SKY_HEIGHT - 1);
    (y * SKY_WIDTH + x) as usize
}

impl SkyTable {
    pub fn black() -> SkyTable {
        SkyTable { texels: vec![Vec3::ZERO; (SKY_WIDTH * SKY_HEIGHT) as usize] }
    }

    pub fn new(settings: Option<&pbr::EnvironmentSettings>) -> SkyTable {
        let Some(settings) = settings else { return SkyTable::black() };
        let env = pbr::env::EnvironmentData::build(settings);
        let faces = &env.mips[0];
        let size = pbr::env::CUBE_SIZE;
        let mut texels = Vec::with_capacity((SKY_WIDTH * SKY_HEIGHT) as usize);
        for y in 0..SKY_HEIGHT {
            for x in 0..SKY_WIDTH {
                // Average of 2 x 2 cube lookups per texel.
                let mut sum = Vec3::ZERO;
                for (dx, dy) in [(0.25, 0.25), (0.75, 0.25), (0.25, 0.75), (0.75, 0.75)] {
                    let phi = std::f32::consts::TAU * (x as f32 + dx) / SKY_WIDTH as f32;
                    let theta = std::f32::consts::PI * (y as f32 + dy) / SKY_HEIGHT as f32;
                    let d = Vec3::new(theta.sin() * phi.cos(), theta.cos(), theta.sin() * phi.sin());
                    let (face, s, t) = cube_coords(d);
                    let cx = (((s + 1.0) * 0.5 * size as f32) as u32).min(size - 1);
                    let cy = (((t + 1.0) * 0.5 * size as f32) as u32).min(size - 1);
                    sum += faces[face as usize][(cy * size + cx) as usize];
                }
                texels.push(sum * 0.25);
            }
        }
        SkyTable { texels }
    }

    pub fn radiance(&self, d: Vec3) -> Vec3 {
        self.texels[table_index(d)]
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cube_coords_invert_face_direction() {
        for face in 0..6u32 {
            for (s, t) in [(0.3f32, -0.6f32), (-0.9, 0.1), (0.0, 0.0)] {
                let d = pbr::env::face_direction(face, s, t);
                let (f, s2, t2) = cube_coords(d);
                assert_eq!(f, face);
                assert!((s - s2).abs() < 1e-5 && (t - t2).abs() < 1e-5, "{face} {s} {t} -> {s2} {t2}");
            }
        }
    }

    #[test]
    fn table_round_trip() {
        for (x, y) in [(0, 0), (17, 64), (255, 127), (128, 3)] {
            assert_eq!(table_index(table_direction(x, y)), (y * SKY_WIDTH + x) as usize);
        }
    }

    #[test]
    fn sky_matches_requested_illuminance() {
        let settings = pbr::EnvironmentSettings { sky: pbr::SkyParams::default(), sky_illuminance: 2.0, sun_illuminance: 0.0 };
        let table = SkyTable::new(Some(&settings));
        // Irradiance on an upward surface from the upper hemisphere.
        let mut e = 0.0;
        for y in 0..SKY_HEIGHT / 2 {
            for x in 0..SKY_WIDTH {
                let d = table_direction(x, y);
                let theta = std::f32::consts::PI / SKY_HEIGHT as f32;
                let phi = std::f32::consts::TAU / SKY_WIDTH as f32;
                let solid = theta * phi * ((y as f32 + 0.5) * theta).sin();
                let l = table.texels[(y * SKY_WIDTH + x) as usize];
                e += l.dot(Vec3::new(0.2126, 0.7152, 0.0722)) * d.y * solid;
            }
        }
        assert!((e - 2.0).abs() < 0.1, "irradiance {e}");
    }
}
