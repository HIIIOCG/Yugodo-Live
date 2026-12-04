//! Where can a character stand? Pure CPU, no window or GPU.
//!
//! [`Collider::build`] copies the visible triangles of a [`Scene`] into world
//! space and buckets them in a uniform grid over X / Z. On top of it:
//! downward ground rays ([`Collider::ground_hits`]), capsule overlap tests
//! ([`Collider::capsule_overlaps`]) and the spawn search
//! ([`Collider::find_spawn`], [`Collider::find_spawns`]).

use crate::{AlphaMode, Scene};
use glam::{Vec2, Vec3};
use std::time::Instant;

/// Upright character volume: a vertical capsule standing on its lowest point.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Capsule {
    /// Total height, metres (feet to top of head).
    pub height: f32,
    /// Radius, metres.
    pub radius: f32,
}

impl Default for Capsule {
    /// A 1.7 m character with a 0.25 m radius.
    fn default() -> Self {
        Capsule { height: 1.7, radius: 0.25 }
    }
}

/// Search settings. `Default` suits a VTuber character in the four test scenes.
#[derive(Debug, Clone, PartialEq)]
pub struct SpawnOptions {
    /// Where to start (X, Z). `None`: use the scene's hints first, then the origin.
    pub preferred: Option<Vec2>,
    /// Floor height to prefer when a column has several floors (default 0).
    pub preferred_height: f32,
    /// Steepest floor accepted, degrees from horizontal (default 30).
    pub max_slope_deg: f32,
    /// Extra free space above the head (default 0.1 m).
    pub headroom: f32,
    /// The capsule starts this far above the floor, so the floor itself and
    /// small bumps (rugs, seams) do not count as overlap (default 0.05 m).
    pub skin: f32,
    /// How far the floor under the footprint may differ from the centre (default 0.1 m).
    pub max_step: f32,
    /// Stand on transparent (BLEND) surfaces such as water (default false).
    pub transparent_ground: bool,
    /// Distance between candidate spots in the spiral (default: the capsule radius, at least 0.2 m).
    pub search_step: Option<f32>,
    /// How far from the start to search (default: the whole scene).
    pub search_radius: Option<f32>,
}

impl Default for SpawnOptions {
    fn default() -> Self {
        SpawnOptions {
            preferred: None,
            preferred_height: 0.0,
            max_slope_deg: 30.0,
            headroom: 0.1,
            skin: 0.05,
            max_step: 0.1,
            transparent_ground: false,
            search_step: None,
            search_radius: None,
        }
    }
}

/// How a spot was found.
#[derive(Debug, Clone, PartialEq)]
pub enum SpawnKind {
    /// At or near a hint in the scene: a Hubs spawn point, or a node named
    /// like `spawn` / `start` / `floor` / `ground` (the name is given).
    Hint(String),
    /// At or near the requested / default start point.
    Search,
    /// Nothing suitable: in front of the scene (+Z side, outside the bounds).
    Outside,
}

/// A place to stand.
#[derive(Debug, Clone, PartialEq)]
pub struct Spawn {
    /// Feet position (world, metres). Put the character's root here.
    pub position: Vec3,
    /// Floor height under the feet (equals `position.y`, except for `Outside`).
    pub ground_y: f32,
    /// Floor normal, pointing up.
    pub normal: Vec3,
    pub kind: SpawnKind,
    /// Spots tested before this one was accepted.
    pub tested: usize,
}

/// A surface found by a vertical ray.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct GroundHit {
    pub y: f32,
    /// Unit normal of the side the file says is the front (from the vertex
    /// normals, so double-sided materials still have a "top" and a "bottom").
    /// A floor has `normal.y > 0`; the underside of a box has `normal.y < 0`.
    pub normal: Vec3,
    /// The triangle's material is not transparent.
    pub opaque: bool,
}

/// Build and query statistics, for logs and the performance display.
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct ColliderStats {
    pub triangles: usize,
    pub cells: (usize, usize),
    pub cell_size: f32,
    /// Triangle references stored in the grid (a triangle may cover several cells).
    pub entries: usize,
    pub build_ms: f64,
}

