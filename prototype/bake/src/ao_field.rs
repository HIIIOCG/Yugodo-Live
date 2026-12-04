//! Baked ambient occlusion by world position: no lightmap UVs.
//!
//! The scenes change every session (generated props, merged and rebuilt
//! when a feature changes), so the bake must not depend on how a mesh is
//! split, merged or unwrapped. It stores occlusion where the surfaces *are*:
//!
//! - a sparse grid of `cell`-sized cells (2 cm by default) in bricks of
//!   `BRICK`³ cells; only bricks within reach of a triangle exist;
//! - per cell, six values, one per facing direction (±x, ±y, ±z): the
//!   occlusion of the nearest surface point that faces that way (the
//!   triangle's normal within ~70° of the axis). The two sides of a thin wall,
//!   the floor and the wall at a corner, a table top and its underside keep
//!   apart;
//! - each value is traced at that surface point: `rays` cosine-weighted rays
//!   around the surface normal, an occluder at distance t counting fully up
//!   to 0.385 `radius` and not at all from `radius` (the same definition as
//!   the real-time AO and the reference, yugodo tests/ao_reference.rs);
//! - looked up with the shaded point's position and normal: per direction
//!   weighted by the normal's component², trilinear over the cells that
//!   hold a value.
//!
//! Occlusion reaches only `radius`, so a change (a prop moved, added, toggled)
//! changes only the cells within `radius` of it: [`AoField::rebuild_near`]
//! re-traces just those bricks.

use glam::Vec3;

use crate::bvh::Bvh;

/// Cells per brick edge.
pub const BRICK: u32 = 4;
const BRICK_CELLS: usize = (BRICK * BRICK * BRICK) as usize;
/// Facing directions: +x, -x, +y, -y, +z, -z.
const AXES: [Vec3; 6] = [
    Vec3::X,
    Vec3::NEG_X,
    Vec3::Y,
    Vec3::NEG_Y,
    Vec3::Z,
    Vec3::NEG_Z,
];
/// A triangle serves a direction when its normal is within ~70° of it.
const FACING: f32 = 0.34;
/// No value stored for this direction.
const EMPTY: u8 = 0;
/// Cells a stored surface may lie from its cell centre (see `near`).
const REACH: f32 = 1.75;

#[derive(Clone, Copy, Debug)]
pub struct AoSettings {
    /// Cell edge in metres.
    pub cell: f32,
    /// Occlusion reach in metres.
    pub radius: f32,
    /// Rays per value.
    pub rays: u32,
    /// Threads to trace on (0: all cores; a window baking in the background
    /// leaves some for itself).
    pub threads: usize,
}

impl Default for AoSettings {
    fn default() -> Self {
        AoSettings {
            cell: 0.02,
            radius: 0.6,
            rays: 256,
            threads: 0,
        }
    }
}

/// A world-space scene's triangles for [`AoField::build`] (the palette
/// already places them): positions, shading normals, and per triangle the
/// alpha factor, cutoff (< 0: opaque) and alpha texture; blended parts that
/// do not write depth are left out (glass: light passes).
pub struct SceneTriangles {
    pub positions: Vec<[f32; 3]>,
    pub normals: Vec<Vec3>,
    pub two_sided: Vec<bool>,
    uv: Vec<[f32; 2]>,
    cut: Vec<(f32, f32, usize)>,
    alpha: Vec<(u32, u32, Vec<u8>)>,
}

impl SceneTriangles {
    pub fn new(scene: &scene::Scene) -> SceneTriangles {
        let mut out = SceneTriangles {
            positions: Vec::new(),
            normals: Vec::new(),
            two_sided: Vec::new(),
            uv: Vec::new(),
            cut: Vec::new(),
            alpha: Vec::new(),
        };
        let mut decoded: std::collections::HashMap<usize, usize> = Default::default();
        for draw in &scene.draws {
            let Some(m) = scene.materials.get(draw.material) else {
                continue;
            };
            let cutoff = match m.alpha_mode {
                scene::AlphaMode::Opaque => -1.0,
                scene::AlphaMode::Mask => m.alpha_cutoff,
                scene::AlphaMode::Blend => continue,
            };
            let mut tex = usize::MAX;
            if cutoff >= 0.0
                && let Some(t) = &m.base_tex
                && let Some(image) = scene.textures.get(t.texture).and_then(|t| t.image)
            {
                tex = *decoded.entry(image).or_insert_with(|| {
                    match image::load_from_memory(&scene.images[image].bytes) {
                        Ok(img) => {
                            let img = img.thumbnail(512, 512).to_rgba8();
                            let (w, h) = img.dimensions();
                            out.alpha.push((w, h, img.pixels().map(|p| p[3]).collect()));
                            out.alpha.len() - 1
                        }
                        Err(_) => usize::MAX,
                    }
                });
            }
            let Some(stream) = scene.streams.get(draw.stream) else {
                continue;
            };
            for tri in draw.indices.chunks_exact(3) {
                for &i in tri {
                    let v = &stream.vertices[i as usize];
                    let m4 = scene.palette[draw.joint_offset as usize + v.joints[0] as usize];
                    out.positions
                        .push(m4.transform_point3(Vec3::from_array(v.position)).to_array());
                    out.normals.push(
                        (glam::Mat3::from_mat4(m4).inverse().transpose()
                            * Vec3::from_array(v.normal))
                        .normalize_or_zero(),
                    );
                    out.uv.push(v.uv);
                }
                out.cut.push((m.base_color[3], cutoff, tex));
                out.two_sided.push(m.double_sided);
            }
        }
        out
    }

