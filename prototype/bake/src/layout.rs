//! Lightmap UVs: one atlas for the whole scene.
//!
//! Every mesh node instance ("unit": one vertex stream under one palette
//! matrix) gets its own space in the atlas, so instanced meshes do not share
//! light. A unit whose stream has a usable TEXCOORD_1 keeps that layout as
//! one chart; any other unit is unwrapped here:
//!
//! 1. triangles are welded by position (UV seams do not split charts);
//! 2. charts grow from the largest triangles over shared edges while the
//!    normal stays within 45 degrees of the seed's;
//! 3. each chart is projected on the plane of its average normal and
//!    rotated to its principal axes;
//! 4. a chart whose projection overlaps itself is grown again with a 15
//!    degree cone, and failing that split into single triangles;
//! 5. all charts are packed in shelves, sorted by height, with a gutter of
//!    `padding` texels; the resolution drops until the atlas fits.
//!
//! The result is a new, split vertex list per unit (`source` points back to
//! the stream's vertices) and new index lists per draw.

use std::collections::HashMap;
use std::sync::atomic::{AtomicUsize, Ordering};

use glam::{Mat4, Vec2, Vec3};
use scene::Scene;

use crate::settings::BakeSettings;

/// One mesh node instance in the atlas.
#[derive(Clone, Debug, PartialEq)]
pub struct UnitLayout {
    /// `Scene::streams` index.
    pub stream: usize,
    /// `Scene::palette` index (the world matrix).
    pub palette: u32,
    /// `Scene::draws` indices, in scene order.
    pub draws: Vec<usize>,
    /// Per draw (same order as `draws`): triangle list into `source` / `uv`.
    pub indices: Vec<Vec<u32>>,
    /// Stream vertex of every lightmap vertex.
    pub source: Vec<u32>,
    /// Atlas coordinates, 0..1 (texel centres at (i + 0.5) / size).
    pub uv: Vec<[f32; 2]>,
    /// The layout came from the file's TEXCOORD_1.
    pub file_uv1: bool,
    pub charts: u32,
    /// First vertex of every chart (vertices are stored chart by chart).
    pub chart_starts: Vec<u32>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct LightmapLayout {
    pub width: u32,
    pub height: u32,
    /// Resolution actually used (lower than requested when the atlas had
    /// to shrink to fit).
    pub texels_per_meter: f32,
    pub padding: u32,
    pub units: Vec<UnitLayout>,
    pub charts: usize,
    /// Units whose TEXCOORD_1 was used / rejected (overlapping or degenerate).
    pub file_uv1_units: usize,
    pub rejected_uv1_units: usize,
}

const WIDE_CONE: f32 = std::f32::consts::FRAC_1_SQRT_2; // cos 45 degrees
const NARROW_CONE: f32 = 0.965_925_8; // cos 15 degrees

struct Chart {
    vertices: std::ops::Range<usize>,
    min: Vec2,
    size: Vec2,
}

struct UnitWork {
    layout: UnitLayout,
    /// Chart-local coordinates in meters (later replaced by atlas UVs).
    local: Vec<Vec2>,
    charts: Vec<Chart>,
    rejected_uv1: bool,
}

/// Draws grouped into units, in scene order.
pub fn units(scene: &Scene) -> Vec<(usize, u32, Vec<usize>)> {
    let mut map: HashMap<(usize, u32), usize> = HashMap::new();
    let mut out: Vec<(usize, u32, Vec<usize>)> = Vec::new();
    for (i, d) in scene.draws.iter().enumerate() {
        if d.indices.len() < 3 {
            continue;
        }
        let key = (d.stream, d.joint_offset);
        let at = *map.entry(key).or_insert_with(|| {
            out.push((d.stream, d.joint_offset, Vec::new()));
            out.len() - 1
        });
        out[at].2.push(i);
    }
    out
}

fn tri_area2(a: Vec2, b: Vec2, c: Vec2) -> f32 {
    (b - a).perp_dot(c - a)
}

/// Whether any texel centre of a grid over these 2D triangles is covered
/// twice (the projection folds over itself).
fn overlaps(tris: &[[Vec2; 3]], cell: f32) -> bool {
    let (mut lo, mut hi) = (Vec2::splat(f32::INFINITY), Vec2::splat(f32::NEG_INFINITY));
    for t in tris {
        for p in t {
            lo = lo.min(*p);
            hi = hi.max(*p);
        }
    }
    let extent = hi - lo;
    let cell = cell.max(extent.max_element() / 256.0).max(1e-6);
    let w = (extent.x / cell).ceil() as usize + 1;
    let h = (extent.y / cell).ceil() as usize + 1;
    let mut count = vec![0u8; w * h];
    for t in tris {
        let a = (t[0] - lo) / cell;
        let b = (t[1] - lo) / cell;
        let c = (t[2] - lo) / cell;
        let area = tri_area2(a, b, c);
        if area.abs() < 1e-9 {
            continue;
        }
        let s = area.signum();
        let (mn, mx) = (a.min(b).min(c), a.max(b).max(c));
        let x0 = (mn.x - 0.5).ceil().max(0.0) as usize;
        let y0 = (mn.y - 0.5).ceil().max(0.0) as usize;
        let x1 = ((mx.x - 0.5).floor() as isize).min(w as isize - 1);
        let y1 = ((mx.y - 0.5).floor() as isize).min(h as isize - 1);
        for y in y0 as isize..=y1 {
            for x in x0 as isize..=x1 {
                let p = Vec2::new(x as f32 + 0.5, y as f32 + 0.5);
                // Strictly inside (shared edges do not count twice).
                let e = 1e-4;
                if tri_area2(a, b, p) * s > e
                    && tri_area2(b, c, p) * s > e
                    && tri_area2(c, a, p) * s > e
                {
                    let i = y as usize * w + x as usize;
                    count[i] += 1;
                    if count[i] > 1 {
                        return true;
                    }
                }
            }
        }
    }
    false
}

/// Groups triangles into charts by region growing. Returns the chart of
/// every triangle.
fn grow(
    tris: &[usize],
    normals: &[Vec3],
    areas: &[f32],
    adjacency: &Adjacency,
    cone: f32,
) -> Vec<Vec<usize>> {
    let mut order: Vec<usize> = tris.to_vec();
    order.sort_by(|&a, &b| areas[b].total_cmp(&areas[a]));
    let member: HashMap<usize, ()> = if tris.len() == normals.len() {
        HashMap::new()
    } else {
        tris.iter().map(|&t| (t, ())).collect()
    };
    let all = tris.len() == normals.len();
    let mut taken: HashMap<usize, ()> = HashMap::new();
    let mut taken_all = if all {
        vec![false; normals.len()]
    } else {
        Vec::new()
    };
    let mut charts = Vec::new();
    let mut queue = Vec::new();
    for &seed in &order {
        let is_taken = |t: usize, taken_all: &Vec<bool>, taken: &HashMap<usize, ()>| {
            if all {
                taken_all[t]
            } else {
                taken.contains_key(&t)
            }
        };
        if is_taken(seed, &taken_all, &taken) {
            continue;
        }
        let n0 = normals[seed];
        let degenerate_seed = areas[seed] <= 0.0;
        let mut chart = vec![seed];
        if all {
            taken_all[seed] = true
        } else {
            taken.insert(seed, ());
        }
        queue.clear();
        queue.push(seed);
        while let Some(t) = queue.pop() {
            for &nb in adjacency.of(t) {
                let nb = nb as usize;
                if !all && !member.contains_key(&nb) {
                    continue;
                }
                if is_taken(nb, &taken_all, &taken) {
                    continue;
                }
                let ok = areas[nb] <= 0.0 || (!degenerate_seed && normals[nb].dot(n0) >= cone);
                if ok {
                    if all {
                        taken_all[nb] = true
                    } else {
                        taken.insert(nb, ());
                    }
                    chart.push(nb);
                    queue.push(nb);
                }
            }
        }
        charts.push(chart);
    }
    charts
}

/// Triangle adjacency over welded edges (CSR).
struct Adjacency {
    start: Vec<u32>,
    list: Vec<u32>,
}

impl Adjacency {
    fn of(&self, t: usize) -> &[u32] {
        &self.list[self.start[t] as usize..self.start[t + 1] as usize]
    }