/// Visible scene triangles in world space, bucketed in an X / Z grid.
pub struct Collider {
    /// World-space vertices, 3 per triangle.
    verts: Vec<Vec3>,
    /// Per triangle: material is BLEND.
    transparent: Vec<bool>,
    /// Per triangle: +1 when the vertex normals agree with the winding, -1 when not.
    facing: Vec<i8>,
    origin: Vec2,
    cell: f32,
    nx: usize,
    nz: usize,
    /// CSR layout: triangles of cell `c` are `tri_ids[starts[c]..starts[c + 1]]`.
    starts: Vec<u32>,
    tri_ids: Vec<u32>,
    pub bounds_min: Vec3,
    pub bounds_max: Vec3,
    hints: Vec<Hint>,
    floor_hints: Vec<Hint>,
    pub stats: ColliderStats,
}

const MAX_CELLS_PER_AXIS: usize = 512;
const TRIS_PER_CELL: f32 = 24.0;

impl Collider {
    /// Copy the visible draws into world space and build the grid.
    pub fn build(scene: &Scene) -> Collider {
        let t0 = Instant::now();
        let tri_count: usize = scene.draws.iter().map(|d| d.indices.len() / 3).sum();
        let mut verts = Vec::with_capacity(tri_count * 3);
        let mut transparent = Vec::with_capacity(tri_count);
        let mut facing = Vec::with_capacity(tri_count);
        for d in &scene.draws {
            let m = scene.palette[d.joint_offset as usize];
            let vs = &scene.streams[d.stream].vertices;
            let blend = scene.materials[d.material].alpha_mode == AlphaMode::Blend;
            // Transform each used vertex once per draw.
            let world: Vec<Vec3> = vs.iter().map(|v| m.transform_point3(Vec3::from(v.position))).collect();
            for t in d.indices.as_chunks::<3>().0 {
                let [a, b, c] = t.map(|i| world[i as usize]);
                verts.extend([a, b, c]);
                transparent.push(blend);
                let vn: Vec3 = t.iter().map(|&i| Vec3::from(vs[i as usize].normal)).sum();
                let geo = (b - a).cross(c - a);
                facing.push(if m.transform_vector3(vn).dot(geo) < 0.0 { -1 } else { 1 });
            }
        }
        let (bmin, bmax) = if verts.is_empty() {
            (Vec3::ZERO, Vec3::ZERO)
        } else {
            verts.iter().fold((Vec3::splat(f32::INFINITY), Vec3::splat(f32::NEG_INFINITY)), |(a, b), v| (a.min(*v), b.max(*v)))
        };
        let extent = Vec2::new(bmax.x - bmin.x, bmax.z - bmin.z).max(Vec2::splat(0.01));
        // About TRIS_PER_CELL triangles per cell, at most 512 x 512 cells, at least 5 cm.
        let n = transparent.len().max(1) as f32;
        let target_cells = (n / TRIS_PER_CELL).max(1.0);
        let cell = (extent.x * extent.y / target_cells).sqrt().max(0.05).max(extent.x.max(extent.y) / MAX_CELLS_PER_AXIS as f32);
        let nx = ((extent.x / cell).ceil() as usize).clamp(1, MAX_CELLS_PER_AXIS);
        let nz = ((extent.y / cell).ceil() as usize).clamp(1, MAX_CELLS_PER_AXIS);
        let origin = Vec2::new(bmin.x, bmin.z);
        let cell_range = |lo: f32, hi: f32, o: f32, count: usize| -> (usize, usize) {
            let a = (((lo - o) / cell).floor().max(0.0) as usize).min(count - 1);
            let b = (((hi - o) / cell).floor().max(0.0) as usize).min(count - 1);
            (a, b)
        };
        // Two passes: count, then fill.
        let mut counts = vec![0u32; nx * nz + 1];
        let tri_cells = |t: usize| {
            let (a, b, c) = (verts[t * 3], verts[t * 3 + 1], verts[t * 3 + 2]);
            let (x0, x1) = cell_range(a.x.min(b.x).min(c.x), a.x.max(b.x).max(c.x), origin.x, nx);
            let (z0, z1) = cell_range(a.z.min(b.z).min(c.z), a.z.max(b.z).max(c.z), origin.y, nz);
            (x0, x1, z0, z1)
        };
        let tris = transparent.len();
        for t in 0..tris {
            let (x0, x1, z0, z1) = tri_cells(t);
            for z in z0..=z1 {
                for x in x0..=x1 {
                    counts[z * nx + x] += 1;
                }
            }
        }
        let mut starts = vec![0u32; nx * nz + 1];
        for c in 0..nx * nz {
            starts[c + 1] = starts[c] + counts[c];
        }
        let mut fill = starts.clone();
        let mut tri_ids = vec![0u32; starts[nx * nz] as usize];
        for t in 0..tris {
            let (x0, x1, z0, z1) = tri_cells(t);
            for z in z0..=z1 {
                for x in x0..=x1 {
                    let c = z * nx + x;
                    tri_ids[fill[c] as usize] = t as u32;
                    fill[c] += 1;
                }
            }
        }
        let (hints, floor_hints) = scene_hints(scene);
        let stats = ColliderStats { triangles: tris, cells: (nx, nz), cell_size: cell, entries: tri_ids.len(), build_ms: t0.elapsed().as_secs_f64() * 1000.0 };
        Collider { verts, transparent, facing, origin, cell, nx, nz, starts, tri_ids, bounds_min: bmin, bounds_max: bmax, hints, floor_hints, stats }
    }