    /// Light passes this triangle at barycentrics (u, v) (a cut-out texel).
    pub fn see_through(&self, tri: usize, u: f32, v: f32) -> bool {
        let (factor, cutoff, tex) = self.cut[tri];
        if cutoff < 0.0 {
            return false;
        }
        let mut alpha = factor;
        if let Some((w, h, a)) = self.alpha.get(tex) {
            let uv = glam::Vec2::from(self.uv[3 * tri]) * (1.0 - u - v)
                + glam::Vec2::from(self.uv[3 * tri + 1]) * u
                + glam::Vec2::from(self.uv[3 * tri + 2]) * v;
            let x = (((uv.x - uv.x.floor()) * *w as f32) as u32).min(w - 1);
            let y = (((uv.y - uv.y.floor()) * *h as f32) as u32).min(h - 1);
            alpha *= a[(y * w + x) as usize] as f32 / 255.0;
        }
        alpha < cutoff
    }

    pub fn occluders(&self) -> Occluders<'_, impl Fn(usize, f32, f32) -> bool + Sync + '_> {
        Occluders {
            positions: &self.positions,
            normals: &self.normals,
            two_sided: &self.two_sided,
            see_through: move |t, u, v| self.see_through(t, u, v),
        }
    }
}

/// The triangles an AO field is traced against: three positions per
/// triangle, and which triangles light passes through at a hit (alpha
/// cut-outs: triangle, barycentrics of vertices 1 and 2).
pub struct Occluders<'a, F: Fn(usize, f32, f32) -> bool + Sync> {
    pub positions: &'a [[f32; 3]],
    /// Per corner (three per triangle), may be empty: the shading normal at
    /// the surface point (else the triangle's own).
    pub normals: &'a [Vec3],
    /// Per triangle, may be empty (all one-sided): its back is a surface
    /// too (double-sided leaves, cloth). A closed solid's faces are one-sided:
    /// the back of a monitor's front is inside its case, all dark, and once
    /// beaded the case's back with that darkness.
    pub two_sided: &'a [bool],
    pub see_through: F,
}

#[derive(Clone)]
pub struct AoField {
    pub settings: AoSettings,
    /// Corner of brick (0, 0, 0).
    pub origin: Vec3,
    /// Bricks along x, y, z.
    pub dims: [u32; 3],
    /// Per brick: its slot in `values`, or `u32::MAX` when it has none.
    pub index: Vec<u32>,
    /// Per slot, `BRICK_CELLS` cells of six values: 0 none, else 1..=255 for
    /// visibility 0..1.
    pub values: Vec<[u8; 6]>,
    /// Per cell and direction, where that surface lies along the direction,
    /// from the cell centre: -127..127 for -REACH..REACH cells. The lookup
    /// counts a cell only where its surface is the one at the shaded point
    /// (a monitor's front and back, a foot plate and the floor beside it,
    /// a rug and the floor keep apart within one cell).
    pub offsets: Vec<[i8; 6]>,
}

