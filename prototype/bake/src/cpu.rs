//! The CPU baker: the same estimators as the GPU shaders
//! (`shaders/bake.wgsl`), over a [`Bvh`]. Used when the device has no ray
//! query, and as the reference the GPU result is tested against.

use std::sync::atomic::{AtomicUsize, Ordering};

use glam::{Quat, Vec2, Vec3};

use crate::bvh::Bvh;
use crate::lights::Light;
use crate::probes::{DepthMoments, RawProbe, sphere_direction};
use crate::raster::{Atlas, Traced};
use crate::settings::SunLight;
use crate::sky::SkyTable;

/// What rays see besides geometry.
pub struct Lighting<'a> {
    pub sky: &'a SkyTable,
    pub lights: &'a [Light],
    pub sun: Option<SunLight>,
    pub emissive: bool,
    /// Probes add the lights' direct light (`BakeSettings::probe_direct_lights`).
    pub probe_lights: bool,
    /// Longest ray length the probes' visibility moments record (m).
    pub probe_depth: f32,
    /// `BakeSettings::probe_ray_clamp`.
    pub probe_clamp: f32,
}

/// Per-atlas-texel values that a ray reads where it hits (all dilated).
pub struct Surfaces<'a> {
    pub width: u32,
    pub height: u32,
    pub albedo: &'a [Vec3],
    pub emission: &'a [Vec3],
    /// Current lightmap (irradiance / pi).
    pub light: &'a [Vec3],
}

pub struct Rng(u32);

impl Rng {
    pub fn new(a: u32, b: u32, c: u32) -> Rng {
        Rng(hash(a ^ hash(b ^ hash(c))))
    }

    pub fn uniform(&mut self) -> f32 {
        self.0 = hash(self.0);
        (self.0 >> 8) as f32 / (1u32 << 24) as f32
    }
}

/// PCG hash (Jarzynski & Olano 2020); the shaders use the same.
pub fn hash(v: u32) -> u32 {
    let state = v.wrapping_mul(747_796_405).wrapping_add(2_891_336_453);
    let word = ((state >> ((state >> 28) + 4)) ^ state).wrapping_mul(277_803_737);
    (word >> 22) ^ word
}

pub fn orthonormal(n: Vec3) -> (Vec3, Vec3) {
    let t = if n.x.abs() < 0.9 { Vec3::X } else { Vec3::Y };
    let u = n.cross(t).normalize();
    (u, n.cross(u))
}

pub fn cosine_direction(n: Vec3, u: Vec2) -> Vec3 {
    let (t, b) = orthonormal(n);
    let r = u.x.sqrt();
    let phi = std::f32::consts::TAU * u.y;
    (t * (r * phi.cos()) + b * (r * phi.sin()) + n * (1.0 - u.x).max(0.0).sqrt()).normalize()
}

/// Uniform direction in the cone of half-angle `acos(cos_max)` around `axis`.
pub fn cone_direction(axis: Vec3, cos_max: f32, u: Vec2) -> Vec3 {
    let cos = 1.0 - u.x * (1.0 - cos_max);
    let sin = (1.0 - cos * cos).max(0.0).sqrt();
    let phi = std::f32::consts::TAU * u.y;
    let (t, b) = orthonormal(axis);
    (t * (sin * phi.cos()) + b * (sin * phi.sin()) + axis * cos).normalize()
}

/// Ray origin offset off a surface, scaled with the coordinates' size.
pub fn offset(p: Vec3, face: Vec3) -> Vec3 {
    p + face * (1e-3 + 2e-5 * p.abs().max_element())
}

pub struct CpuBaker<'a> {
    pub bvh: Bvh,
    pub traced: &'a Traced,
    pub threads: usize,
}

fn parallel<T: Send + Default + Clone>(
    count: usize,
    threads: usize,
    progress: &(dyn Fn(f32) + Sync),
    f: impl Fn(usize) -> T + Sync,
) -> Vec<T> {
    let next = AtomicUsize::new(0);
    let done = AtomicUsize::new(0);
    const CHUNK: usize = 256;
    let mut out = vec![T::default(); count];
    let parts: Vec<Vec<(usize, Vec<T>)>> = std::thread::scope(|s| {
        let handles: Vec<_> = (0..threads.max(1))
            .map(|_| {
                let (next, done, f) = (&next, &done, &f);
                s.spawn(move || {
                    let mut mine = Vec::new();
                    loop {
                        let start = next.fetch_add(CHUNK, Ordering::Relaxed);
                        if start >= count {
                            break;
                        }
                        let end = (start + CHUNK).min(count);
                        mine.push((start, (start..end).map(f).collect()));
                        let d = done.fetch_add(end - start, Ordering::Relaxed) + end - start;
                        progress(d as f32 / count as f32);
                    }
                    mine
                })
            })
            .collect();
        handles
            .into_iter()
            .map(|h| h.join().expect("bake thread"))
            .collect()
    });
    for (start, values) in parts.into_iter().flatten() {
        for (k, v) in values.into_iter().enumerate() {
            out[start + k] = v;
        }
    }
    out
}

