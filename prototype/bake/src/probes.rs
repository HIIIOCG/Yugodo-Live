//! Light probes for characters: a regular grid of order-2 spherical
//! harmonics over the scene, baked from the finished lightmap.
//!
//! Each probe stores
//! - the irradiance SH of everything except the main light's direct beam
//!   (sky, light bounced off sunlit and lamp-lit surfaces, emissive
//!   surfaces, and the direct light of the file's point and spot lights),
//!   cosine-convolved like `pbr`'s environment SH, so
//!   `pbr::env::sh_irradiance(&sample.sh, n)` is the irradiance on a
//!   surface with normal `n`;
//! - how much of the sun is visible from it (0..1), to dim the character's
//!   real-time main light when it stands in a baked shadow.
//!
//! Probes buried in geometry (many rays hit back faces) are marked invalid,
//! filled from their neighbours, and nearly ignored when sampling.

use glam::{UVec3, Vec3};

/// Irradiance SH (pbr's convention) and sun visibility at a point.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ProbeSample {
    pub sh: [Vec3; 9],
    pub sun_visibility: f32,
}

impl ProbeSample {
    /// Irradiance on a surface with normal `n` (same units as the lights).
    pub fn irradiance(&self, n: Vec3) -> Vec3 {
        pbr::env::sh_irradiance(&self.sh, n).max(Vec3::ZERO)
    }

    /// Average irradiance over all directions (the SH's constant term), a
    /// simple "how bright is it here" value.
    pub fn ambient(&self) -> Vec3 {
        self.sh[0] * 0.282_095
    }
}

/// What a baker returns per probe before post-processing.
#[derive(Clone, Copy, Debug)]
pub struct RawProbe {
    /// Radiance SH (not convolved).
    pub radiance: [Vec3; 9],
    pub sun_visibility: f32,
    /// Fraction of rays that hit back faces.
    pub backface: f32,
    /// Visibility: per texel of an [`OCT`] x [`OCT`] octahedral map of
    /// directions (see [`oct_texel`]), the mean ray length and mean squared
    /// ray length of the rays that left that way, clamped to the bake's
    /// probe depth. For Chebyshev tests against light leaks (as in DDGI).
    pub depth: DepthMap,
}

impl Default for RawProbe {
    fn default() -> Self {
        RawProbe {
            radiance: [Vec3::ZERO; 9],
            sun_visibility: 0.0,
            backface: 0.0,
            depth: [[0.0; 2]; DEPTH_TEXELS],
        }
    }
}

/// Edge of a probe's octahedral visibility map, texels.
pub const OCT: usize = 8;
pub const DEPTH_TEXELS: usize = OCT * OCT;
/// (mean, mean square) ray length per octahedral texel.
pub type DepthMap = [[f32; 2]; DEPTH_TEXELS];

/// Octahedral coordinates of unit direction `d`, -1..1 (the shaders use
/// the same mapping: `bake.wgsl`, yugodo's `screen_gi_apply.wgsl`).
pub fn oct_encode(d: Vec3) -> glam::Vec2 {
    let p = glam::Vec2::new(d.x, d.y) / (d.x.abs() + d.y.abs() + d.z.abs()).max(1e-12);
    if d.z < 0.0 {
        let s = glam::Vec2::new(
            if p.x >= 0.0 { 1.0 } else { -1.0 },
            if p.y >= 0.0 { 1.0 } else { -1.0 },
        );
        (glam::Vec2::ONE - glam::Vec2::new(p.y.abs(), p.x.abs())) * s
    } else {
        p
    }
}

/// The octahedral texel a direction falls in.
pub fn oct_texel(d: Vec3) -> usize {
    let t = (oct_encode(d) * 0.5 + 0.5) * OCT as f32;
    let x = (t.x as usize).min(OCT - 1);
    let y = (t.y as usize).min(OCT - 1);
    y * OCT + x
}

