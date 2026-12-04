//! The baked irradiance volume of the feature props on the GPU (the bake
//! itself is `crate::gi_bake`), read by `screen_gi_apply.wgsl`
//! (`gi_volume_irradiance`; the deferred renderer's compute passes append
//! the same lookup), and what the quality settings become while it lights
//! the props (`fx::GiMode`).
//!
//! Three resources (group 3 bindings 5, 6, 7 of the mesh pipelines, sampled
//! with binding 8):
//! - header (`array<vec4<u32>>`, [`HEADER`] words): word 0 x = number of
//!   grids (0: no volume, at most three, finest first: room, street,
//!   coarse); grid `g` at `1 + 3g`: origin xyz and spacing (f32 bits), dims
//!   xyz and the global index of its first probe, then its first z slice in
//!   the texture.
//! - `gi_volume_sh`: an RGBA16F 3D texture of all grids stacked along z,
//!   eight slabs along y ([`SLABS`]; slab k holds texel y `k * slab + y`):
//!   slabs 0..7 the probe's L2 irradiance SH (9 convolved coefficients,
//!   c0.rgb, c1.rgb, ... four values a slab, already in display units:
//!   irradiance / pi x pre-exposure), slab 7 the probe's offset from its
//!   grid point (in spacings, relocated out of geometry) and 1 when it is
//!   not inside geometry. A probe inside geometry carries the mean SH of
//!   the valid probes around it ([`filled_sh`]), so the hardware trilinear
//!   fetch never reads a buried probe's dark light.
//! - `gi_volume_vis`: an RG16F 2D atlas of every probe's 8 x 8 octahedral
//!   visibility map (`bake::probes::oct_encode`; mean and mean square ray
//!   length), [`ATLAS_TILES`] probes a row, read bilinear.
//!
//! The lookup (DDGI weights: trilinear, a wrap-around backface term, a
//! Chebyshev test against the visibility map) computes the eight corner
//! weights from the small meta texel and one bilinear visibility fetch per
//! corner, then fetches the SH once, hardware trilinear, at the position
//! whose trilinear weights have the same per-axis sums. That is the exact
//! weighted blend whenever the weights split by axis (a wall, a floor or
//! a room corner cutting the cell along the grid), and close otherwise; no
//! per-corner SH loads, no local arrays.
//!
//! Child module of `render`.

use wgpu::util::DeviceExt;

/// Header words (vec4<u32>): the count, then three per grid (at most three).
pub const HEADER: usize = 1 + 3 * 3;
/// Slabs along y of the SH texture: 7 of SH (27 values + 1 unused), 1 meta.
pub const SLABS: u32 = 8;
/// Visibility tiles (probes) per atlas row.
pub const ATLAS_TILES: u32 = 1024;

/// The volume as the GPU reads it (see the module docs).
pub struct VolumeGpu {
    pub header: wgpu::Buffer,
    pub sh: wgpu::TextureView,
    pub vis: wgpu::TextureView,
}

/// The packed volume before upload.
pub struct Packed {
    pub header: Vec<[u32; 4]>,
    /// Size of the SH texture (x, y, z) and its RGBA16F texels, x fastest.
    pub sh_size: [u32; 3],
    pub sh: Vec<[u16; 4]>,
    /// Size of the visibility atlas and its RG16F texels, x fastest.
    pub vis_size: [u32; 2],
    pub vis: Vec<[u16; 2]>,
}

fn half(v: f32) -> u16 {
    pbr::env::f16_bits(if v.is_finite() { v.clamp(-60000.0, 60000.0) } else { 0.0 })
}