fn closest_on_triangle(p: Vec3, a: Vec3, b: Vec3, c: Vec3) -> (Vec3, f32, f32) {
    // Ericson, Real-Time Collision Detection 5.1.5; returns the point and the
    // barycentrics of b and c.
    let ab = b - a;
    let ac = c - a;
    let ap = p - a;
    let d1 = ab.dot(ap);
    let d2 = ac.dot(ap);
    if d1 <= 0.0 && d2 <= 0.0 {
        return (a, 0.0, 0.0);
    }
    let bp = p - b;
    let d3 = ab.dot(bp);
    let d4 = ac.dot(bp);
    if d3 >= 0.0 && d4 <= d3 {
        return (b, 1.0, 0.0);
    }
    let vc = d1 * d4 - d3 * d2;
    if vc <= 0.0 && d1 >= 0.0 && d3 <= 0.0 {
        let v = d1 / (d1 - d3);
        return (a + ab * v, v, 0.0);
    }
    let cp = p - c;
    let d5 = ab.dot(cp);
    let d6 = ac.dot(cp);
    if d6 >= 0.0 && d5 <= d6 {
        return (c, 0.0, 1.0);
    }
    let vb = d5 * d2 - d1 * d6;
    if vb <= 0.0 && d2 >= 0.0 && d6 <= 0.0 {
        let w = d2 / (d2 - d6);
        return (a + ac * w, 0.0, w);
    }
    let va = d3 * d6 - d5 * d4;
    if va <= 0.0 && (d4 - d3) >= 0.0 && (d5 - d6) >= 0.0 {
        let w = (d4 - d3) / ((d4 - d3) + (d5 - d6));
        return (b + (c - b) * w, 1.0 - w, w);
    }
    let denom = 1.0 / (va + vb + vc);
    let v = vb * denom;
    let w = vc * denom;
    (a + ab * v + ac * w, v, w)
}

fn hash(mut x: u32) -> u32 {
    x ^= x >> 16;
    x = x.wrapping_mul(0x7feb_352d);
    x ^= x >> 15;
    x = x.wrapping_mul(0x846c_a68b);
    x ^ (x >> 16)
}

/// Visibility at `p` (normal `n`, geometric normal `ng`): the cosine-weighted
/// share of rays not stopped within `radius`, with the falloff above; and
/// the share of rays stopped within 1 cm (near 1: the point is shut inside a
/// closed shape, not a surface anyone sees).
fn trace_visibility<F: Fn(usize, f32, f32) -> bool + Sync>(
    bvh: &Bvh,
    occ: &Occluders<F>,
    p: Vec3,
    n: Vec3,
    ng: Vec3,
    s: &AoSettings,
    seed: u32,
) -> (f32, f32) {
    let origin = p + ng * 1e-3;
    let up = if n.y.abs() < 0.9 { Vec3::Y } else { Vec3::X };
    let tx = up.cross(n).normalize();
    let ty = n.cross(tx);
    let side = (s.rays as f32).sqrt().ceil() as u32;
    let rows = s.rays.div_ceil(side);
    let mut occluded = 0.0;
    let mut shut = 0u32;
    let (mut hits, mut backs) = (0u32, 0u32);
    for r in 0..s.rays {
        let j1 = hash(seed ^ (2 * r + 1)) as f32 / u32::MAX as f32;
        let j2 = hash(seed ^ (2 * r + 2)) as f32 / u32::MAX as f32;
        let u1 = ((r % side) as f32 + j1) / side as f32;
        let u2 = ((r / side) as f32 + j2) / rows as f32;
        let radial = u1.sqrt();
        let phi = std::f32::consts::TAU * u2;
        let d = (tx * (radial * phi.cos())
            + ty * (radial * phi.sin())
            + n * (1.0 - u1).max(0.0).sqrt())
        .normalize();
        if d.dot(ng) <= 0.0 {
            occluded += 1.0;
            continue;
        }
        // Closest opaque hit, stepping through cut-out texels.
        let mut start = 0.0;
        for _ in 0..32 {
            let Some(hit) = bvh.closest(origin + d * start, d, s.radius - start) else {
                break;
            };
            let t = start + hit.t;
            if (occ.see_through)(hit.triangle as usize, hit.u, hit.v) {
                start = t + 1e-4;
                continue;
            }
            occluded += ((s.radius - t) / (0.615 * s.radius)).clamp(0.0, 1.0);
            if t < 0.01 {
                shut += 1;
            }
            // From outside, rays meet faces from the front; from inside a
            // solid (a wall's thickness, a monitor's case) from the back.
            let tri = hit.triangle as usize;
            let [a, b, c] = [0, 1, 2].map(|k| Vec3::from_array(occ.positions[3 * tri + k]));
            hits += 1;
            if (b - a).cross(c - a).dot(d) > 0.0 {
                backs += 1;
            }
            break;
        }
    }
    // Shut in: most rays stop within 1 cm, or a quarter of them hit and
    // most of those from behind.
    let inside = shut as f32 > 0.8 * s.rays as f32 || (hits as f32 >= 0.25 * s.rays as f32 && backs as f32 > 0.6 * hits as f32);
    (1.0 - occluded / s.rays as f32, if inside { 1.0 } else { 0.0 })
}

impl AoField {
    fn brick_of(&self, cell: [i64; 3]) -> Option<usize> {
        let b = BRICK as i64;
        let (bx, by, bz) = (
            cell[0].div_euclid(b),
            cell[1].div_euclid(b),
            cell[2].div_euclid(b),
        );
        if bx < 0
            || by < 0
            || bz < 0
            || bx >= self.dims[0] as i64
            || by >= self.dims[1] as i64
            || bz >= self.dims[2] as i64
        {
            return None;
        }
        Some(
            ((bz as u64 * self.dims[1] as u64 + by as u64) * self.dims[0] as u64 + bx as u64)
                as usize,
        )
    }

