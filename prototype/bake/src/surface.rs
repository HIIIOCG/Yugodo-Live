//! Material colours on the CPU: diffuse albedo and emission at a surface
//! point, from the glTF factors, textures (decoded small: they only feed
//! the bounce light) and vertex colours.

use glam::{Vec2, Vec3, Vec4};
use scene::{Material, Scene, TexRef};

/// Largest edge of the decoded textures. A lightmap texel covers several
/// texture texels, so a small, pre-filtered copy is what the bake needs.
const MAX_EDGE: u32 = 256;

struct SmallImage {
    width: u32,
    height: u32,
    /// Linear RGBA (sRGB decoded for colour textures).
    texels: Vec<Vec4>,
}

fn srgb_to_linear(c: f32) -> f32 {
    if c <= 0.04045 {
        c / 12.92
    } else {
        ((c + 0.055) / 1.055).powf(2.4)
    }
}

/// `srgb`: colour data (decoded to linear); else data as stored
/// (metallic-roughness).
fn decode(bytes: &[u8], srgb: bool) -> Option<SmallImage> {
    let img = image::load_from_memory(bytes).ok()?.to_rgba8();
    let (w, h) = img.dimensions();
    let scale = (MAX_EDGE as f32 / w.max(h) as f32).min(1.0);
    let (nw, nh) = (
        ((w as f32 * scale).round() as u32).max(1),
        ((h as f32 * scale).round() as u32).max(1),
    );
    let img = if (nw, nh) != (w, h) {
        image::imageops::thumbnail(&img, nw, nh)
    } else {
        img
    };
    let to_linear = |v: f32| if srgb { srgb_to_linear(v) } else { v };
    let texels = img
        .pixels()
        .map(|p| {
            Vec4::new(
                to_linear(p[0] as f32 / 255.0),
                to_linear(p[1] as f32 / 255.0),
                to_linear(p[2] as f32 / 255.0),
                p[3] as f32 / 255.0,
            )
        })
        .collect();
    Some(SmallImage {
        width: nw,
        height: nh,
        texels,
    })
}

fn wrap(i: i64, n: u32, mode: u8) -> u32 {
    let n = n as i64;
    match mode {
        // The scene crate stores 0 = repeat, 1 = mirrored repeat, 2 = clamp.
        2 => i.clamp(0, n - 1) as u32,
        1 => {
            let p = i.rem_euclid(2 * n);
            (if p < n { p } else { 2 * n - 1 - p }) as u32
        }
        _ => i.rem_euclid(n) as u32,
    }
}

impl SmallImage {
    fn sample(&self, uv: Vec2, wrap_u: u8, wrap_v: u8) -> Vec4 {
        let x = uv.x * self.width as f32 - 0.5;
        let y = uv.y * self.height as f32 - 0.5;
        let (x0, y0) = (x.floor(), y.floor());
        let (fx, fy) = (x - x0, y - y0);
        let at = |dx: i64, dy: i64| {
            let xi = wrap(x0 as i64 + dx, self.width, wrap_u);
            let yi = wrap(y0 as i64 + dy, self.height, wrap_v);
            self.texels[(yi * self.width + xi) as usize]
        };
        let top = at(0, 0).lerp(at(1, 0), fx);
        let bottom = at(0, 1).lerp(at(1, 1), fx);
        top.lerp(bottom, fy)
    }
}

/// What the bake needs of a material at one point.
#[derive(Clone, Copy, Debug, Default)]
pub struct SurfacePoint {
    /// Diffuse albedo: base colour x (1 - metallic).
    pub albedo: Vec3,
    /// Emitted radiance, in the scene's light units (pbr's convention).
    pub emission: Vec3,
}

pub struct Materials {
    images: Vec<Option<SmallImage>>,
}

fn apply_transform(t: &TexRef, uv: Vec2) -> Vec2 {
    // KHR_texture_transform: T * R * S.
    let s = uv * Vec2::from(t.scale);
    let (sin, cos) = t.rotation.sin_cos();
    let r = Vec2::new(cos * s.x + sin * s.y, -sin * s.x + cos * s.y);
    r + Vec2::from(t.offset)
}