/// The SH a probe carries in the texture (and the CPU lookup). Valid
/// probes: the bake's Monte Carlo noise (14-27 % from probe to probe in a
/// lamp-lit room: probe-sized blotches on a ceiling lit only from below)
/// filtered over the 3 x 3 x 3 probes around, a separable tent of (0.75, 1,
/// 0.75) per axis (as many samples as about 25 probes), counting only valid
/// neighbours that it and they see each other (their visibility maps reach
/// past the gap), so no light crosses a wall, slab or plank. Probes inside
/// geometry: the plain mean of the valid neighbours (zero when none is), so
/// the hardware trilinear fetch never reads a buried probe's dark light.
pub fn filled_sh(g: &bake::ProbeGrid, c: glam::IVec3) -> [glam::Vec3; 9] {
    use glam::Vec3;
    let index = |c: glam::IVec3| ((c.z as u32 * g.dims.y + c.y as u32) * g.dims.x + c.x as u32) as usize;
    let i = index(c);
    let valid = g.valid[i];
    let position = |k: usize, c: glam::IVec3| g.origin + c.as_vec3() * g.spacing + g.offset.get(k).copied().unwrap_or(Vec3::ZERO);
    // Mean ray length of probe `k` towards `dir` (texel lookup); visibility
    // maps that were never baked count as open.
    let reach = |k: usize, dir: Vec3| -> f32 {
        match g.depth.get(k) {
            Some(d) if d.iter().any(|m| m[0] > 0.0) => d[bake::probes::oct_texel(dir)][0],
            _ => f32::MAX,
        }
    };
    // Measurements only: `VRM_GI_NO_DENOISE=1` keeps each valid probe's own SH.
    if valid && std::env::var_os("VRM_GI_NO_DENOISE").is_some_and(|v| v == "1") {
        return g.sh[i];
    }
    let here = position(i, c);
    let mut sum = [Vec3::ZERO; 9];
    let mut n = 0.0f32;
    let dims = g.dims.as_ivec3();
    for dz in -1..=1i32 {
        for dy in -1..=1i32 {
            for dx in -1..=1i32 {
                let q = c + glam::IVec3::new(dx, dy, dz);
                if q.min_element() < 0 || q.x >= dims.x || q.y >= dims.y || q.z >= dims.z {
                    continue;
                }
                let j = index(q);
                if !g.valid[j] {
                    continue;
                }
                let w = if valid {
                    if j != i {
                        let d = position(j, q) - here;
                        let len = d.length();
                        if len > 1e-4 && (reach(i, d / len) < 0.9 * len || reach(j, -d / len) < 0.9 * len) {
                            continue;
                        }
                    }
                    [dx, dy, dz].iter().map(|&o| if o == 0 { 1.0 } else { 0.75 }).product::<f32>()
                } else {
                    1.0
                };
                for k in 0..9 {
                    sum[k] += g.sh[j][k] * w;
                }
                n += w;
            }
        }
    }
    if n > 0.0 {
        sum.map(|v| v / n)
    } else {
        sum
    }
}

/// The grids that fit the texture limits (3D 2048, 2D 8192 per side), finest
/// first, at most three.
fn usable(grids: &[bake::ProbeGrid]) -> &[bake::ProbeGrid] {
    let mut n = 0;
    let (mut max_y, mut z, mut probes) = (0u32, 0u32, 0usize);
    for g in grids.iter().take(3) {
        let (y, nz, p) = (max_y.max(g.dims.y), z + g.dims.z, probes + g.len());
        if g.dims.x > 2048 || y * SLABS > 2048 || nz > 2048 || p.div_ceil(ATLAS_TILES as usize) * 8 > 8192 {
            break;
        }
        (max_y, z, probes) = (y, nz, p);
        n += 1;
    }
    &grids[..n]
}