    /// A cell's value and surface offset (cells) for one direction.
    fn value(&self, cell: [i64; 3], axis: usize) -> (u8, f32) {
        let Some(brick) = self.brick_of(cell) else {
            return (EMPTY, 0.0);
        };
        let slot = self.index[brick];
        if slot == u32::MAX {
            return (EMPTY, 0.0);
        }
        let b = BRICK as i64;
        let local = ((cell[2].rem_euclid(b) * b + cell[1].rem_euclid(b)) * b
            + cell[0].rem_euclid(b)) as usize;
        let i = slot as usize * BRICK_CELLS + local;
        (
            self.values[i][axis],
            self.offsets[i][axis] as f32 / 127.0 * REACH,
        )
    }

    /// Visibility of a surface at `p` facing `n` (None: no baked surface
    /// near; use the real-time term).
    pub fn lookup(&self, p: Vec3, n: Vec3) -> Option<f32> {
        let c = self.settings.cell;
        let g = (p - self.origin) / c - Vec3::splat(0.5);
        let base = g.floor();
        let f = g - base;
        let base = [base.x as i64, base.y as i64, base.z as i64];
        let mut sum = 0.0;
        let mut total = 0.0;
        for (axis, dir) in AXES.iter().enumerate() {
            let w = n.dot(*dir).max(0.0);
            let w = w * w;
            if w < 1e-3 {
                continue;
            }
            let mut v = 0.0;
            let mut vw = 0.0;
            for k in 0..8 {
                let o = [k & 1, (k >> 1) & 1, (k >> 2) & 1];
                let tw = [0, 1, 2]
                    .iter()
                    .map(|&i| if o[i] == 1 { f[i] } else { 1.0 - f[i] })
                    .product::<f32>();
                let at = [
                    base[0] + o[0] as i64,
                    base[1] + o[1] as i64,
                    base[2] + o[2] as i64,
                ];
                let (raw, offset) = self.value(at, axis);
                if raw == EMPTY || tw <= 0.0 {
                    continue;
                }
                // Its surface against the shaded point, along the direction
                // (cells): full weight within a quarter cell, none past one.
                let centre = Vec3::new(at[0] as f32, at[1] as f32, at[2] as f32) + 0.5;
                let here = ((p - self.origin) / c - centre).dot(*dir);
                let plane = (1.0 - ((here - offset).abs() - 0.25).max(0.0) / 0.75).max(0.0);
                let tw = tw * plane;
                if tw > 0.0 {
                    v += (raw - 1) as f32 / 254.0 * tw;
                    vw += tw;
                }
            }
            if vw > 1e-4 {
                sum += w * v / vw;
                total += w;
            }
        }
        (total > 0.05).then(|| sum / total)
    }

    /// Bakes the field over `bounds` (only bricks near a triangle).
    pub fn build<F: Fn(usize, f32, f32) -> bool + Sync>(
        occ: &Occluders<F>,
        bounds: (Vec3, Vec3),
        settings: AoSettings,
    ) -> AoField {
        let bvh = Bvh::build(occ.positions);
        let brick_edge = settings.cell * BRICK as f32;
        let size = (bounds.1 - bounds.0).max(Vec3::splat(brick_edge));
        let dims = [0, 1, 2].map(|i| (size[i] / brick_edge).ceil() as u32);
        let mut field = AoField {
            settings,
            origin: bounds.0,
            dims,
            index: vec![u32::MAX; dims.iter().map(|&d| d as usize).product()],
            values: Vec::new(),
            offsets: Vec::new(),
        };
        let all: Vec<usize> = (0..field.index.len()).collect();
        field.trace_bricks(&bvh, occ, &all);
        field
    }

    /// Re-traces only the bricks within `radius` of `changed` (a moved,
    /// added or removed prop's bounds, before and after), against the new
    /// occluders.
    pub fn rebuild_near<F: Fn(usize, f32, f32) -> bool + Sync>(
        &mut self,
        occ: &Occluders<F>,
        changed: &[(Vec3, Vec3)],
    ) {
        let bvh = Bvh::build(occ.positions);
        let brick_edge = self.settings.cell * BRICK as f32;
        let reach = self.settings.radius + brick_edge;
        let mut bricks = Vec::new();
        for (lo, hi) in changed {
            let a = ((*lo - Vec3::splat(reach) - self.origin) / brick_edge).floor();
            let b = ((*hi + Vec3::splat(reach) - self.origin) / brick_edge).floor();
            for z in a.z.max(0.0) as u32..=(b.z.max(0.0) as u32).min(self.dims[2].saturating_sub(1))
            {
                for y in
                    a.y.max(0.0) as u32..=(b.y.max(0.0) as u32).min(self.dims[1].saturating_sub(1))
                {
                    for x in a.x.max(0.0) as u32
                        ..=(b.x.max(0.0) as u32).min(self.dims[0].saturating_sub(1))
                    {
                        bricks.push(((z * self.dims[1] + y) * self.dims[0] + x) as usize);
                    }
                }
            }
        }
        bricks.sort_unstable();
        bricks.dedup();
        self.trace_bricks(&bvh, occ, &bricks);
    }