    fn cells(&self, lo: Vec2, hi: Vec2) -> impl Iterator<Item = usize> + '_ {
        let clamp = |v: f32, o: f32, n: usize| (((v - o) / self.cell).floor().max(0.0) as usize).min(n - 1);
        let outside = hi.x < self.origin.x || hi.y < self.origin.y || lo.x > self.bounds_max.x || lo.y > self.bounds_max.z;
        let (x0, x1) = (clamp(lo.x, self.origin.x, self.nx), clamp(hi.x, self.origin.x, self.nx));
        let (z0, z1) = (clamp(lo.y, self.origin.y, self.nz), clamp(hi.y, self.origin.y, self.nz));
        let nx = self.nx;
        (z0..=z1).flat_map(move |z| (x0..=x1).map(move |x| z * nx + x)).filter(move |_| !outside)
    }

    fn tris_in(&self, c: usize) -> &[u32] {
        &self.tri_ids[self.starts[c] as usize..self.starts[c + 1] as usize]
    }

    fn tri(&self, t: u32) -> [Vec3; 3] {
        let i = t as usize * 3;
        [self.verts[i], self.verts[i + 1], self.verts[i + 2]]
    }

    /// Every surface straight below / above the vertical line at (x, z),
    /// highest first.
    pub fn ground_hits(&self, x: f32, z: f32) -> Vec<GroundHit> {
        let p = Vec2::new(x, z);
        let mut hits = Vec::new();
        for c in self.cells(p, p) {
            for &t in self.tris_in(c) {
                let [a, b, cc] = self.tri(t);
                // Barycentric coordinates in the X / Z plane.
                let (v0, v1, v2) = (Vec2::new(b.x - a.x, b.z - a.z), Vec2::new(cc.x - a.x, cc.z - a.z), Vec2::new(x - a.x, z - a.z));
                let den = v0.x * v1.y - v1.x * v0.y;
                if den.abs() < 1e-12 {
                    continue; // vertical triangle
                }
                let v = (v2.x * v1.y - v1.x * v2.y) / den;
                let w = (v0.x * v2.y - v2.x * v0.y) / den;
                if v < -1e-6 || w < -1e-6 || v + w > 1.0 + 1e-6 {
                    continue;
                }
                let y = a.y + v * (b.y - a.y) + w * (cc.y - a.y);
                let n = (b - a).cross(cc - a).normalize_or_zero() * self.facing[t as usize] as f32;
                hits.push(GroundHit { y, normal: n, opaque: !self.transparent[t as usize] });
            }
        }
        hits.sort_by(|a, b| b.y.total_cmp(&a.y));
        hits.dedup_by(|a, b| (a.y - b.y).abs() < 1e-5 && a.normal.abs_diff_eq(b.normal, 1e-4));
        hits
    }

    /// The highest surface at or below `from_y` at (x, z).
    pub fn ground_below(&self, x: f32, z: f32, from_y: f32) -> Option<GroundHit> {
        self.ground_hits(x, z).into_iter().find(|h| h.y <= from_y + 1e-4)
    }

    /// The lowest surface above `from_y` at (x, z).
    pub fn ceiling_above(&self, x: f32, z: f32, from_y: f32) -> Option<GroundHit> {
        self.ground_hits(x, z).into_iter().rev().find(|h| h.y > from_y + 1e-4)
    }

    /// Is (x, y, z) inside closed geometry? True when the first surface
    /// straight above faces up: it is the top of something seen from inside
    /// (a hollow box, the stage block, under a water surface).
    pub fn inside_solid(&self, x: f32, y: f32, z: f32) -> bool {
        self.ceiling_above(x, z, y).is_some_and(|h| h.normal.y > 0.0)
    }

    /// Does a capsule standing with its feet at `feet` touch any triangle?
    /// The bottom `skin` is left out so the floor under the feet does not count.
    pub fn capsule_overlaps(&self, capsule: Capsule, feet: Vec3, skin: f32) -> bool {
        let r = capsule.radius.max(0.01);
        let y0 = feet.y + skin + r; // lowest sphere centre
        let y1 = (feet.y + capsule.height - r).max(y0); // highest sphere centre
        // Spheres every r/2 along the axis cover the capsule to within ~3 % of r.
        let steps = (((y1 - y0) / (r * 0.5)).ceil() as usize).max(1);
        let lo = Vec2::new(feet.x - r, feet.z - r);
        let hi = Vec2::new(feet.x + r, feet.z + r);
        let (ylo, yhi) = (y0 - r, y1 + r);
        let r2 = r * r;
        for c in self.cells(lo, hi) {
            for &t in self.tris_in(c) {
                let tri = self.tri(t);
                let tmin = tri[0].min(tri[1]).min(tri[2]);
                let tmax = tri[0].max(tri[1]).max(tri[2]);
                if tmax.y < ylo || tmin.y > yhi || tmax.x < lo.x || tmin.x > hi.x || tmax.z < lo.y || tmin.z > hi.y {
                    continue;
                }
                for k in 0..=steps {
                    let cy = y0 + (y1 - y0) * k as f32 / steps as f32;
                    if cy + r < tmin.y || cy - r > tmax.y {
                        continue;
                    }
                    let centre = Vec3::new(feet.x, cy, feet.z);
                    if closest_point_on_triangle(centre, tri).distance_squared(centre) < r2 {
                        return true;
                    }
                }
            }
        }
        false
    }

    /// Can a character stand at (x, z)? Returns the accepted floor: up-facing
    /// within the slope limit, opaque unless allowed, supported under the
    /// footprint, not inside a closed solid (see [`Collider::inside_solid`]),
    /// and with the capsule (plus headroom) free. When the column
    /// has several floors, the one closest to `preferred_height` wins.
    pub fn stand_at(&self, capsule: Capsule, x: f32, z: f32, opts: &SpawnOptions) -> Option<GroundHit> {
        let min_up = opts.max_slope_deg.to_radians().cos();
        let mut levels: Vec<GroundHit> = self
            .ground_hits(x, z)
            .into_iter()
            .filter(|h| h.normal.y >= min_up && (h.opaque || opts.transparent_ground))
            .collect();
        levels.sort_by(|a, b| (a.y - opts.preferred_height).abs().total_cmp(&(b.y - opts.preferred_height).abs()));
        let tall = Capsule { height: capsule.height + opts.headroom, ..capsule };
        let probe = capsule.radius * 0.7;
        'level: for h in levels {
            // Supported: floor within max_step under at least 3 of 4 footprint points.
            let mut supported = 0;
            for (dx, dz) in [(probe, 0.0), (-probe, 0.0), (0.0, probe), (0.0, -probe)] {
                let ok = self.ground_hits(x + dx, z + dz).iter().any(|g| {
                    (g.y - h.y).abs() <= opts.max_step && g.normal.y >= min_up && (g.opaque || opts.transparent_ground)
                });
                supported += ok as usize;
            }
            if supported < 3 {
                continue 'level;
            }
            if self.inside_solid(x, h.y + opts.skin, z) {
                continue 'level;
            }
            if !self.capsule_overlaps(tall, Vec3::new(x, h.y, z), opts.skin) {
                return Some(h);
            }
        }
        None
    }

    /// Find one place to stand (see the module docs and README).
    pub fn find_spawn(&self, capsule: Capsule, opts: &SpawnOptions) -> Spawn {
        self.find_spawn_avoiding(capsule, opts, &[])
    }

    /// Like [`Collider::find_spawn`], keeping clear of characters already
    /// placed at `occupied` (feet positions).
    pub fn find_spawn_avoiding(&self, capsule: Capsule, opts: &SpawnOptions, occupied: &[Vec3]) -> Spawn {
        let mut tested = 0;
        let free = |x: f32, z: f32| occupied.iter().all(|o| Vec2::new(o.x - x, o.z - z).length() >= capsule.radius * 2.0 + 0.05);
        let local = (capsule.radius * 8.0).max(2.0);
        // 1. Hints (only when no start point was asked for).
        if opts.preferred.is_none() {
            let hint_opts = SpawnOptions { search_radius: Some(local), ..opts.clone() };
            for (name, p) in self.hints.iter().chain(&self.floor_hints) {
                let o = SpawnOptions { preferred_height: p.y, ..hint_opts.clone() };
                if let Some(s) = self.spiral(capsule, &o, Vec2::new(p.x, p.z), &free, &mut tested, SpawnKind::Hint(name.clone())) {
                    return s;
                }
            }
        }
        // 2. Spiral from the start point.
        let start = opts.preferred.unwrap_or(Vec2::ZERO);
        if let Some(s) = self.spiral(capsule, opts, start, &free, &mut tested, SpawnKind::Search) {
            return s;
        }
        // 3. Outside, in front of the scene (+Z).
        let x = start.x.clamp(self.bounds_min.x, self.bounds_max.x);
        let z = self.bounds_max.z + capsule.radius + 0.5;
        let ground = self.ground_below(x, z, self.bounds_max.y + 1.0);
        let y = ground.map_or(self.bounds_min.y.min(opts.preferred_height), |g| g.y);
        Spawn { position: Vec3::new(x, y, z), ground_y: y, normal: ground.map_or(Vec3::Y, |g| g.normal), kind: SpawnKind::Outside, tested }
    }

    fn spiral(&self, capsule: Capsule, opts: &SpawnOptions, start: Vec2, free: &dyn Fn(f32, f32) -> bool, tested: &mut usize, kind: SpawnKind) -> Option<Spawn> {
        let step = opts.search_step.unwrap_or(capsule.radius.max(0.2)).max(0.05);
        let scene_radius = Vec2::new(self.bounds_max.x - self.bounds_min.x, self.bounds_max.z - self.bounds_min.z).length()
            + Vec2::new(start.x - (self.bounds_min.x + self.bounds_max.x) * 0.5, start.y - (self.bounds_min.z + self.bounds_max.z) * 0.5).length();
        let radius = opts.search_radius.unwrap_or(scene_radius);
        let rings = (radius / step).ceil() as i32;
        let inside = |x: f32, z: f32| x >= self.bounds_min.x - 0.01 && x <= self.bounds_max.x + 0.01 && z >= self.bounds_min.z - 0.01 && z <= self.bounds_max.z + 0.01;
        for ring in 0..=rings {
            // Square ring of "radius" `ring`, nearest points first.
            let mut pts: Vec<(i32, i32)> = Vec::new();
            if ring == 0 {
                pts.push((0, 0));
            } else {
                for i in -ring..=ring {
                    pts.extend([(i, -ring), (i, ring)]);
                }
                for i in -ring + 1..ring {
                    pts.extend([(-ring, i), (ring, i)]);
                }
                pts.sort_by_key(|(a, b)| a * a + b * b);
            }
            for (i, j) in pts {
                let (x, z) = (start.x + i as f32 * step, start.y + j as f32 * step);
                if !inside(x, z) || !free(x, z) {
                    continue;
                }
                *tested += 1;
                if let Some(h) = self.stand_at(capsule, x, z, opts) {
                    return Some(Spawn { position: Vec3::new(x, h.y, z), ground_y: h.y, normal: h.normal, kind, tested: *tested });
                }
            }
        }
        None
    }

    /// Places for `count` characters side by side along X, `spacing` metres
    /// apart (centre to centre), around the first spot. Each one is checked
    /// like [`Collider::find_spawn`] and kept clear of the others; when the
    /// row is blocked, the next free spot nearby is used.
    pub fn find_spawns(&self, capsule: Capsule, opts: &SpawnOptions, count: usize, spacing: f32) -> Vec<Spawn> {
        let mut out: Vec<Spawn> = Vec::with_capacity(count);
        if count == 0 {
            return out;
        }
        let first = self.find_spawn(capsule, opts);
        let anchor = first.position;
        let anchor_kind = first.kind.clone();
        out.push(first);
        let spacing = spacing.max(capsule.radius * 2.0 + 0.05);
        let mut k: usize = 1;
        while out.len() < count {
            // +1, -1, +2, -2, ... spacings from the first character.
            let side = if k % 2 == 1 { 1.0 } else { -1.0 };
            let dist = k.div_ceil(2) as f32 * spacing;
            k += 1;
            let occupied: Vec<Vec3> = out.iter().map(|s| s.position).collect();
            let want = Vec2::new(anchor.x + side * dist, anchor.z);
            let o = SpawnOptions { preferred: Some(want), preferred_height: anchor.y, search_radius: Some(spacing * 0.5), ..opts.clone() };
            let s = self.find_spawn_avoiding(capsule, &o, &occupied);
            if s.kind != SpawnKind::Outside {
                out.push(Spawn { kind: if matches!(anchor_kind, SpawnKind::Hint(_)) { anchor_kind.clone() } else { s.kind.clone() }, ..s });
            } else if k > count * 4 + 8 {
                // The row is blocked: anywhere else that is free.
                let o = SpawnOptions { preferred: Some(Vec2::new(anchor.x, anchor.z)), preferred_height: anchor.y, ..opts.clone() };
                out.push(self.find_spawn_avoiding(capsule, &o, &occupied));
            }
        }
        out
    }
}