/// The grids as the shader reads them; `scale` takes the bake's irradiance
/// to display irradiance / pi.
pub fn pack(grids: &[bake::ProbeGrid], scale: f32) -> Packed {
    let grids = usable(grids);
    let mut header = vec![[0u32; 4]; HEADER];
    header[0] = [grids.len() as u32, 0, 0, 0];
    let size_x = grids.iter().map(|g| g.dims.x).max().unwrap_or(1).max(1);
    let slab = grids.iter().map(|g| g.dims.y).max().unwrap_or(1).max(1);
    let size_z = grids.iter().map(|g| g.dims.z).sum::<u32>().max(1);
    let sh_size = [size_x, slab * SLABS, size_z];
    let mut sh = vec![[0u16; 4]; (sh_size[0] * sh_size[1] * sh_size[2]) as usize];
    let total: usize = grids.iter().map(|g| g.len()).sum();
    let rows = total.div_ceil(ATLAS_TILES as usize).max(1) as u32;
    let vis_size = [ATLAS_TILES.min(total.max(1) as u32) * 8, rows * 8];
    let mut vis = vec![[0u16; 2]; (vis_size[0] * vis_size[1]) as usize];
    let (mut z0, mut first) = (0u32, 0u32);
    for (g, grid) in grids.iter().enumerate() {
        let o = grid.origin;
        let h = 1 + 3 * g;
        header[h] = [o.x.to_bits(), o.y.to_bits(), o.z.to_bits(), grid.spacing.to_bits()];
        header[h + 1] = [grid.dims.x, grid.dims.y, grid.dims.z, first];
        header[h + 2] = [z0, 0, 0, 0];
        for i in 0..grid.len() {
            let c = glam::UVec3::new(i as u32 % grid.dims.x, (i as u32 / grid.dims.x) % grid.dims.y, i as u32 / (grid.dims.x * grid.dims.y));
            let coeffs = filled_sh(grid, c.as_ivec3());
            let mut values = [0.0f32; 28];
            for (k, v) in coeffs.iter().enumerate() {
                let v = *v * scale;
                values[3 * k..3 * k + 3].copy_from_slice(&v.to_array());
            }
            let texel = |slab_k: u32| (((z0 + c.z) * sh_size[1] + slab_k * slab + c.y) * sh_size[0] + c.x) as usize;
            for k in 0..7u32 {
                let v = &values[4 * k as usize..4 * k as usize + 4];
                sh[texel(k)] = [half(v[0]), half(v[1]), half(v[2]), half(v[3])];
            }
            let offset = grid.offset.get(i).copied().unwrap_or(glam::Vec3::ZERO) / grid.spacing.max(1e-6);
            sh[texel(7)] = [half(offset.x), half(offset.y), half(offset.z), half(if grid.valid[i] { 1.0 } else { 0.0 })];
            let d = grid.depth.get(i).copied().unwrap_or([[0.0; 2]; bake::probes::DEPTH_TEXELS]);
            let p = first + i as u32;
            let (tx, ty) = ((p % ATLAS_TILES) * 8, (p / ATLAS_TILES) * 8);
            for (k, m) in d.iter().enumerate() {
                let (x, y) = (tx + (k % 8) as u32, ty + (k / 8) as u32);
                vis[(y * vis_size[0] + x) as usize] = [half(m[0]), half(m[1])];
            }
        }
        z0 += grid.dims.z;
        first += grid.len() as u32;
    }
    Packed { header, sh_size, sh, vis_size, vis }
}

/// Uploads a packed volume.
pub(super) fn upload(device: &wgpu::Device, queue: &wgpu::Queue, packed: &Packed) -> VolumeGpu {
    let header = device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
        label: Some("gi volume"),
        contents: bytemuck::cast_slice(&packed.header),
        usage: wgpu::BufferUsages::STORAGE,
    });
    let texture = |label, size: wgpu::Extent3d, dimension, format, bytes: &[u8]| {
        device
            .create_texture_with_data(
                queue,
                &wgpu::TextureDescriptor { label: Some(label), size, mip_level_count: 1, sample_count: 1, dimension, format, usage: wgpu::TextureUsages::TEXTURE_BINDING, view_formats: &[] },
                wgpu::util::TextureDataOrder::LayerMajor,
                bytes,
            )
            .create_view(&Default::default())
    };
    let [x, y, z] = packed.sh_size;
    let sh = texture(
        "gi volume sh",
        wgpu::Extent3d { width: x, height: y, depth_or_array_layers: z },
        wgpu::TextureDimension::D3,
        wgpu::TextureFormat::Rgba16Float,
        bytemuck::cast_slice(&packed.sh),
    );
    let vis = texture(
        "gi volume visibility",
        wgpu::Extent3d { width: packed.vis_size[0], height: packed.vis_size[1], depth_or_array_layers: 1 },
        wgpu::TextureDimension::D2,
        wgpu::TextureFormat::Rg16Float,
        bytemuck::cast_slice(&packed.vis),
    );
    VolumeGpu { header, sh, vis }
}

/// A volume with no grids (the shader then adds nothing).
pub(super) fn empty(device: &wgpu::Device, queue: &wgpu::Queue) -> VolumeGpu {
    upload(device, queue, &pack(&[], 1.0))
}