/// Unit direction at the centre of octahedral texel `k` (inverse of
/// [`oct_texel`]).
pub fn oct_texel_direction(k: usize) -> Vec3 {
    let (x, y) = (k % OCT, k / OCT);
    let p =
        glam::Vec2::new((x as f32 + 0.5) / OCT as f32, (y as f32 + 0.5) / OCT as f32) * 2.0 - 1.0;
    let z = 1.0 - p.x.abs() - p.y.abs();
    let (x, y) = if z < 0.0 {
        (
            (1.0 - p.y.abs()) * p.x.signum(),
            (1.0 - p.x.abs()) * p.y.signum(),
        )
    } else {
        (p.x, p.y)
    };
    Vec3::new(x, y, z).normalize_or(Vec3::Z)
}

/// How far to move a probe off its grid point (DDGI's probe relocation),
/// from a first look at its surroundings: a probe inside geometry (many
/// back faces) moves towards its most open direction, one closer than 0.3
/// spacing to a surface moves away from it; at most 0.45 spacing.
pub fn relocation(scout: &RawProbe, spacing: f32) -> Vec3 {
    let (mut near, mut far) = ((0usize, f32::INFINITY), (0usize, -1.0f32));
    for (k, d) in scout.depth.iter().enumerate() {
        if d[0] < near.1 {
            near = (k, d[0]);
        }
        if d[0] > far.1 {
            far = (k, d[0]);
        }
    }
    let limit = 0.45 * spacing;
    if scout.backface > BACKFACE_LIMIT {
        // Buried: stays where it is (and is left out of lookups). Moving it
        // "towards its most open direction" found the 3 mm gaps between
        // floor planks: the probe came out under the planks, valid, dark
        // above, and its visibility map saw the sky through the gaps, so
        // floor tops took its darkness.
        let _ = far;
        return Vec3::ZERO;
    }
    let keep = 0.3 * spacing;
    if near.1 < keep {
        return -oct_texel_direction(near.0) * (keep - near.1).min(limit);
    }
    Vec3::ZERO
}

/// Accumulates [`RawProbe::depth`] over a probe's rays.
#[derive(Clone, Copy, Debug)]
pub struct DepthMoments {
    count: [f32; DEPTH_TEXELS],
    mean: [f32; DEPTH_TEXELS],
    square: [f32; DEPTH_TEXELS],
}

impl Default for DepthMoments {
    fn default() -> Self {
        DepthMoments {
            count: [0.0; DEPTH_TEXELS],
            mean: [0.0; DEPTH_TEXELS],
            square: [0.0; DEPTH_TEXELS],
        }
    }
}

impl DepthMoments {
    /// A ray in direction `d` (unit) that went `t` (clamped by the caller).
    pub fn add(&mut self, d: Vec3, t: f32) {
        let k = oct_texel(d);
        self.count[k] += 1.0;
        self.mean[k] += t;
        self.square[k] += t * t;
    }

    /// The map; texels no ray went through are marked -1 (see [`fill_depth`]).
    pub fn finish(&self) -> DepthMap {
        std::array::from_fn(|k| {
            if self.count[k] > 0.0 {
                [self.mean[k] / self.count[k], self.square[k] / self.count[k]]
            } else {
                [-1.0, -1.0]
            }
        })
    }
}