    /// Finds, per brick in `bricks`, the triangles within reach, and traces
    /// its cells (in parallel).
    fn trace_bricks<F: Fn(usize, f32, f32) -> bool + Sync>(
        &mut self,
        bvh: &Bvh,
        occ: &Occluders<F>,
        bricks: &[usize],
    ) {
        let cell = self.settings.cell;
        let brick_edge = cell * BRICK as f32;
        // A surface point's eight trilinear cells lie within sqrt(3) cells.
        let near = REACH * cell;
        let wanted: std::collections::HashSet<usize> = bricks.iter().copied().collect();
        // Triangles per brick.
        let mut lists: std::collections::HashMap<usize, Vec<u32>> = Default::default();
        let tris = occ.positions.len() / 3;
        let half_diag = brick_edge * 0.5 * 3f32.sqrt();
        for t in 0..tris {
            let [a, b, c] = [0, 1, 2].map(|k| Vec3::from_array(occ.positions[3 * t + k]));
            if (b - a).cross(c - a).length_squared() < 1e-14 {
                continue;
            }
            let lo = a.min(b).min(c) - Vec3::splat(near);
            let hi = a.max(b).max(c) + Vec3::splat(near);
            let ia = ((lo - self.origin) / brick_edge).floor();
            let ib = ((hi - self.origin) / brick_edge).floor();
            if ib.x < 0.0
                || ib.y < 0.0
                || ib.z < 0.0
                || ia.x >= self.dims[0] as f32
                || ia.y >= self.dims[1] as f32
                || ia.z >= self.dims[2] as f32
            {
                continue;
            }
            for z in ia.z.max(0.0) as u32..=(ib.z as u32).min(self.dims[2] - 1) {
                for y in ia.y.max(0.0) as u32..=(ib.y as u32).min(self.dims[1] - 1) {
                    for x in ia.x.max(0.0) as u32..=(ib.x as u32).min(self.dims[0] - 1) {
                        let brick = ((z * self.dims[1] + y) * self.dims[0] + x) as usize;
                        if !wanted.contains(&brick) {
                            continue;
                        }
                        let centre = self.origin
                            + (Vec3::new(x as f32, y as f32, z as f32) + 0.5) * brick_edge;
                        let (q, ..) = closest_on_triangle(centre, a, b, c);
                        if q.distance(centre) <= half_diag + near {
                            lists.entry(brick).or_default().push(t as u32);
                        }
                    }
                }
            }
        }
        // Bricks that lost every triangle (a prop moved away) are emptied.
        for &brick in bricks {
            if !lists.contains_key(&brick) {
                self.index[brick] = u32::MAX;
            }
        }
        let jobs: Vec<(usize, Vec<u32>)> = lists.into_iter().collect();
        let cores = std::thread::available_parallelism()
            .map(|n| n.get())
            .unwrap_or(8);
        let threads = if self.settings.threads == 0 {
            cores
        } else {
            self.settings.threads.min(cores)
        };
        let next = std::sync::atomic::AtomicUsize::new(0);
        let origin = self.origin;
        let dims = self.dims;
        let settings = self.settings;
        let traced: Vec<(usize, Vec<([u8; 6], [i8; 6])>)> = std::thread::scope(|s| {
            let handles: Vec<_> = (0..threads)
                .map(|_| {
                    let (jobs, next) = (&jobs, &next);
                    s.spawn(move || {
                        let mut out = Vec::new();
                        loop {
                            let j = next.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                            let Some((brick, list)) = jobs.get(j) else {
                                break;
                            };
                            let bx = (*brick as u32) % dims[0];
                            let by = (*brick as u32 / dims[0]) % dims[1];
                            let bz = *brick as u32 / (dims[0] * dims[1]);
                            let mut cells = vec![([EMPTY; 6], [0i8; 6]); BRICK_CELLS];
                            for (local, (values, offsets)) in cells.iter_mut().enumerate() {
                                let l = local as u32;
                                let (cx, cy, cz) =
                                    (l % BRICK, (l / BRICK) % BRICK, l / (BRICK * BRICK));
                                let centre = origin
                                    + (Vec3::new(
                                        (bx * BRICK + cx) as f32,
                                        (by * BRICK + cy) as f32,
                                        (bz * BRICK + cz) as f32,
                                    ) + 0.5)
                                        * cell;
                                // The outermost surface point per direction
                                // (a triangle's back only when two-sided).
                                // Up to three candidates per direction,
                                // outermost first.
                                let mut best: [Vec<(f32, usize, Vec3, f32, f32, f32)>; 6] =
                                    Default::default();
                                for &t in list {
                                    let t = t as usize;
                                    let [a, b, c] = [0, 1, 2]
                                        .map(|k| Vec3::from_array(occ.positions[3 * t + k]));
                                    let (q, u, v) = closest_on_triangle(centre, a, b, c);
                                    if q.distance(centre) > near {
                                        continue;
                                    }
                                    let ng = (b - a).cross(c - a).normalize();
                                    for (axis, dir) in AXES.iter().enumerate() {
                                        let facing = ng.dot(*dir);
                                        if facing.abs() < FACING {
                                            continue;
                                        }
                                        let sign = facing.signum();
                                        if sign < 0.0
                                            && !occ.two_sided.get(t).copied().unwrap_or(false)
                                        {
                                            continue;
                                        }
                                        // The surface furthest out along the
                                        // direction wins, not the nearest:
                                        // where layers stack (a rug on the
                                        // floor, planks over a base) the
                                        // hidden one below is not what is
                                        // seen (it is buried, all dark).
                                        // (Preferring the nearest among
                                        // nearly equal ones, within 2 mm,
                                        // let a layer just below win again:
                                        // 0.05 -> 0.06 error.)
                                        let out = q.dot(*dir);
                                        let list = &mut best[axis];
                                        let at = list
                                            .iter()
                                            .position(|b| out > b.0 + 1e-4)
                                            .unwrap_or(list.len());
                                        if at < 3 {
                                            list.insert(at, (out, t, q, u, v, sign));
                                            list.truncate(3);
                                        }
                                    }
                                }
                                for (axis, found) in best.iter().enumerate() {
                                    // A candidate shut inside a closed shape
                                    // (the back of a two-sided face inside a
                                    // monitor's case: all black) gives way to
                                    // the next.
                                    for &(_, t, q, u, v, sign) in found {
                                        let [a, b, c] = [0, 1, 2]
                                            .map(|k| Vec3::from_array(occ.positions[3 * t + k]));
                                        let ng = (b - a).cross(c - a).normalize() * sign;
                                        let mut n = ng;
                                        if occ.normals.len() == occ.positions.len() {
                                            let s = (occ.normals[3 * t] * (1.0 - u - v)
                                                + occ.normals[3 * t + 1] * u
                                                + occ.normals[3 * t + 2] * v)
                                                .normalize_or_zero();
                                            let s = if s.dot(ng) < 0.0 { -s } else { s };
                                            if s != Vec3::ZERO {
                                                n = s;
                                            }
                                        }
                                        let seed = hash(
                                            (*brick as u32).wrapping_mul(2_654_435_761)
                                                ^ hash(local as u32 * 6 + axis as u32),
                                        );
                                        let (vis, shut) =
                                            trace_visibility(bvh, occ, q, n, ng, &settings, seed);
                                        if shut > 0.8 {
                                            continue;
                                        }
                                        values[axis] =
                                            1 + (vis.clamp(0.0, 1.0) * 254.0).round() as u8;
                                        let along = (q - centre).dot(AXES[axis]) / cell;
                                        offsets[axis] =
                                            (along / REACH * 127.0).round().clamp(-127.0, 127.0)
                                                as i8;
                                        break;
                                    }
                                }
                            }
                            out.push((*brick, cells));
                        }
                        out
                    })
                })
                .collect();
            handles
                .into_iter()
                .flat_map(|h| h.join().unwrap())
                .collect()
        });
        for (brick, cells) in traced {
            let values: Vec<[u8; 6]> = cells.iter().map(|c| c.0).collect();
            let offsets: Vec<[i8; 6]> = cells.iter().map(|c| c.1).collect();
            let slot = match self.index[brick] {
                u32::MAX => {
                    let slot = (self.values.len() / BRICK_CELLS) as u32;
                    self.values.extend_from_slice(&values);
                    self.offsets.extend_from_slice(&offsets);
                    self.index[brick] = slot;
                    continue;
                }
                slot => slot as usize,
            };
            self.values[slot * BRICK_CELLS..(slot + 1) * BRICK_CELLS].copy_from_slice(&values);
            self.offsets[slot * BRICK_CELLS..(slot + 1) * BRICK_CELLS].copy_from_slice(&offsets);
        }
    }