/// The shader's lookup (`gi_volume_irradiance` in screen_gi_apply.wgsl) on
/// the CPU, for tests: irradiance (light units) at `p` facing `n`, seen
/// from `eye` (the view bias; `None`: along the normal only). Keep the two
/// in step (the GPU's texture filtering and f16 storage aside).
pub fn lookup(grids: &[bake::ProbeGrid], p: glam::Vec3, n: glam::Vec3, eye: Option<glam::Vec3>) -> glam::Vec3 {
    lookup_tuned(grids, p, n, eye, &Tuning::default())
}

/// The lookup's weights, for comparing ways of computing them (tests):
/// the default is what the shader does.
#[derive(Clone, Copy, Debug)]
pub struct Tuning {
    /// The Chebyshev visibility test against each probe's depth map.
    pub visibility: bool,
    /// Power of the Chebyshev term.
    pub cheb_power: i32,
    /// Weights below 0.2 crushed (w³ × 25).
    pub crush: bool,
    /// The backface (wrap) term.
    pub backface: bool,
    /// Surface bias in probe spacings, and its normal / view split.
    pub bias: f32,
    pub bias_normal: f32,
    /// Variance floor (× spacing²) of the Chebyshev test.
    pub variance_floor: f32,
}

impl Default for Tuning {
    fn default() -> Self {
        // Measured on the streamer room against its lightmap
        // (tests/gi_volume_quality.rs, 2026-12-02): the old weights (power 3,
        // crushed below 0.2, variance floor 0.0004, bias 0.3 mostly towards
        // the eye) jumped between neighbouring samples 4x more (blocky 0.060,
        // 12 % of pairs; crosses and diamonds on a blind, a baseboard) for a
        // little less light through walls. The 8 x 8 depth maps are too coarse
        // for a hard test; this soft one keeps most of the leak protection.
        Tuning { visibility: true, cheb_power: 1, crush: false, backface: true, bias: 0.5, bias_normal: 0.5, variance_floor: 0.1 }
    }
}