/// Texels marked -1 (no ray went through) take the shortest neighbour
/// (the cautious choice: a leak is worse than a little extra shadow);
/// `far` when nothing is near.
pub fn fill_depth(map: &mut DepthMap, far: f32) {
    for _ in 0..OCT {
        let snapshot = *map;
        let mut left = false;
        for y in 0..OCT {
            for x in 0..OCT {
                if snapshot[y * OCT + x][0] >= 0.0 {
                    continue;
                }
                let mut best: Option<[f32; 2]> = None;
                for (dx, dy) in [(-1i32, 0i32), (1, 0), (0, -1), (0, 1)] {
                    let (nx, ny) = (x as i32 + dx, y as i32 + dy);
                    if nx < 0 || ny < 0 || nx >= OCT as i32 || ny >= OCT as i32 {
                        continue;
                    }
                    let v = snapshot[ny as usize * OCT + nx as usize];
                    if v[0] >= 0.0 && best.is_none_or(|b| v[0] < b[0]) {
                        best = Some(v);
                    }
                }
                match best {
                    Some(v) => map[y * OCT + x] = v,
                    None => left = true,
                }
            }
        }
        if !left {
            return;
        }
    }
    for v in map.iter_mut().filter(|v| v[0] < 0.0) {
        *v = [far, far * far];
    }
}
/// Probes with more back-face hits than this are inside geometry.
pub const BACKFACE_LIMIT: f32 = 0.25;

#[derive(Clone, Debug, PartialEq)]
pub struct ProbeGrid {
    /// Position of probe (0, 0, 0).
    pub origin: Vec3,
    pub spacing: f32,
    pub dims: UVec3,
    pub sh: Vec<[Vec3; 9]>,
    pub sun_visibility: Vec<f32>,
    pub valid: Vec<bool>,
    /// [`RawProbe::depth`] per probe (zeros when not baked, e.g. read from
    /// a cache file of a format without them).
    pub depth: Vec<DepthMap>,
    /// Where each probe was moved from its grid point ([`relocation`]).
    pub offset: Vec<Vec3>,
}

/// Cosine convolution per SH band (Ramamoorthi & Hanrahan 2001), the same
/// factors `pbr::env` applies.
pub const BAND: [f32; 9] = [
    std::f32::consts::PI,
    2.0 * std::f32::consts::PI / 3.0,
    2.0 * std::f32::consts::PI / 3.0,
    2.0 * std::f32::consts::PI / 3.0,
    std::f32::consts::FRAC_PI_4,
    std::f32::consts::FRAC_PI_4,
    std::f32::consts::FRAC_PI_4,
    std::f32::consts::FRAC_PI_4,
    std::f32::consts::FRAC_PI_4,
];

impl ProbeGrid {
    /// An empty grid covering `[lo, hi]` with the given spacing, widened
    /// until it has at most `max` probes.
    pub fn new(lo: Vec3, hi: Vec3, spacing: f32, max: u32) -> ProbeGrid {
        let extent = (hi - lo).max(Vec3::splat(0.0));
        let mut spacing = spacing.max(0.01);
        let dims = loop {
            let d = (extent / spacing).ceil().as_uvec3() + UVec3::ONE;
            let count = d.x as u64 * d.y as u64 * d.z as u64;
            if count <= max.max(8) as u64 {
                break d;
            }
            spacing *= ((count as f32 / max.max(8) as f32).cbrt()).max(1.01);
        };
        let centre = (lo + hi) * 0.5;
        let origin = centre - (dims - UVec3::ONE).as_vec3() * spacing * 0.5;
        ProbeGrid::with_dims(origin, spacing, dims)
    }

    /// An empty grid of `dims` probes from `origin`, `spacing` apart.
    pub fn with_dims(origin: Vec3, spacing: f32, dims: UVec3) -> ProbeGrid {
        let n = (dims.x * dims.y * dims.z) as usize;
        ProbeGrid {
            origin,
            spacing,
            dims,
            sh: vec![[Vec3::ZERO; 9]; n],
            sun_visibility: vec![1.0; n],
            valid: vec![true; n],
            depth: vec![[[0.0; 2]; DEPTH_TEXELS]; n],
            offset: vec![Vec3::ZERO; n],
        }
    }

    pub fn len(&self) -> usize {
        self.sh.len()
    }

    pub fn is_empty(&self) -> bool {
        self.sh.is_empty()
    }

    fn index(&self, c: UVec3) -> usize {
        ((c.z * self.dims.y + c.y) * self.dims.x + c.x) as usize
    }