/// Convenience: build a collider and find one spot. Build the [`Collider`]
/// yourself to run several searches on one scene.
pub fn find_spawn(scene: &Scene, capsule: Capsule, preferred: Option<Vec2>) -> Spawn {
    Collider::build(scene).find_spawn(capsule, &SpawnOptions { preferred, ..SpawnOptions::default() })
}

/// Hints in the scene: (spawn / start points, floor-like meshes), with world positions.
/// A named point in the scene.
type Hint = (String, Vec3);

fn scene_hints(scene: &Scene) -> (Vec<Hint>, Vec<Hint>) {
    let mut hints: Vec<Hint> = scene
        .markers
        .iter()
        .filter(|m| m.kind == "spawn-point")
        .map(|m| (format!("{} ({})", m.name, m.kind), m.world.w_axis.truncate()))
        .collect();
    let mut floors = Vec::new();
    for (i, n) in scene.nodes.iter().enumerate() {
        if !n.visible {
            continue;
        }
        // Whole words only: "Floor", "floor_01", "SpawnPoint" count; "background" does not.
        let words = name_words(&n.name);
        let has = |w: &str| words.iter().any(|x| x == w || x.starts_with(w) && x[w.len()..].chars().all(|c| c.is_ascii_digit()));
        if (has("spawn") || has("start") || words.iter().any(|w| w.starts_with("spawnpoint")))
            && !hints.iter().any(|(_, p)| p.abs_diff_eq(n.world.w_axis.truncate(), 1e-4))
        {
            hints.push((n.name.clone(), n.world.w_axis.truncate()));
        } else if has("floor") || has("ground") {
            // Top centre of the node's visible meshes.
            let mut lo = Vec3::splat(f32::INFINITY);
            let mut hi = Vec3::splat(f32::NEG_INFINITY);
            for d in scene.draws.iter().filter(|d| d.node == i) {
                let m = scene.palette[d.joint_offset as usize];
                for &vi in &d.indices {
                    let p = m.transform_point3(Vec3::from(scene.streams[d.stream].vertices[vi as usize].position));
                    lo = lo.min(p);
                    hi = hi.max(p);
                }
            }
            if lo.x.is_finite() {
                floors.push((n.name.clone(), Vec3::new((lo.x + hi.x) * 0.5, hi.y, (lo.z + hi.z) * 0.5)));
            }
        }
    }
    (hints, floors)
}