    fn build(welded: &[[u32; 3]]) -> Adjacency {
        let mut edges: Vec<(u64, u32)> = Vec::with_capacity(welded.len() * 3);
        for (t, w) in welded.iter().enumerate() {
            for k in 0..3 {
                let (a, b) = (w[k], w[(k + 1) % 3]);
                if a == b {
                    continue;
                }
                let key = ((a.min(b) as u64) << 32) | a.max(b) as u64;
                edges.push((key, t as u32));
            }
        }
        edges.sort_unstable();
        let mut pairs: Vec<(u32, u32)> = Vec::new();
        let mut i = 0;
        while i < edges.len() {
            let mut j = i + 1;
            while j < edges.len() && edges[j].0 == edges[i].0 {
                j += 1;
            }
            // Non-manifold edges (more than two triangles) connect all.
            if j - i <= 6 {
                for a in i..j {
                    for b in a + 1..j {
                        if edges[a].1 != edges[b].1 {
                            pairs.push((edges[a].1, edges[b].1));
                            pairs.push((edges[b].1, edges[a].1));
                        }
                    }
                }
            }
            i = j;
        }
        pairs.sort_unstable();
        pairs.dedup();
        let mut start = vec![0u32; welded.len() + 1];
        for &(a, _) in &pairs {
            start[a as usize + 1] += 1;
        }
        for i in 0..welded.len() {
            start[i + 1] += start[i];
        }
        Adjacency {
            start,
            list: pairs.into_iter().map(|(_, b)| b).collect(),
        }
    }
}

fn basis(n: Vec3) -> (Vec3, Vec3) {
    let t = if n.x.abs() < 0.9 { Vec3::X } else { Vec3::Y };
    let u = n.cross(t).normalize();
    (u, n.cross(u))
}

/// Rotation that aligns a 2D point set with its principal axes.
fn principal_rotation(points: &[Vec2]) -> Vec2 {
    if points.len() < 3 {
        return Vec2::X;
    }
    let mean = points.iter().copied().sum::<Vec2>() / points.len() as f32;
    let (mut xx, mut xy, mut yy) = (0.0f32, 0.0f32, 0.0f32);
    for p in points {
        let d = *p - mean;
        xx += d.x * d.x;
        xy += d.x * d.y;
        yy += d.y * d.y;
    }
    let angle = 0.5 * (2.0 * xy).atan2(xx - yy);
    Vec2::new(angle.cos(), -angle.sin())
}

/// Checks a file TEXCOORD_1 layout: finite, mostly non-degenerate where the
/// surface is not, and not folded over itself.
fn uv1_usable(uv1: &[[f32; 2]], tris: &[[u32; 3]], world_area: &[f32]) -> bool {
    let mut uv_tris = Vec::with_capacity(tris.len());
    let mut degenerate = 0usize;
    let mut real = 0usize;
    for (t, a) in tris.iter().zip(world_area) {
        let p: [Vec2; 3] = std::array::from_fn(|k| Vec2::from(uv1[t[k] as usize]));
        if !p.iter().all(|v| v.is_finite()) {
            return false;
        }
        if *a > 0.0 {
            real += 1;
            if tri_area2(p[0], p[1], p[2]).abs() < 1e-12 {
                degenerate += 1;
            }
        }
        uv_tris.push(p);
    }
    if real == 0 || degenerate * 100 > real {
        return false;
    }
    !overlaps(&uv_tris, 0.0)
}

fn layout_unit(scene: &Scene, stream: usize, palette: u32, draws: Vec<usize>) -> UnitWork {
    let s = &scene.streams[stream];
    let m: Mat4 = scene
        .palette
        .get(palette as usize)
        .copied()
        .unwrap_or(Mat4::IDENTITY);
    let mut tris: Vec<[u32; 3]> = Vec::new();
    let mut tri_draw: Vec<u32> = Vec::new();
    for (k, &d) in draws.iter().enumerate() {
        for c in scene.draws[d].indices.as_chunks::<3>().0 {
            if c.iter().all(|&i| (i as usize) < s.vertices.len()) {
                tris.push([c[0], c[1], c[2]]);
                tri_draw.push(k as u32);
            }
        }
    }
    let world = |i: u32| m.transform_point3(Vec3::from(s.vertices[i as usize].position));
    let mut normals = Vec::with_capacity(tris.len());
    let mut areas = Vec::with_capacity(tris.len());
    for t in &tris {
        let (a, b, c) = (world(t[0]), world(t[1]), world(t[2]));
        let cr = (b - a).cross(c - a);
        let len = cr.length();
        let area = 0.5 * len;
        if area > 1e-12 && cr.is_finite() {
            areas.push(area);
            normals.push(cr / len);
        } else {
            areas.push(0.0);
            normals.push(Vec3::Y);
        }
    }

    let mut layout = UnitLayout {
        stream,
        palette,
        draws: draws.clone(),
        indices: vec![Vec::new(); draws.len()],
        source: Vec::new(),
        uv: Vec::new(),
        file_uv1: false,
        charts: 0,
        chart_starts: Vec::new(),
    };
    let mut local: Vec<Vec2> = Vec::new();
    let mut charts: Vec<Chart> = Vec::new();
    let mut rejected_uv1 = false;

    // File TEXCOORD_1 as one chart, scaled to the surface's real size.
    if let Some(uv1) = &s.uv1 {
        if uv1.len() == s.vertices.len() && uv1_usable(uv1, &tris, &areas) {
            let world_area: f32 = areas.iter().sum();
            let uv_area: f32 = tris
                .iter()
                .map(|t| {
                    0.5 * tri_area2(
                        Vec2::from(uv1[t[0] as usize]),
                        Vec2::from(uv1[t[1] as usize]),
                        Vec2::from(uv1[t[2] as usize]),
                    )
                    .abs()
                })
                .sum();
            let k = if uv_area > 1e-12 {
                (world_area / uv_area).sqrt()
            } else {
                1.0
            };
            let mut remap = vec![u32::MAX; s.vertices.len()];
            for (t, &d) in tris.iter().zip(&tri_draw) {
                for &i in t {
                    if remap[i as usize] == u32::MAX {
                        remap[i as usize] = layout.source.len() as u32;
                        layout.source.push(i);
                        local.push(Vec2::from(uv1[i as usize]) * k);
                    }
                    layout.indices[d as usize].push(remap[i as usize]);
                }
            }
            let (mut lo, mut hi) = (Vec2::splat(f32::INFINITY), Vec2::splat(f32::NEG_INFINITY));
            for p in &local {
                lo = lo.min(*p);
                hi = hi.max(*p);
            }
            charts.push(Chart {
                vertices: 0..local.len(),
                min: lo,
                size: hi - lo,
            });
            layout.file_uv1 = true;
            layout.charts = 1;
            layout.chart_starts = vec![0];
            return UnitWork {
                layout,
                local,
                charts,
                rejected_uv1,
            };
        }
        rejected_uv1 = true;
    }

    // Automatic unwrap.
    let mut weld_map: HashMap<[u32; 3], u32> = HashMap::new();
    let mut weld_of = vec![u32::MAX; s.vertices.len()];
    let welded: Vec<[u32; 3]> = tris
        .iter()
        .map(|t| {
            std::array::from_fn(|k| {
                let i = t[k] as usize;
                if weld_of[i] == u32::MAX {
                    let p = s.vertices[i].position;
                    let key = [p[0].to_bits(), p[1].to_bits(), p[2].to_bits()];
                    let n = weld_map.len() as u32;
                    weld_of[i] = *weld_map.entry(key).or_insert(n);
                }
                weld_of[i]
            })
        })
        .collect();
    let adjacency = Adjacency::build(&welded);
    let all: Vec<usize> = (0..tris.len()).collect();
    let mut groups = Vec::new();
    for chart in grow(&all, &normals, &areas, &adjacency, WIDE_CONE) {
        groups.push((chart, 0u8));
    }
    // Per-chart stamp so a stream vertex is reused within a chart only.
    let mut stamp = vec![u32::MAX; s.vertices.len()];
    let mut slot = vec![0u32; s.vertices.len()];
    let mut chart_id = 0u32;
    while let Some((chart, depth)) = groups.pop() {
        // Projection plane: area-weighted average normal.
        let mut n = Vec3::ZERO;
        for &t in &chart {
            n += normals[t] * areas[t];
        }
        let n = n.try_normalize().unwrap_or(normals[chart[0]]);
        let (u, v) = basis(n);
        let project = |p: Vec3| Vec2::new(p.dot(u), p.dot(v));
        let tri2d: Vec<[Vec2; 3]> = chart
            .iter()
            .map(|&t| std::array::from_fn(|k| project(world(tris[t][k]))))
            .collect();
        if chart.len() > 1 && depth < 2 && overlaps(&tri2d, 0.0) {
            if depth == 0 {
                for c in grow(&chart, &normals, &areas, &adjacency, NARROW_CONE) {
                    groups.push((c, 1));
                }
            } else {
                for t in chart {
                    groups.push((vec![t], 2));
                }
            }
            continue;
        }
        let start = local.len();
        let first_new = layout.source.len();
        for (&t, p2) in chart.iter().zip(&tri2d) {
            for k in 0..3 {
                let i = tris[t][k] as usize;
                if stamp[i] != chart_id {
                    stamp[i] = chart_id;
                    slot[i] = layout.source.len() as u32;
                    layout.source.push(i as u32);
                    local.push(p2[k]);
                }
                layout.indices[tri_draw[t] as usize].push(slot[i]);
            }
        }
        let rot = principal_rotation(&local[first_new..]);
        let (mut lo, mut hi) = (Vec2::splat(f32::INFINITY), Vec2::splat(f32::NEG_INFINITY));
        for p in &mut local[first_new..] {
            *p = rot.rotate(*p);
            lo = lo.min(*p);
            hi = hi.max(*p);
        }
        charts.push(Chart {
            vertices: start..local.len(),
            min: lo,
            size: hi - lo,
        });
        layout.chart_starts.push(start as u32);
        chart_id += 1;
    }
    layout.charts = charts.len() as u32;
    UnitWork {
        layout,
        local,
        charts,
        rejected_uv1,
    }
}

/// Shelf packing of `(width, height)` slots into a strip of `width`.
/// Returns slot origins and the total height.
fn shelf_pack(sizes: &[(u32, u32)], order: &[usize], width: u32) -> (Vec<(u32, u32)>, u32) {
    let mut origins = vec![(0, 0); sizes.len()];
    let (mut x, mut y, mut shelf) = (0u32, 0u32, 0u32);
    for &i in order {
        let (w, h) = sizes[i];
        if x + w > width {
            y += shelf;
            x = 0;
            shelf = 0;
        }
        origins[i] = (x, y);
        x += w;
        shelf = shelf.max(h);
    }
    (origins, y + shelf)
}

/// Builds the lightmap layout of every visible draw.
pub fn build(scene: &Scene, settings: &BakeSettings) -> Result<LightmapLayout, String> {
    let groups = units(scene);
    let next = AtomicUsize::new(0);
    let threads = std::thread::available_parallelism()
        .map(|n| n.get())
        .unwrap_or(4)
        .min(32);
    // Largest units first so one huge mesh does not end up last.
    let mut order: Vec<usize> = (0..groups.len()).collect();
    order.sort_by_key(|&i| {
        std::cmp::Reverse(
            groups[i]
                .2
                .iter()
                .map(|&d| scene.draws[d].indices.len())
                .sum::<usize>(),
        )
    });
    let mut works: Vec<Option<UnitWork>> = (0..groups.len()).map(|_| None).collect();
    std::thread::scope(|s| {
        let handles: Vec<_> = (0..threads)
            .map(|_| {
                let (next, order, groups) = (&next, &order, &groups);
                s.spawn(move || {
                    let mut done = Vec::new();
                    loop {
                        let k = next.fetch_add(1, Ordering::Relaxed);
                        let Some(&i) = order.get(k) else { break };
                        let (stream, palette, draws) = groups[i].clone();
                        done.push((i, layout_unit(scene, stream, palette, draws)));
                    }
                    done
                })
            })
            .collect();
        for h in handles {
            for (i, w) in h.join().expect("unwrap thread") {
                works[i] = Some(w);
            }
        }
    });
    let mut works: Vec<UnitWork> = works.into_iter().flatten().collect();
    if works.is_empty() {
        return Err("the scene has no triangles".into());
    }

    // Pack all charts.
    let all: Vec<(usize, usize)> = works
        .iter()
        .enumerate()
        .flat_map(|(u, w)| (0..w.charts.len()).map(move |c| (u, c)))
        .collect();
    // Density per unit: full inside `detail_box`, reduced outside.
    let unit_scale: Vec<f32> = works
        .iter()
        .map(|w| {
            let Some((lo, hi)) = settings.detail_box else {
                return 1.0;
            };
            let m: Mat4 = scene
                .palette
                .get(w.layout.palette as usize)
                .copied()
                .unwrap_or(Mat4::IDENTITY);
            let stream = &scene.streams[w.layout.stream];
            let (mut a, mut b) = (Vec3::splat(f32::INFINITY), Vec3::splat(f32::NEG_INFINITY));
            for &i in &w.layout.source {
                let p = m.transform_point3(Vec3::from(stream.vertices[i as usize].position));
                a = a.min(p);
                b = b.max(p);
            }
            let c = (a + b) * 0.5;
            if c.cmpge(lo).all() && c.cmple(hi).all() {
                1.0
            } else {
                settings.outside_detail.clamp(0.01, 1.0)
            }
        })
        .collect();
    let pad = settings.padding.max(1);
    let max = settings.max_atlas_size.max(64);
    let pack = |density: f32| {
        let sizes: Vec<(u32, u32)> = all
            .iter()
            .map(|&(u, c)| {
                let s = works[u].charts[c].size * density * unit_scale[u];
                (
                    (s.x.ceil() as u32 + 1) + 2 * pad,
                    (s.y.ceil() as u32 + 1) + 2 * pad,
                )
            })
            .collect();
        let widest = sizes.iter().map(|s| s.0).max().unwrap_or(1);
        let area: u64 = sizes.iter().map(|s| s.0 as u64 * s.1 as u64).sum();
        let mut order: Vec<usize> = (0..sizes.len()).collect();
        order.sort_by_key(|&i| (std::cmp::Reverse(sizes[i].1), std::cmp::Reverse(sizes[i].0)));
        let width = (((area as f64 * 1.08).sqrt().ceil() as u32)
            .max(widest)
            .div_ceil(4)
            * 4)
        .min(max.max(widest));
        let (origins, height) = shelf_pack(&sizes, &order, width);
        let height = height.div_ceil(4) * 4;
        (width <= max && height <= max).then_some((origins, width, height))
    };
    // The requested density if it fits, else the largest that does
    // (bisection: chart gutters do not shrink, so fitting is not linear).
    let mut density = settings.texels_per_meter.max(0.01);
    let mut result = pack(density).map(|r| (density, r));
    if result.is_none() {
        let (mut lo, mut hi) = (0.0f32, density);
        for _ in 0..16 {
            let mid = 0.5 * (lo + hi);
            match pack(mid) {
                Some(r) => {
                    lo = mid;
                    result = Some((mid, r));
                }
                None => hi = mid,
            }
            if hi - lo < 0.01 * hi {
                break;
            }
        }
    }
    let result = result.map(|(d, r)| {
        density = d;
        r
    });
    let Some((origins, width, height)) = result else {
        return Err(format!(
            "{} charts do not fit a {max} x {max} atlas",
            all.len()
        ));
    };
    for (k, &(u, c)) in all.iter().enumerate() {
        let w = &mut works[u];
        let chart = &w.charts[c];
        let (ox, oy) = origins[k];
        let base = Vec2::new((ox + pad) as f32 + 0.5, (oy + pad) as f32 + 0.5);
        for v in chart.vertices.clone() {
            let p = base + (w.local[v] - chart.min) * density * unit_scale[u];
            w.layout.uv.push([p.x / width as f32, p.y / height as f32]);
        }
    }
    let file_uv1_units = works.iter().filter(|w| w.layout.file_uv1).count();
    let rejected_uv1_units = works.iter().filter(|w| w.rejected_uv1).count();
    Ok(LightmapLayout {
        width,
        height,
        texels_per_meter: density,
        padding: pad,
        charts: all.len(),
        file_uv1_units,
        rejected_uv1_units,
        units: works.into_iter().map(|w| w.layout).collect(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn overlap_detection() {
        let a = [
            Vec2::new(0.0, 0.0),
            Vec2::new(1.0, 0.0),
            Vec2::new(0.0, 1.0),
        ];
        let b = [
            Vec2::new(1.0, 0.0),
            Vec2::new(1.0, 1.0),
            Vec2::new(0.0, 1.0),
        ];
        assert!(!overlaps(&[a, b], 0.0), "two halves of a square");
        let c = [
            Vec2::new(0.1, 0.1),
            Vec2::new(0.6, 0.1),
            Vec2::new(0.1, 0.6),
        ];
        assert!(overlaps(&[a, c], 0.0), "a triangle inside another");
    }

    #[test]
    fn shelves_do_not_overlap() {
        let sizes = vec![(10, 5), (4, 4), (7, 3), (12, 2), (3, 3)];
        let order: Vec<usize> = (0..sizes.len()).collect();
        let (o, h) = shelf_pack(&sizes, &order, 16);
        for i in 0..sizes.len() {
            assert!(o[i].0 + sizes[i].0 <= 16 && o[i].1 + sizes[i].1 <= h);
            for j in i + 1..sizes.len() {
                let sep = o[i].0 + sizes[i].0 <= o[j].0
                    || o[j].0 + sizes[j].0 <= o[i].0
                    || o[i].1 + sizes[i].1 <= o[j].1
                    || o[j].1 + sizes[j].1 <= o[i].1;
                assert!(sep, "{i} and {j} overlap");
            }
        }
    }
}