    pub fn position(&self, i: usize) -> Vec3 {
        let i = i as u32;
        let c = UVec3::new(
            i % self.dims.x,
            (i / self.dims.x) % self.dims.y,
            i / (self.dims.x * self.dims.y),
        );
        self.origin + c.as_vec3() * self.spacing
    }

    pub fn positions(&self) -> Vec<Vec3> {
        (0..self.len()).map(|i| self.position(i)).collect()
    }

    /// Stores the baked rays: convolves the SH, marks buried probes, and
    /// fills those from valid neighbours.
    pub fn fill(&mut self, raw: &[RawProbe]) {
        for (i, r) in raw.iter().enumerate().take(self.len()) {
            self.sh[i] = std::array::from_fn(|k| r.radiance[k] * BAND[k]);
            self.sun_visibility[i] = r.sun_visibility;
            // Buried (many back faces) or wedged in a crack (most directions
            // closed within a tenth of the spacing, e.g. the gap between two
            // floor planks): left out of lookups.
            let tight = 0.1 * self.spacing;
            let closed = r
                .depth
                .iter()
                .filter(|d| d[0] > 0.0 && d[0] < tight)
                .count();
            self.valid[i] = r.backface <= BACKFACE_LIMIT && closed * 2 <= DEPTH_TEXELS;
            self.depth[i] = r.depth;
        }
        // Flood valid values into invalid probes (6-neighbourhood), so a
        // query surrounded by buried probes still gets plausible light.
        let mut known = self.valid.clone();
        for _ in 0..self.dims.max_element() {
            let mut changed = false;
            let snapshot = known.clone();
            for z in 0..self.dims.z {
                for y in 0..self.dims.y {
                    for x in 0..self.dims.x {
                        let c = UVec3::new(x, y, z);
                        let i = self.index(c);
                        if snapshot[i] {
                            continue;
                        }
                        let mut sum = [Vec3::ZERO; 9];
                        let (mut vis, mut n) = (0.0, 0.0);
                        for d in [
                            [-1i32, 0, 0],
                            [1, 0, 0],
                            [0, -1, 0],
                            [0, 1, 0],
                            [0, 0, -1],
                            [0, 0, 1],
                        ] {
                            let q = c.as_ivec3() + glam::IVec3::from(d);
                            if q.min_element() < 0
                                || q.x >= self.dims.x as i32
                                || q.y >= self.dims.y as i32
                                || q.z >= self.dims.z as i32
                            {
                                continue;
                            }
                            let j = self.index(q.as_uvec3());
                            if snapshot[j] {
                                for k in 0..9 {
                                    sum[k] += self.sh[j][k];
                                }
                                vis += self.sun_visibility[j];
                                n += 1.0;
                            }
                        }
                        if n > 0.0 {
                            self.sh[i] = sum.map(|s| s / n);
                            self.sun_visibility[i] = vis / n;
                            known[i] = true;
                            changed = true;
                        }
                    }
                }
            }
            if !changed {
                break;
            }
        }
    }

    /// Trilinear blend of the 8 surrounding probes; buried probes weigh
    /// 1/50 of valid ones. Outside the grid the nearest edge is used.
    pub fn sample(&self, p: Vec3) -> ProbeSample {
        if self.is_empty() {
            return ProbeSample {
                sh: [Vec3::ZERO; 9],
                sun_visibility: 1.0,
            };
        }
        let max = (self.dims - UVec3::ONE).as_vec3();
        let g = ((p - self.origin) / self.spacing).clamp(Vec3::ZERO, max);
        let base = g.floor().min((max - 1.0).max(Vec3::ZERO));
        let f = (g - base).clamp(Vec3::ZERO, Vec3::ONE);
        let base = base.as_uvec3();
        let mut sh = [Vec3::ZERO; 9];
        let (mut vis, mut total) = (0.0, 0.0);
        for corner in 0..8u32 {
            let o = UVec3::new(corner & 1, (corner >> 1) & 1, (corner >> 2) & 1);
            let c = (base + o).min(self.dims - UVec3::ONE);
            let w3 = Vec3::select(o.as_vec3().cmpeq(Vec3::ONE), f, Vec3::ONE - f);
            let i = self.index(c);
            let w = w3.x * w3.y * w3.z * if self.valid[i] { 1.0 } else { 0.02 };
            if w <= 0.0 {
                continue;
            }
            for k in 0..9 {
                sh[k] += self.sh[i][k] * w;
            }
            vis += self.sun_visibility[i] * w;
            total += w;
        }
        if total <= 0.0 {
            return ProbeSample {
                sh: self.sh[self.index(base)],
                sun_visibility: self.sun_visibility[self.index(base)],
            };
        }
        ProbeSample {
            sh: sh.map(|s| s / total),
            sun_visibility: vis / total,
        }
    }
}