    /// What [`AoField::lookup`] sees at `p` facing `n`, per direction: the
    /// eight cells' value (visibility, or "-" for none), surface offset and
    /// weight. For tracking down a wrong-looking spot.
    pub fn explain(&self, p: Vec3, n: Vec3) -> String {
        let c = self.settings.cell;
        let g = (p - self.origin) / c - Vec3::splat(0.5);
        let base = g.floor();
        let f = g - base;
        let mut out = String::new();
        for (axis, dir) in AXES.iter().enumerate() {
            let w = n.dot(*dir).max(0.0).powi(2);
            if w < 1e-3 {
                continue;
            }
            out += &format!("axis {axis} w {w:.2}:");
            for k in 0..8 {
                let o = [k & 1, (k >> 1) & 1, (k >> 2) & 1];
                let at = [
                    base.x as i64 + o[0] as i64,
                    base.y as i64 + o[1] as i64,
                    base.z as i64 + o[2] as i64,
                ];
                let tw = [0, 1, 2]
                    .iter()
                    .map(|&i| if o[i] == 1 { f[i] } else { 1.0 - f[i] })
                    .product::<f32>();
                let (raw, offset) = self.value(at, axis);
                let here = (g - Vec3::new(at[0] as f32, at[1] as f32, at[2] as f32)).dot(*dir);
                if raw == EMPTY {
                    out += &format!(" [- tw {tw:.2}]");
                } else {
                    out += &format!(
                        " [{:.2} off {offset:+.2} here {here:+.2} tw {tw:.2}]",
                        (raw - 1) as f32 / 254.0
                    );
                }
            }
            out += "\n";
        }
        out
    }