/// Lower-case words of a node name, split at non-letters and at camelCase
/// boundaries ("SpawnPoint_2" -> ["spawn", "point", "2"]).
fn name_words(name: &str) -> Vec<String> {
    let mut words: Vec<String> = Vec::new();
    let mut cur = String::new();
    let mut prev_lower = false;
    for c in name.chars() {
        if !c.is_alphanumeric() {
            if !cur.is_empty() {
                words.push(std::mem::take(&mut cur));
            }
            prev_lower = false;
            continue;
        }
        if c.is_uppercase() && prev_lower && !cur.is_empty() {
            words.push(std::mem::take(&mut cur));
        }
        prev_lower = c.is_lowercase() || c.is_ascii_digit();
        cur.extend(c.to_lowercase());
    }
    if !cur.is_empty() {
        words.push(cur);
    }
    words
}

/// Closest point on triangle `t` to `p` (Ericson, Real-Time Collision Detection 5.1.5).
fn closest_point_on_triangle(p: Vec3, t: [Vec3; 3]) -> Vec3 {
    let [a, b, c] = t;
    let (ab, ac, ap) = (b - a, c - a, p - a);
    let (d1, d2) = (ab.dot(ap), ac.dot(ap));
    if d1 <= 0.0 && d2 <= 0.0 {
        return a;
    }
    let bp = p - b;
    let (d3, d4) = (ab.dot(bp), ac.dot(bp));
    if d3 >= 0.0 && d4 <= d3 {
        return b;
    }
    let vc = d1 * d4 - d3 * d2;
    if vc <= 0.0 && d1 >= 0.0 && d3 <= 0.0 {
        return a + ab * (d1 / (d1 - d3));
    }
    let cp = p - c;
    let (d5, d6) = (ab.dot(cp), ac.dot(cp));
    if d6 >= 0.0 && d5 <= d6 {
        return c;
    }
    let vb = d5 * d2 - d1 * d6;
    if vb <= 0.0 && d2 >= 0.0 && d6 <= 0.0 {
        return a + ac * (d2 / (d2 - d6));
    }
    let va = d3 * d6 - d5 * d4;
    if va <= 0.0 && (d4 - d3) >= 0.0 && (d5 - d6) >= 0.0 {
        return b + (c - b) * ((d4 - d3) / ((d4 - d3) + (d5 - d6)));
    }
    let denom = 1.0 / (va + vb + vc);
    a + ab * (vb * denom) + ac * (vc * denom)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hint_words() {
        assert_eq!(name_words("SpawnPoint_2"), ["spawn", "point", "2"]);
        assert_eq!(name_words("background.001"), ["background", "001"]);
        assert_eq!(name_words("Floor"), ["floor"]);
    }

    #[test]
    fn closest_point_regions() {
        let t = [Vec3::ZERO, Vec3::X, Vec3::Z];
        assert!(closest_point_on_triangle(Vec3::new(0.2, 1.0, 0.2), t).abs_diff_eq(Vec3::new(0.2, 0.0, 0.2), 1e-6), "face");
        assert_eq!(closest_point_on_triangle(Vec3::new(-1.0, 0.0, -1.0), t), Vec3::ZERO, "vertex");
        assert_eq!(closest_point_on_triangle(Vec3::new(0.5, 0.0, -1.0), t), Vec3::new(0.5, 0.0, 0.0), "edge");
        let p = closest_point_on_triangle(Vec3::new(1.0, 0.0, 1.0), t);
        assert!((p - Vec3::new(0.5, 0.0, 0.5)).length() < 1e-6, "hypotenuse {p:?}");
    }
}