/// Fibonacci-sphere direction `i` of `n`, rotated by `rot`.
pub fn sphere_direction(i: u32, n: u32, rot: glam::Quat) -> Vec3 {
    let golden = 2.399_963_2f32;
    let z = 1.0 - (2.0 * i as f32 + 1.0) / n as f32;
    let r = (1.0 - z * z).max(0.0).sqrt();
    let phi = golden * i as f32;
    rot * Vec3::new(r * phi.cos(), z, r * phi.sin())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn constant_radiance_gives_pi_times_radiance() {
        // Radiance 1 everywhere: SH projection then convolution must give
        // irradiance pi on any surface.
        let n = 4096;
        let mut radiance = [Vec3::ZERO; 9];
        for i in 0..n {
            let d = sphere_direction(i, n, glam::Quat::IDENTITY);
            for (c, b) in radiance.iter_mut().zip(pbr::env::sh_basis(d)) {
                *c += Vec3::ONE * b * (4.0 * std::f32::consts::PI / n as f32);
            }
        }
        let mut grid = ProbeGrid::new(Vec3::ZERO, Vec3::ONE, 1.0, 100);
        let raw = vec![
            RawProbe {
                radiance,
                sun_visibility: 1.0,
                backface: 0.0,
                depth: [[0.0; 2]; DEPTH_TEXELS]
            };
            grid.len()
        ];
        grid.fill(&raw);
        let e = grid
            .sample(Vec3::splat(0.3))
            .irradiance(Vec3::new(0.0, 0.6, 0.8));
        assert!((e.x - std::f32::consts::PI).abs() < 0.01, "{e}");
    }

    #[test]
    fn interpolates_and_skips_buried_probes() {
        let mut grid = ProbeGrid::new(Vec3::ZERO, Vec3::new(1.0, 0.0, 0.0), 1.0, 100);
        assert_eq!(grid.dims, UVec3::new(2, 1, 1));
        let mut a = RawProbe::default();
        a.radiance[0] = Vec3::ONE;
        let mut b = RawProbe::default();
        b.radiance[0] = Vec3::splat(3.0);
        grid.fill(&[a, b]);
        let mid = grid.sample(Vec3::new(0.5, 0.0, 0.0)).sh[0].x / BAND[0];
        assert!((mid - 2.0).abs() < 1e-4);
        b.backface = 0.9;
        grid.fill(&[a, b]);
        let mid = grid.sample(Vec3::new(0.5, 0.0, 0.0)).sh[0].x / BAND[0];
        assert!(mid < 1.1, "buried probe ignored: {mid}");
    }

    #[test]
    fn octahedral_texels_round_trip() {
        for k in 0..DEPTH_TEXELS {
            assert_eq!(oct_texel(oct_texel_direction(k)), k);
        }
    }

    #[test]
    fn grid_respects_the_probe_limit() {
        let grid = ProbeGrid::new(Vec3::splat(-50.0), Vec3::splat(50.0), 0.5, 10_000);
        assert!(grid.len() <= 10_000);
        assert!(grid.spacing > 0.5);
    }
}