pub fn lookup_tuned(grids: &[bake::ProbeGrid], p: glam::Vec3, n: glam::Vec3, eye: Option<glam::Vec3>, tune: &Tuning) -> glam::Vec3 {
    use glam::{IVec3, Vec3};
    let grids = usable(grids);
    let grid = |g: &bake::ProbeGrid| -> Vec3 {
        let spacing = g.spacing.max(1e-3);
        let last = (g.dims.as_ivec3() - IVec3::ONE).max(IVec3::ZERO);
        let v = eye.map(|e| e - p).filter(|t| t.length_squared() > 1e-8).map_or(n, |t| t.normalize());
        let biased = p + (n * tune.bias_normal + v * (1.0 - tune.bias_normal)) * (tune.bias * spacing);
        let g_pos = ((biased - g.origin) / spacing).clamp(Vec3::ZERO, last.as_vec3());
        let base = g_pos.floor().as_ivec3().clamp(IVec3::ZERO, (last - IVec3::ONE).max(IVec3::ZERO));
        let f = (g_pos - base.as_vec3()).clamp(Vec3::ZERO, Vec3::ONE);
        let (mut total, mut seen, mut axis) = (0.0f32, 0.0f32, Vec3::ZERO);
        for corner in 0..8 {
            let o = IVec3::new(corner & 1, (corner >> 1) & 1, (corner >> 2) & 1);
            let c = (base + o).min(last);
            let i = ((c.z * g.dims.y as i32 + c.y) * g.dims.x as i32 + c.x) as usize;
            if !g.valid[i] {
                continue;
            }
            let tri = Vec3::select(o.as_vec3().cmpeq(Vec3::ONE), f, Vec3::ONE - f);
            let trilinear = tri.x * tri.y * tri.z;
            let probe = g.origin + c.as_vec3() * spacing + g.offset.get(i).copied().unwrap_or(Vec3::ZERO);
            let towards = probe - p;
            let mut w = 1.0f32;
            if tune.backface && towards.length() > 1e-4 {
                let back = (towards.normalize().dot(n) + 1.0) * 0.5;
                w = back * back + 0.2;
            }
            let away = biased - probe;
            let dist = away.length();
            if tune.visibility && dist > 1e-4 {
                let dir = away / dist;
                let t = ((bake::probes::oct_encode(dir) * 0.5 + 0.5) * bake::probes::OCT as f32 - 0.5).clamp(glam::Vec2::ZERO, glam::Vec2::splat(7.0));
                let t0 = t.floor();
                let ft = t - t0;
                let mut m = glam::Vec2::ZERO;
                for k in 0..4 {
                    let (dx, dy) = (k & 1, k >> 1);
                    let x = ((t0.x as usize) + dx).min(7);
                    let y = ((t0.y as usize) + dy).min(7);
                    let wb = if dx == 1 { ft.x } else { 1.0 - ft.x } * if dy == 1 { ft.y } else { 1.0 - ft.y };
                    m += glam::Vec2::from(g.depth[i][y * 8 + x]) * wb;
                }
                if dist > m.x {
                    let variance = (m.y - m.x * m.x).abs().max(tune.variance_floor * spacing * spacing);
                    let over = dist - m.x;
                    let cheb = variance / (variance + over * over);
                    w *= cheb.powi(tune.cheb_power).max(0.0);
                }
            }
            w = w.max(1e-6);
            if tune.crush && w < 0.2 {
                w *= w * w * 25.0;
            }
            seen = seen.max(w);
            w *= trilinear;
            if w > 1e-7 {
                total += w;
                axis += o.as_vec3() * w;
            }
        }
        if total <= 0.0 {
            return Vec3::ZERO;
        }
        // One trilinear fetch at the position with the same per-axis sums.
        let u = Vec3::select(last.cmpeq(IVec3::ZERO), Vec3::ZERO, axis / total);
        let mut sh = [Vec3::ZERO; 9];
        for corner in 0..8 {
            let o = IVec3::new(corner & 1, (corner >> 1) & 1, (corner >> 2) & 1);
            let tri = Vec3::select(o.as_vec3().cmpeq(Vec3::ONE), u, Vec3::ONE - u);
            let t = tri.x * tri.y * tri.z;
            if t <= 0.0 {
                continue;
            }
            let c = filled_sh(g, (base + o).min(last));
            for k in 0..9 {
                sh[k] += c[k] * t;
            }
        }
        bake::ProbeSample { sh, sun_visibility: 1.0 }.irradiance(n) * (seen / 0.01).clamp(0.0, 1.0)
    };
    let count = grids.len();
    let share = |g: &bake::ProbeGrid| {
        let local = (p - g.origin) / g.spacing.max(1e-3);
        let d = g.dims.as_vec3() - Vec3::ONE;
        local.min_element().min((d - local).min_element()).clamp(0.0, 1.0)
    };
    let (mut e, mut left) = (Vec3::ZERO, 1.0f32);
    for (k, g) in grids.iter().enumerate() {
        let s = if k + 1 == count { 1.0 } else { share(g) };
        let take = left * s;
        if take > 0.0 {
            e += grid(g) * take;
        }
        left -= take;
        if left <= 0.0 {
            break;
        }
    }
    e
}

impl super::Gpu {
    /// Puts in a baked volume (`crate::gi_bake`), or takes it out. The
    /// volume is in the bake's light units (the sun is 1).
    pub fn set_gi_volume(&mut self, grids: Option<&[bake::ProbeGrid]>) {
        let volume = grids.filter(|g| !g.is_empty()).map(|grids| {
            // Irradiance E (sun = 1) to display irradiance / pi.
            upload(&self.device, &self.queue, &pack(grids, pbr::pre_exposure(1.0) / std::f32::consts::PI))
        });
        let (device, queue) = (self.device.clone(), self.queue.clone());
        self.screen_gi.set_volume(&device, &queue, volume);
    }

    /// A baked volume is in.
    pub fn gi_volume_ready(&self) -> bool {
        self.screen_gi.volume_ready
    }

    /// The sun's colour this frame (golden hour over a city), which the
    /// bake lights with.
    pub fn gi_sun_color(&self) -> glam::Vec3 {
        self.sun_color
    }