impl<'a> CpuBaker<'a> {
    pub fn new(traced: &'a Traced) -> CpuBaker<'a> {
        CpuBaker {
            bvh: Bvh::build(&traced.positions),
            traced,
            threads: std::thread::available_parallelism()
                .map(|n| n.get())
                .unwrap_or(4),
        }
    }

    /// Atlas texel under a hit.
    fn texel(&self, hit: &crate::bvh::Hit, width: u32, height: u32) -> usize {
        let t = hit.triangle as usize;
        let uv = Vec2::from(self.traced.uv[3 * t]) * (1.0 - hit.u - hit.v)
            + Vec2::from(self.traced.uv[3 * t + 1]) * hit.u
            + Vec2::from(self.traced.uv[3 * t + 2]) * hit.v;
        let x = (uv.x.max(0.0) as u32).min(width - 1);
        let y = (uv.y.max(0.0) as u32).min(height - 1);
        (y * width + x) as usize
    }

    /// What a hit sends back along the ray (radiance; dark and `true` for a
    /// back face), and for sheer cloth what it lets through of the light
    /// behind it (its transmission times its colour).
    fn seen(
        &self,
        hit: &crate::bvh::Hit,
        dir: Vec3,
        lighting: &Lighting,
        surfaces: &Surfaces,
    ) -> (Vec3, bool, Option<Vec3>) {
        let t = hit.triangle as usize;
        let face = Vec3::from_slice(&self.traced.face[t][..3]);
        let sheer = crate::raster::sheer_of(self.traced.face[t][3]);
        if sheer.is_none() && face.dot(dir) > 0.0 {
            return (Vec3::ZERO, true, None);
        }
        let i = self.texel(hit, surfaces.width, surfaces.height);
        let mut l = surfaces.albedo[i] * surfaces.light[i];
        if lighting.emissive {
            l += surfaces.emission[i];
        }
        (l, false, sheer.map(|s| surfaces.albedo[i] * s))
    }

    /// Radiance arriving along a ray, whether it hit a back face, and how
    /// far it went (infinite when it left the scene). Sheer cloth sends its
    /// own light and lets the light behind it through (two layers at most).
    fn incoming(
        &self,
        origin: Vec3,
        dir: Vec3,
        lighting: &Lighting,
        surfaces: &Surfaces,
    ) -> (Vec3, bool, f32) {
        let Some(hit) = self.bvh.closest(origin, dir, f32::INFINITY) else {
            return (lighting.sky.radiance(dir), false, f32::INFINITY);
        };
        let (mut total, back, through) = self.seen(&hit, dir, lighting, surfaces);
        let Some(mut through) = through else {
            return (total, back, hit.t);
        };
        let skip = crate::raster::SHEER_SKIP;
        let mut from = origin + dir * (hit.t + skip);
        match self.bvh.closest(from, dir, f32::INFINITY) {
            None => total += through * lighting.sky.radiance(dir),
            Some(second) => {
                let (l, _, more) = self.seen(&second, dir, lighting, surfaces);
                total += through * l;
                if let Some(more) = more {
                    through *= more;
                    from += dir * (second.t + skip);
                    total += through
                        * match self
                            .bvh
                            .closest_solid(from, dir, f32::INFINITY, &self.traced.face)
                        {
                            None => lighting.sky.radiance(dir),
                            Some(third) => self.seen(&third, dir, lighting, surfaces).0,
                        };
                }
            }
        }
        (total, false, hit.t)
    }

    /// How much of a light arrives along a shadow ray: nothing behind a
    /// caster, each sheer's share (its transmission times its colour, two
    /// layers at most) through sheer cloth. `albedo`: the atlas' albedo.
    pub fn transmit(
        &self,
        origin: Vec3,
        dir: Vec3,
        t_max: f32,
        albedo: &[Vec3],
        width: u32,
        height: u32,
    ) -> Vec3 {
        let face = &self.traced.face;
        if self.bvh.shadowed(origin, dir, t_max, face) {
            return Vec3::ZERO;
        }
        let Some(first) = self.bvh.closest_sheer(origin, dir, t_max, face) else {
            return Vec3::ONE;
        };
        let share = |hit: &crate::bvh::Hit| {
            let t = crate::raster::sheer_of(face[hit.triangle as usize][3]).unwrap_or(0.0);
            albedo
                .get(self.texel(hit, width, height))
                .copied()
                .unwrap_or(Vec3::ONE)
                * t
        };
        let mut f = share(&first);
        let skip = first.t + crate::raster::SHEER_SKIP;
        if let Some(second) = self
            .bvh
            .closest_sheer(origin + dir * skip, dir, t_max - skip, face)
        {
            f *= share(&second);
        }
        f
    }

    /// The transmission of the sheer cloth the surface point `p` (facing
    /// `face`) is on, `None` on anything else.
    fn sheer_at(&self, p: Vec3, face: Vec3) -> Option<f32> {
        let origin = offset(p, face);
        let reach = (origin - p).length() * 3.0;
        let hit = self
            .bvh
            .closest_sheer(origin, -face, reach, &self.traced.face)?;
        crate::raster::sheer_of(self.traced.face[hit.triangle as usize][3])
    }

    /// Direct light from the sun and the punctual lights, irradiance / pi.
    /// On sheer cloth: the share it scatters back of the light on this side
    /// plus the share that comes through from the far side.
    pub fn direct_at(
        &self,
        p: Vec3,
        n: Vec3,
        face: Vec3,
        lighting: &Lighting,
        samples: u32,
        rng: &mut Rng,
        atlas: &Atlas,
    ) -> Vec3 {
        let Some(t) = self.sheer_at(p, face) else {
            return self.direct_side(p, n, face, lighting, samples, rng, atlas);
        };
        let front = self.direct_side(p, n, face, lighting, samples, rng, atlas);
        let behind = self.direct_side(
            p - face * crate::raster::SHEER_THICKNESS,
            -n,
            -face,
            lighting,
            samples,
            rng,
            atlas,
        );
        front * (crate::raster::SHEER_BACK * (1.0 - t)) + behind * (crate::raster::SHEER_GLOW * t)
    }

    #[allow(clippy::too_many_arguments)]
    fn direct_side(
        &self,
        p: Vec3,
        n: Vec3,
        face: Vec3,
        lighting: &Lighting,
        samples: u32,
        rng: &mut Rng,
        atlas: &Atlas,
    ) -> Vec3 {
        let (albedo, width, height) = (&atlas.albedo[..], atlas.width, atlas.height);
        let origin = offset(p, face);
        let mut sum = Vec3::ZERO;
        for _ in 0..samples {
            if let Some(sun) = &lighting.sun {
                let d = cone_direction(
                    -sun.direction.normalize(),
                    sun.angular_radius.cos(),
                    Vec2::new(rng.uniform(), rng.uniform()),
                );
                let ndl = n.dot(d);
                if ndl > 0.0 && face.dot(d) > 0.0 {
                    sum += sun.color
                        * sun.illuminance
                        * ndl
                        * self.transmit(origin, d, f32::INFINITY, albedo, width, height);
                }
            }
            for light in lighting.lights {
                let jitter = cone_direction(Vec3::Y, -1.0, Vec2::new(rng.uniform(), rng.uniform()))
                    * crate::lights::LIGHT_RADIUS
                    * rng.uniform().cbrt();
                let to = light.position + jitter - origin;
                let dist = to.length();
                if dist < 1e-4 {
                    continue;
                }
                let d = to / dist;
                let ndl = n.dot(d);
                if ndl > 0.0 && face.dot(d) > 0.0 {
                    sum += light.color
                        * light.falloff(p, dist)
                        * ndl
                        * self.transmit(
                            origin,
                            d,
                            (dist - light.clearance).max(0.0),
                            albedo,
                            width,
                            height,
                        );
                }
            }
        }
        sum / (samples.max(1) as f32 * std::f32::consts::PI)
    }

    pub fn direct(
        &self,
        atlas: &Atlas,
        texels: &[u32],
        lighting: &Lighting,
        samples: u32,
        progress: &(dyn Fn(f32) + Sync),
    ) -> Vec<Vec3> {
        parallel(texels.len(), self.threads, progress, |k| {
            let i = texels[k] as usize;
            let mut rng = Rng::new(i as u32, 0x5eed, 1);
            self.direct_at(
                atlas.position[i],
                atlas.normal[i],
                atlas.face[i],
                lighting,
                samples,
                &mut rng,
                atlas,
            )
        })
    }

    /// Indirect light (sky, bounce, emission) as irradiance / pi, and the
    /// fraction of rays that hit back faces.
    #[allow(clippy::too_many_arguments)]
    pub fn gather(
        &self,
        atlas: &Atlas,
        texels: &[u32],
        lighting: &Lighting,
        surfaces: &Surfaces,
        samples: u32,
        pass: u32,
        progress: &(dyn Fn(f32) + Sync),
    ) -> Vec<(Vec3, f32)> {
        parallel(texels.len(), self.threads, progress, |k| {
            let i = texels[k] as usize;
            let (p, n, face) = (atlas.position[i], atlas.normal[i], atlas.face[i]);
            let mut rng = Rng::new(i as u32, pass, 2);
            let mut side = |p: Vec3, n: Vec3, face: Vec3| {
                let origin = offset(p, face);
                let (mut sum, mut back) = (Vec3::ZERO, 0u32);
                for _ in 0..samples {
                    let mut d = cosine_direction(n, Vec2::new(rng.uniform(), rng.uniform()));
                    if d.dot(face) <= 0.0 {
                        d = (d - face * (2.0 * d.dot(face))).normalize();
                    }
                    let (l, backface, _) = self.incoming(origin, d, lighting, surfaces);
                    sum += l;
                    back += backface as u32;
                }
                (
                    sum / samples.max(1) as f32,
                    back as f32 / samples.max(1) as f32,
                )
            };
            let (front, back) = side(p, n, face);
            // Sheer cloth: what it scatters back plus what comes through.
            match self.sheer_at(p, face) {
                Some(t) => {
                    let (behind, _) = side(p - face * crate::raster::SHEER_THICKNESS, -n, -face);
                    (
                        front * (crate::raster::SHEER_BACK * (1.0 - t))
                            + behind * (crate::raster::SHEER_GLOW * t),
                        back,
                    )
                }
                None => (front, back),
            }
        })
    }

    pub fn probes(
        &self,
        positions: &[Vec3],
        lighting: &Lighting,
        surfaces: &Surfaces,
        rays: u32,
        progress: &(dyn Fn(f32) + Sync),
    ) -> Vec<RawProbe> {
        parallel(positions.len(), self.threads, progress, |k| {
            let p = positions[k];
            let mut rng = Rng::new(k as u32, 0x9e37, 3);
            let rot = Quat::from_axis_angle(
                cone_direction(Vec3::Y, -1.0, Vec2::new(rng.uniform(), rng.uniform())),
                rng.uniform() * std::f32::consts::TAU,
            );
            let mut probe = RawProbe::default();
            let w = 4.0 * std::f32::consts::PI / rays.max(1) as f32;
            let mut back = 0u32;
            let mut depth = DepthMoments::default();
            for r in 0..rays {
                let d = sphere_direction(r, rays, rot);
                let (mut l, backface, t) = self.incoming(p, d, lighting, surfaces);
                if lighting.probe_clamp > 0.0 && l.max_element() > lighting.probe_clamp {
                    l *= lighting.probe_clamp / l.max_element();
                }
                back += backface as u32;
                depth.add(d, t.min(lighting.probe_depth));
                for (c, b) in probe.radiance.iter_mut().zip(pbr::env::sh_basis(d)) {
                    *c += l * (b * w);
                }
            }
            // Punctual lights: direct, as deltas in their direction.
            for light in lighting.lights.iter().filter(|_| lighting.probe_lights) {
                let to = light.position - p;
                let dist = to.length();
                if dist < 1e-4 {
                    continue;
                }
                let d = to / dist;
                let through = self.transmit(
                    p,
                    d,
                    (dist - light.clearance).max(0.0),
                    surfaces.albedo,
                    surfaces.width,
                    surfaces.height,
                );
                if through.max_element() > 0.0 {
                    let e = light.color * light.falloff(p, dist) * through;
                    for (c, b) in probe.radiance.iter_mut().zip(pbr::env::sh_basis(d)) {
                        *c += e * b;
                    }
                }
            }
            if let Some(sun) = &lighting.sun {
                let n = 64;
                let mut seen = 0.0;
                for _ in 0..n {
                    let d = cone_direction(
                        -sun.direction.normalize(),
                        sun.angular_radius.cos(),
                        Vec2::new(rng.uniform(), rng.uniform()),
                    );
                    seen += self
                        .transmit(
                            p,
                            d,
                            f32::INFINITY,
                            surfaces.albedo,
                            surfaces.width,
                            surfaces.height,
                        )
                        .dot(Vec3::new(0.2126, 0.7152, 0.0722));
                }
                probe.sun_visibility = seen / n as f32;
            } else {
                probe.sun_visibility = 0.0;
            }
            probe.backface = back as f32 / rays.max(1) as f32;
            probe.depth = depth.finish();
            crate::probes::fill_depth(&mut probe.depth, lighting.probe_depth);
            probe
        })
    }
}