    /// Bricks holding values.
    pub fn bricks(&self) -> usize {
        self.values.len() / BRICK_CELLS
    }

    /// The field as bytes (a cache file): magic, settings, origin, dims,
    /// index, values, offsets; little-endian.
    pub fn to_bytes(&self) -> Vec<u8> {
        let mut out = Vec::with_capacity(64 + self.index.len() * 4 + self.values.len() * 12);
        out.extend_from_slice(b"AOF1");
        for v in [
            self.settings.cell,
            self.settings.radius,
            self.origin.x,
            self.origin.y,
            self.origin.z,
        ] {
            out.extend_from_slice(&v.to_le_bytes());
        }
        for v in [
            self.settings.rays,
            self.dims[0],
            self.dims[1],
            self.dims[2],
            self.index.len() as u32,
            self.values.len() as u32,
        ] {
            out.extend_from_slice(&v.to_le_bytes());
        }
        for v in &self.index {
            out.extend_from_slice(&v.to_le_bytes());
        }
        for v in &self.values {
            out.extend_from_slice(v);
        }
        for v in &self.offsets {
            out.extend(v.iter().map(|&b| b as u8));
        }
        out
    }

    /// Reads [`AoField::to_bytes`]; None when it is not one.
    pub fn from_bytes(bytes: &[u8]) -> Option<AoField> {
        if bytes.get(0..4)? != b"AOF1" {
            return None;
        }
        let mut at = 4;
        let mut word = || {
            let w = u32::from_le_bytes(bytes.get(at..at + 4)?.try_into().ok()?);
            at += 4;
            Some(w)
        };
        let f: Vec<f32> = (0..5)
            .map(|_| word().map(f32::from_bits))
            .collect::<Option<_>>()?;
        let u: Vec<u32> = (0..6).map(|_| word()).collect::<Option<_>>()?;
        let (index_len, cells) = (u[4] as usize, u[5] as usize);
        let index: Vec<u32> = (0..index_len).map(|_| word()).collect::<Option<_>>()?;
        let values_at = 4 + 11 * 4 + index_len * 4;
        let values_bytes = bytes.get(values_at..values_at + cells * 6)?;
        let offsets_bytes = bytes.get(values_at + cells * 6..values_at + cells * 12)?;
        let dims = [u[1], u[2], u[3]];
        if index_len != dims.iter().map(|&d| d as usize).product::<usize>()
            || cells % BRICK_CELLS != 0
        {
            return None;
        }
        Some(AoField {
            settings: AoSettings {
                cell: f[0],
                radius: f[1],
                rays: u[0],
                threads: 0,
            },
            origin: Vec3::new(f[2], f[3], f[4]),
            dims,
            index,
            values: values_bytes
                .chunks_exact(6)
                .map(|c| c.try_into().unwrap())
                .collect(),
            offsets: offsets_bytes
                .chunks_exact(6)
                .map(|c| {
                    c.iter()
                        .map(|&b| b as i8)
                        .collect::<Vec<_>>()
                        .try_into()
                        .unwrap()
                })
                .collect(),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A floor with a box standing on it: open floor far from the box is
    /// open, the floor right at the box's foot is occluded, the box's top
    /// is open, and a lookup between cells is smooth.
    #[test]
    fn floor_and_box() {
        let mut p: Vec<[f32; 3]> = Vec::new();
        let mut quad = |a: Vec3, b: Vec3, c: Vec3, d: Vec3| {
            for v in [a, b, c, a, c, d] {
                p.push(v.to_array());
            }
        };
        // Floor (facing +y), 4 x 4 m.
        quad(
            Vec3::new(-2.0, 0.0, -2.0),
            Vec3::new(-2.0, 0.0, 2.0),
            Vec3::new(2.0, 0.0, 2.0),
            Vec3::new(2.0, 0.0, -2.0),
        );
        // A 0.4 m cube on it: top and four sides (outward).
        let (l, h) = (-0.2f32, 0.2f32);
        quad(
            Vec3::new(l, 0.4, l),
            Vec3::new(l, 0.4, h),
            Vec3::new(h, 0.4, h),
            Vec3::new(h, 0.4, l),
        );
        quad(
            Vec3::new(h, 0.0, l),
            Vec3::new(h, 0.4, l),
            Vec3::new(h, 0.4, h),
            Vec3::new(h, 0.0, h),
        );
        quad(
            Vec3::new(l, 0.0, h),
            Vec3::new(l, 0.4, h),
            Vec3::new(l, 0.4, l),
            Vec3::new(l, 0.0, l),
        );
        quad(
            Vec3::new(l, 0.0, h),
            Vec3::new(h, 0.0, h),
            Vec3::new(h, 0.4, h),
            Vec3::new(l, 0.4, h),
        );
        quad(
            Vec3::new(h, 0.0, l),
            Vec3::new(l, 0.0, l),
            Vec3::new(l, 0.4, l),
            Vec3::new(h, 0.4, l),
        );
        let occ = Occluders {
            positions: &p,
            normals: &[],
            two_sided: &[],
            see_through: |_, _, _| false,
        };
        let field = AoField::build(
            &occ,
            (Vec3::new(-1.0, -0.1, -1.0), Vec3::new(1.0, 0.6, 1.0)),
            AoSettings {
                rays: 128,
                ..Default::default()
            },
        );
        let far = field.lookup(Vec3::new(0.9, 0.0, 0.9), Vec3::Y).unwrap();
        let foot = field.lookup(Vec3::new(0.21, 0.0, 0.0), Vec3::Y).unwrap();
        let top = field.lookup(Vec3::new(0.0, 0.4, 0.0), Vec3::Y).unwrap();
        let side = field.lookup(Vec3::new(0.2, 0.01, 0.0), Vec3::X).unwrap();
        assert!(far > 0.98, "far {far}");
        assert!(foot < 0.7, "foot {foot}");
        assert!(top > 0.98, "top {top}");
        assert!(side < 0.8, "side foot {side}");
        // Between two cells: between their values.
        let a = field.lookup(Vec3::new(0.25, 0.0, 0.0), Vec3::Y).unwrap();
        let b = field.lookup(Vec3::new(0.27, 0.0, 0.0), Vec3::Y).unwrap();
        let m = field.lookup(Vec3::new(0.26, 0.0, 0.0), Vec3::Y).unwrap();
        assert!(m >= a.min(b) - 0.02 && m <= a.max(b) + 0.02, "{a} {m} {b}");
        // Moving the box away: only nearby bricks change, the old foot opens.
        // (1.6 m: beyond the 0.6 m reach of the old foot.)
        let moved: Vec<[f32; 3]> = p
            .iter()
            .enumerate()
            .map(|(i, v)| if i >= 6 { [v[0] + 1.6, v[1], v[2]] } else { *v })
            .collect();
        let mut field = field;
        let occ = Occluders {
            positions: &moved,
            normals: &[],
            two_sided: &[],
            see_through: |_, _, _| false,
        };
        field.rebuild_near(
            &occ,
            &[(Vec3::new(-0.2, 0.0, -0.2), Vec3::new(1.8, 0.4, 0.2))],
        );
        let old_foot = field.lookup(Vec3::new(0.21, 0.0, 0.0), Vec3::Y).unwrap();
        assert!(old_foot > 0.97, "old foot {old_foot}");
        // Through a cache file and back: the same lookups.
        let again = AoField::from_bytes(&field.to_bytes()).unwrap();
        assert_eq!(
            again.lookup(Vec3::new(0.61, 0.0, 0.0), Vec3::Y),
            field.lookup(Vec3::new(0.61, 0.0, 0.0), Vec3::Y)
        );
        assert!(AoField::from_bytes(b"nope").is_none());
    }
}