    /// The quality settings while the baked volume lights the props: no
    /// per-frame bounced light (ray-traced or screen space), and no
    /// ray-traced reflections unless asked for. `None` when the volume is
    /// not in use (real time, or no bake yet).
    pub(super) fn gi_volume_post(&self, post: &fx::Settings) -> Option<fx::Settings> {
        if !post.gi_mode.baked() || !self.screen_gi.volume_ready {
            return None;
        }
        let mut baked = post.clone();
        baked.rt_gi = false;
        baked.gi = false;
        baked.rt_reflections = post.rt_reflections && post.gi_mode == fx::settings::GiMode::BakedRtReflections;
        Some(baked)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use glam::{IVec3, UVec3, Vec3};

    #[test]
    fn packs_header_probes_and_visibility() {
        let mut fine = bake::ProbeGrid::with_dims(Vec3::new(-1.0, 0.0, 2.0), 0.15, UVec3::new(2, 1, 1));
        fine.sh[1][0] = Vec3::new(1.0, 2.0, 3.0);
        fine.sh[1][3] = Vec3::new(-0.5, 0.25, 0.0);
        fine.valid[0] = false;
        fine.depth[1][0] = [0.3, 0.09];
        fine.depth[1][9] = [0.5, 0.25];
        fine.offset[1] = Vec3::new(0.015, -0.03, 0.0);
        let coarse = bake::ProbeGrid::with_dims(Vec3::ZERO, 2.0, UVec3::new(1, 1, 1));
        let packed = pack(&[fine, coarse], 2.0);
        let h = &packed.header;
        assert_eq!(h.len(), HEADER);
        assert_eq!(h[0][0], 2);
        assert_eq!(f32::from_bits(h[1][3]), 0.15);
        assert_eq!(h[2], [2, 1, 1, 0]);
        assert_eq!(h[3][0], 0);
        assert_eq!(h[5], [1, 1, 1, 2], "coarse: dims, first probe 2");
        assert_eq!(h[6][0], 1, "coarse: z slice 1");
        assert_eq!(packed.sh_size, [2, 8, 2]);
        let f = |v: u16| bake::bake::half_to_f32(v);
        let at = |x: u32, y: u32, z: u32| packed.sh[((z * 8 + y) * 2 + x) as usize];
        // Probe 1: c0 = (2, 4, 6), c1.x in slab 0's w; c3 = (-1, 0.5, 0) at values 9..12 (slab 2).
        let s0 = at(1, 0, 0);
        assert_eq!((f(s0[0]), f(s0[1]), f(s0[2])), (2.0, 4.0, 6.0));
        let s2 = at(1, 2, 0);
        assert_eq!((f(s2[1]), f(s2[2])), (-1.0, 0.5));
        // Meta slab 7: probe 0 buried (filled from probe 1), probe 1 valid with its offset.
        assert_eq!(f(at(0, 7, 0)[3]), 0.0, "buried probe flagged");
        assert_eq!(f(at(0, 0, 0)[0]), 2.0, "buried probe carries its neighbour's SH");
        let m = at(1, 7, 0);
        assert_eq!(f(m[3]), 1.0);
        assert!((f(m[0]) - 0.1).abs() < 1e-3 && (f(m[1]) + 0.2).abs() < 1e-3);
        // Visibility: probe 1's tile starts at x 8; texel 9 is (1, 1) of it.
        assert_eq!(packed.vis_size, [24, 8]);
        let v = |x: u32, y: u32| packed.vis[(y * 24 + x) as usize];
        assert!((f(v(8, 0)[0]) - 0.3).abs() < 1e-3 && (f(v(8, 0)[1]) - 0.09).abs() < 1e-4);
        assert!((f(v(9, 1)[0]) - 0.5).abs() < 1e-3);
    }

    #[test]
    fn filled_sh_skips_buried_neighbours() {
        let mut g = bake::ProbeGrid::with_dims(Vec3::ZERO, 1.0, UVec3::new(3, 1, 1));
        g.valid[1] = false;
        g.sh[0][0] = Vec3::splat(1.0);
        g.sh[1][0] = Vec3::splat(-9.0);
        g.sh[2][0] = Vec3::splat(3.0);
        assert_eq!(filled_sh(&g, IVec3::new(1, 0, 0))[0], Vec3::splat(2.0));
        assert_eq!(filled_sh(&g, IVec3::new(0, 0, 0))[0], Vec3::splat(1.0));
    }

    /// In open space (no geometry, every probe valid) the lookup is the
    /// plain trilinear blend of the probes' irradiance.
    #[test]
    fn open_space_is_trilinear() {
        let mut g = bake::ProbeGrid::with_dims(Vec3::ZERO, 1.0, UVec3::new(2, 2, 2));
        for i in 0..8 {
            g.sh[i][0] = Vec3::splat(i as f32 + 1.0);
            g.depth[i] = [[100.0, 10000.0]; bake::probes::DEPTH_TEXELS];
        }
        let p = Vec3::new(0.25, 0.5, 0.75);
        let e = lookup(std::slice::from_ref(&g), p, Vec3::Y, None);
        assert!(e.x > 0.0);
        // Probe values grow along +x by 1, +y by 2, +z by 4: the blend is monotone in z.
        let e2 = lookup(std::slice::from_ref(&g), p + Vec3::Z * 0.1, Vec3::Y, None);
        assert!(e2.x > e.x);
    }
}

/// Diagnostics on a window's volume file (`GI_FILE`): the baked light on the
/// ceiling's underside (`GI_CEILING` m, facing down, seen from the fixed
/// camera at 0, 1.2, 6) as a picture (`GI_OUT`, PGM) and its blotchiness
/// (std of a band-pass, % of the mean). No GPU.
#[cfg(test)]
mod scan {
    use glam::{IVec3, Vec3};