impl Materials {
    /// Decodes the images used as base colour or emissive textures, in
    /// parallel.
    pub fn new(scene: &Scene) -> Materials {
        // 1: colour (sRGB), 2: data (metallic-roughness, linear).
        let mut used = vec![0u8; scene.images.len()];
        for m in &scene.materials {
            for (t, kind) in [
                (&m.base_tex, 1u8),
                (&m.emissive_tex, 1),
                (&m.metallic_roughness_tex, 2),
            ] {
                if let Some(t) = t
                    && let Some(i) = scene.textures.get(t.texture).and_then(|t| t.image)
                    && i < used.len()
                    && used[i] != 1
                {
                    used[i] = kind;
                }
            }
        }
        let jobs: Vec<usize> = (0..scene.images.len()).filter(|&i| used[i] != 0).collect();
        let mut images: Vec<Option<SmallImage>> = (0..scene.images.len()).map(|_| None).collect();
        let threads = std::thread::available_parallelism()
            .map(|n| n.get())
            .unwrap_or(4)
            .min(16);
        let decoded: Vec<(usize, Option<SmallImage>)> = std::thread::scope(|s| {
            let handles: Vec<_> = (0..threads)
                .map(|t| {
                    let (jobs, used) = (&jobs, &used);
                    s.spawn(move || {
                        jobs.iter()
                            .skip(t)
                            .step_by(threads)
                            .map(|&i| (i, decode(&scene.images[i].bytes, used[i] == 1)))
                            .collect::<Vec<_>>()
                    })
                })
                .collect();
            handles
                .into_iter()
                .flat_map(|h| h.join().unwrap_or_default())
                .collect()
        });
        for (i, img) in decoded {
            images[i] = img;
        }
        Materials { images }
    }

    fn texture(&self, scene: &Scene, t: &TexRef, uv0: Vec2, uv1: Vec2) -> Vec4 {
        let Some(src) = scene.textures.get(t.texture) else {
            return Vec4::ONE;
        };
        let Some(img) = src
            .image
            .and_then(|i| self.images.get(i))
            .and_then(|i| i.as_ref())
        else {
            return Vec4::ONE;
        };
        let uv = apply_transform(t, if t.tex_coord == 1 { uv1 } else { uv0 });
        img.sample(uv, src.sampler.wrap_u, src.sampler.wrap_v)
    }

    /// Albedo and emission of `material` at texture coordinates `uv0`,
    /// `uv1` with vertex colour `color`.
    pub fn at(
        &self,
        scene: &Scene,
        material: &Material,
        uv0: Vec2,
        uv1: Vec2,
        color: Vec4,
    ) -> SurfacePoint {
        let mut base = Vec4::from(material.base_color) * color;
        if let Some(t) = &material.base_tex {
            base *= self.texture(scene, t, uv0, uv1);
        }
        let mut emission = Vec3::from(material.emissive);
        if emission != Vec3::ZERO
            && let Some(t) = &material.emissive_tex
        {
            emission *= self.texture(scene, t, uv0, uv1).truncate();
        }
        // glTF: metallic = factor x the texture's blue channel (yugodo's
        // generated materials put factor 1 and the metal in the texture:
        // read as factor alone, every wood and plaster part was a black metal).
        let mut metallic = material.metallic;
        if let Some(t) = &material.metallic_roughness_tex {
            metallic *= self.texture(scene, t, uv0, uv1).z;
        }
        let metallic = metallic.clamp(0.0, 1.0);
        SurfacePoint {
            albedo: (base.truncate() * (1.0 - metallic)).clamp(Vec3::ZERO, Vec3::splat(0.98)),
            emission,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn wrap_modes() {
        assert_eq!(wrap(-1, 4, 0), 3);
        assert_eq!(wrap(-1, 4, 2), 0);
        assert_eq!(wrap(4, 4, 1), 3);
        assert_eq!(wrap(-1, 4, 1), 0);
    }

    #[test]
    fn identity_transform() {
        let t = TexRef {
            texture: 0,
            tex_coord: 0,
            offset: [0.0, 0.0],
            scale: [1.0, 1.0],
            rotation: 0.0,
        };
        assert_eq!(
            apply_transform(&t, Vec2::new(0.25, 0.5)),
            Vec2::new(0.25, 0.5)
        );
    }
}