    fn grids() -> Option<Vec<bake::ProbeGrid>> {
        let path = std::env::var("GI_FILE").ok()?;
        let bytes = std::fs::read(&path).unwrap();
        let key = u64::from_le_bytes(bytes[8..16].try_into().unwrap());
        bake::cache::decode_volume(&bytes, key)
    }

    #[test]
    #[ignore]
    fn ceiling_column() {
        let Some(grids) = grids() else { return };
        let g = &grids[0];
        eprintln!("fine: origin {} spacing {} dims {}", g.origin, g.spacing, g.dims);
        for (x, z) in [(0.0f32, 1.0f32), (-2.0, 0.5), (2.5, 2.0)] {
            let c = ((Vec3::new(x, 0.0, z) - g.origin) / g.spacing).round().as_ivec3();
            for y in 0..g.dims.y as i32 {
                let q = IVec3::new(c.x, y, c.z);
                let i = ((q.z as u32 * g.dims.y + q.y as u32) * g.dims.x + q.x as u32) as usize;
                let up = g.depth[i][bake::probes::oct_texel(Vec3::Y)][0];
                let p = g.position(i);
                if p.y > 1.8 {
                    eprintln!("({x},{z}) probe y {:.3} valid {} offset {:.3} up-depth {:.3} -> {:.3}", p.y, g.valid[i], g.offset[i], up, p.y + g.offset[i].y + up);
                }
            }
        }
    }

    /// Probe-to-probe noise of each layer: irradiance facing down along a row.
    #[test]
    #[ignore]
    fn layer_noise() {
        let Some(grids) = grids() else { return };
        let g = &grids[0];
        let z = ((1.0 - g.origin.z) / g.spacing).round() as u32;
        for y in 10..g.dims.y {
            let (mut vals, mut valid) = (Vec::new(), 0);
            for x in 8..g.dims.x - 8 {
                let i = ((z * g.dims.y + y) * g.dims.x + x) as usize;
                if g.valid[i] {
                    valid += 1;
                    vals.push(bake::ProbeSample { sh: g.sh[i], sun_visibility: 1.0 }.irradiance(Vec3::NEG_Y).x);
                }
            }
            if vals.len() < 3 {
                continue;
            }
            let mean = vals.iter().sum::<f32>() / vals.len() as f32;
            let diff = vals.windows(2).map(|w| (w[1] - w[0]).abs()).sum::<f32>() / (vals.len() - 1) as f32;
            eprintln!("layer y {:.3}: valid {valid}, mean down {mean:.4}, mean neighbour step {:.1} %, row {:?}", g.origin.y + y as f32 * g.spacing, diff / mean * 100.0, &vals[..8.min(vals.len())].iter().map(|v| (v * 1000.0).round() / 1000.0).collect::<Vec<_>>());
        }
    }

    /// The wall under the ceiling's edge facing the camera (`GI_WALL_Z`):
    /// x -5..5, y 2..3.3, as a picture (`GI_OUT`), and where it is.
    #[test]
    #[ignore]
    fn wall_scan() {
        let Some(grids) = grids() else { return };
        let g = &grids[0];
        for y in [2.5f32, 2.9, 2.98] {
            let c = ((Vec3::new(0.0, y, 1.0) - g.origin) / g.spacing).round().as_uvec3();
            let i = ((c.z * g.dims.y + c.y) * g.dims.x + c.x) as usize;
            eprintln!("probe {} valid {}: -z depth {:.3}", g.position(i), g.valid[i], g.depth[i][bake::probes::oct_texel(Vec3::NEG_Z)][0]);
        }
        let z: f32 = std::env::var("GI_WALL_Z").ok().and_then(|v| v.parse().ok()).unwrap_or(-1.3);
        let eye = Some(Vec3::new(0.0, 1.2, 6.0));
        let (w, h, step) = (500usize, 65usize, 0.02f32);
        let mut img = vec![0.0f32; w * h];
        for j in 0..h {
            for i in 0..w {
                let p = Vec3::new(-5.0 + i as f32 * step, 3.3 - j as f32 * step, z);
                img[j * w + i] = super::lookup(&grids, p, Vec3::Z, eye).dot(Vec3::new(0.2126, 0.7152, 0.0722));
            }
        }
        let mean = img.iter().sum::<f32>() / img.len() as f32;
        if let Ok(out) = std::env::var("GI_OUT") {
            let mut bytes = format!("P5 {w} {h} 255
").into_bytes();
            bytes.extend(img.iter().map(|v| ((v / (2.0 * mean)).clamp(0.0, 1.0).powf(1.0 / 2.2) * 255.0) as u8));
            std::fs::write(out, bytes).unwrap();
        }
    }

    #[test]
    #[ignore]
    fn ceiling_scan() {
        let Some(grids) = grids() else { return };
        let y: f32 = std::env::var("GI_CEILING").ok().and_then(|v| v.parse().ok()).unwrap_or(3.0);
        let eye = Some(Vec3::new(0.0, 1.2, 6.0));
        let (w, h, step) = (500usize, 250usize, 0.02f32);
        let mut img = vec![0.0f32; w * h];
        for j in 0..h {
            for i in 0..w {
                let p = Vec3::new(-5.0 + i as f32 * step, y, -1.4 + j as f32 * step);
                img[j * w + i] = super::lookup(&grids, p, Vec3::NEG_Y, eye).dot(Vec3::new(0.2126, 0.7152, 0.0722));
            }
        }
        let blur = |src: &[f32], r: i32| -> Vec<f32> {
            let mut a = vec![0.0f32; w * h];
            let mut b = vec![0.0f32; w * h];
            for j in 0..h {
                for i in 0..w {
                    let (mut s, mut n) = (0.0, 0.0);
                    for d in -r..=r {
                        let x = i as i32 + d;
                        if x >= 0 && x < w as i32 {
                            s += src[j * w + x as usize];
                            n += 1.0;
                        }
                    }
                    a[j * w + i] = s / n;
                }
            }
            for j in 0..h {
                for i in 0..w {
                    let (mut s, mut n) = (0.0, 0.0);
                    for d in -r..=r {
                        let y = j as i32 + d;
                        if y >= 0 && y < h as i32 {
                            s += a[y as usize * w + i];
                            n += 1.0;
                        }
                    }
                    b[j * w + i] = s / n;
                }
            }
            b
        };
        let (fine, coarse) = (blur(&img, 1), blur(&img, 15));
        let mean = img.iter().sum::<f32>() / img.len() as f32;
        // Inside the ceiling, clear of its edges and the round lamp: left and right.
        for (name, x0, x1) in [("left", 30usize, 200usize), ("right", 310, 470)] {
            let (mut m, mut v, mut n) = (0.0f32, 0.0f32, 0.0f32);
            for j in 20..180 {
                for i in x0..x1 {
                    let k = j * w + i;
                    let band = fine[k] - coarse[k];
                    m += img[k];
                    v += band * band;
                    n += 1.0;
                }
            }
            eprintln!("ceiling y {y} {name}: mean {:.4}, band std {:.2} % of mean", m / n, (v / n).sqrt() / (m / n) * 100.0);
        }
        if let Ok(out) = std::env::var("GI_OUT") {
            let mut bytes = format!("P5 {w} {h} 255\n").into_bytes();
            bytes.extend(img.iter().map(|v| ((v / (2.0 * mean)).clamp(0.0, 1.0).powf(1.0 / 2.2) * 255.0) as u8));
            std::fs::write(out, bytes).unwrap();
        }
    }
}
