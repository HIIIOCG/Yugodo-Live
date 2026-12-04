//! The atlas on the CPU: every lightmap texel's surface point (position,
//! normals, albedo, emission, chart), and the triangle soup the rays are
//! traced against.
//!
//! Rasterization is conservative: a texel belongs to the triangle closest
//! to its centre, if that triangle comes within 0.75 texel of it, and takes
//! the closest point on that triangle. So thin triangles still get texels,
//! and texels on a chart's edge sample the surface, not empty space.

use glam::{Mat3, Mat4, Vec2, Vec3, Vec4};
use scene::Scene;

use crate::layout::LightmapLayout;
use crate::surface::Materials;

pub const EMPTY: u32 = u32::MAX;

/// Per-texel surface data, row-major `width` x `height`.
pub struct Atlas {
    pub width: u32,
    pub height: u32,
    pub position: Vec<Vec3>,
    /// Interpolated vertex normal, on the side of `face`.
    pub normal: Vec<Vec3>,
    /// Geometric normal, oriented to agree with the vertex normals.
    pub face: Vec<Vec3>,
    pub albedo: Vec<Vec3>,
    pub emission: Vec<Vec3>,
    /// Global chart id, or [`EMPTY`].
    pub chart: Vec<u32>,
}

impl Atlas {
    pub fn len(&self) -> usize {
        (self.width * self.height) as usize
    }

    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    pub fn valid(&self, i: usize) -> bool {
        self.chart[i] != EMPTY
    }

    pub fn covered(&self) -> usize {
        self.chart.iter().filter(|&&c| c != EMPTY).count()
    }
}

/// Whether a material stops light. Decided by the base colour alpha, not
/// the alpha mode: the living room's window glass is OPAQUE with alpha
/// 0.1, while its wood and picture frames are BLEND with alpha 1.
pub fn casts_shadow(material: &scene::Material) -> bool {
    !material.name.split_whitespace().any(|w| w == "noshadow")
}

/// Whether a material stops light (see also [`casts_shadow`]: a material named
/// with the word `noshadow` stops the bounce rays but not the direct light,
/// as yugodo's `cast_shadow: false` parts).
pub fn blocks_light(material: &scene::Material) -> bool {
    material.base_color[3] >= 0.5
}

/// Sheer curtain cloth: a material named with the word `sheer=<t>` (as
/// yugodo's `material: "sheer"` parts) lets the share `t` of the light
/// through, tinted by its colour, and gives some of the light on its far
/// side back as a glow ([`SHEER_BACK`], [`SHEER_GLOW`]). `None`: not sheer,
/// or one that casts no shadow (then it is as any `noshadow` material).
pub fn sheer(material: &scene::Material) -> Option<f32> {
    if !casts_shadow(material) {
        return None;
    }
    material
        .name
        .split_whitespace()
        .find_map(|w| w.strip_prefix("sheer="))
        .and_then(|v| v.parse::<f32>().ok())
        .filter(|v| v.is_finite())
        .map(|v| v.clamp(0.0, 1.0))
}

/// Of the light on a sheer of transmission T: `SHEER_BACK` (1 - T) is
/// scattered back, `SHEER_GLOW` T comes out of the far side in every
/// direction (each times its colour); T goes on. As yugodo's
/// reflection_apply.wgsl.
pub const SHEER_BACK: f32 = 0.8;
pub const SHEER_GLOW: f32 = 0.3;
/// Rays that go on past a sheer start this far behind where they hit it
/// (the cloth is a thin box: not its own far face again), metres.
pub const SHEER_SKIP: f32 = 0.03;
/// The far side of a sheer's texel is looked at from this far behind it.
pub const SHEER_THICKNESS: f32 = 0.012;

/// `Traced::face` w of a sheer triangle of transmission `t`.
pub fn sheer_code(t: f32) -> f32 {
    2.0 + t.clamp(0.0, 1.0)
}

/// The transmission in a `Traced::face` w (`None`: not sheer).
pub fn sheer_of(w: f32) -> Option<f32> {
    (w >= 1.5).then(|| (w - 2.0).clamp(0.0, 1.0))
}

/// Triangles that block and reflect light (see [`blocks_light`]; glass is
/// left out so light passes through it).
#[derive(Default, Clone)]
pub struct Traced {
    /// World positions, three per triangle.
    pub positions: Vec<[f32; 3]>,
    /// Atlas texel coordinates (not normalized), three per triangle.
    pub uv: Vec<[f32; 2]>,
    /// Oriented geometric normal per triangle; w = 1 when the triangle casts
    /// no shadow of the sun and the lights ([`casts_shadow`]): it still
    /// reflects and blocks the bounce rays. w = 2 + transmission: sheer
    /// cloth ([`sheer`]), which light passes weaker.
    pub face: Vec<[f32; 4]>,
    pub bounds_min: Vec3,
    pub bounds_max: Vec3,
}

impl Traced {
    pub fn triangles(&self) -> usize {
        self.face.len()
    }
}

/// Raw element pointers into the atlas arrays, shared by the raster threads.
struct SharedAtlas {
    position: *mut Vec3,
    normal: *mut Vec3,
    face: *mut Vec3,
    albedo: *mut Vec3,
    emission: *mut Vec3,
    chart: *mut u32,
    best: *mut f32,
}
// SAFETY: threads work on disjoint units, and units occupy disjoint atlas
// rectangles: a triangle only reaches texels within 0.75 texel of itself,
// which stay inside its chart's slot (the gutter is at least one texel). So
// no element is accessed by two threads, and the arrays outlive the scope.
unsafe impl Sync for SharedAtlas {}
unsafe impl Send for SharedAtlas {}

/// Closest point of triangle `abc` to `p` as barycentrics, and its distance.
fn closest(p: Vec2, a: Vec2, b: Vec2, c: Vec2) -> (Vec3, f32) {
    let area = (b - a).perp_dot(c - a);
    if area.abs() > 1e-12 {
        let w0 = (b - p).perp_dot(c - p) / area;
        let w1 = (c - p).perp_dot(a - p) / area;
        let w2 = 1.0 - w0 - w1;
        if w0 >= 0.0 && w1 >= 0.0 && w2 >= 0.0 {
            return (Vec3::new(w0, w1, w2), 0.0);
        }
    }
    let seg = |a: Vec2, b: Vec2| {
        let ab = b - a;
        let t = if ab.length_squared() > 1e-20 {
            ((p - a).dot(ab) / ab.length_squared()).clamp(0.0, 1.0)
        } else {
            0.0
        };
        (t, (a + ab * t).distance(p))
    };
    let (t0, d0) = seg(a, b);
    let (t1, d1) = seg(b, c);
    let (t2, d2) = seg(c, a);
    if d0 <= d1 && d0 <= d2 {
        (Vec3::new(1.0 - t0, t0, 0.0), d0)
    } else if d1 <= d2 {
        (Vec3::new(0.0, 1.0 - t1, t1), d1)
    } else {
        (Vec3::new(t2, 0.0, 1.0 - t2), d2)
    }
}

const REACH: f32 = 0.75;

/// Rasterizes the scene into the layout's atlas and collects the traced
/// triangles.
pub fn rasterize(scene: &Scene, layout: &LightmapLayout, materials: &Materials) -> (Atlas, Traced) {
    let (w, h) = (layout.width, layout.height);
    let n = (w * h) as usize;
    let mut atlas = Atlas {
        width: w,
        height: h,
        position: vec![Vec3::ZERO; n],
        normal: vec![Vec3::ZERO; n],
        face: vec![Vec3::ZERO; n],
        albedo: vec![Vec3::ZERO; n],
        emission: vec![Vec3::ZERO; n],
        chart: vec![EMPTY; n],
    };
    let mut best = vec![f32::INFINITY; n];
    let mut chart_base = Vec::with_capacity(layout.units.len());
    let mut total = 0u32;
    for u in &layout.units {
        chart_base.push(total);
        total += u.charts;
    }
    let size = Vec2::new(w as f32, h as f32);
    let shared = SharedAtlas {
        position: atlas.position.as_mut_ptr(),
        normal: atlas.normal.as_mut_ptr(),
        face: atlas.face.as_mut_ptr(),
        albedo: atlas.albedo.as_mut_ptr(),
        emission: atlas.emission.as_mut_ptr(),
        chart: atlas.chart.as_mut_ptr(),
        best: best.as_mut_ptr(),
    };
    let next = std::sync::atomic::AtomicUsize::new(0);
    let threads = std::thread::available_parallelism()
        .map(|n| n.get())
        .unwrap_or(4)
        .min(32);
    let mut order: Vec<usize> = (0..layout.units.len()).collect();
    order.sort_by_key(|&i| std::cmp::Reverse(layout.units[i].source.len()));
    let parts: Vec<Traced> = std::thread::scope(|s| {
        let handles: Vec<_> = (0..threads)
            .map(|_| {
                let (shared, next, order, chart_base) = (&shared, &next, &order, &chart_base);
                s.spawn(move || {
                    let mut traced = Traced::default();
                    loop {
                        let k = next.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                        let Some(&ui) = order.get(k) else { break };
                        let unit = &layout.units[ui];
                        let stream = &scene.streams[unit.stream];
                        let m: Mat4 = scene
                            .palette
                            .get(unit.palette as usize)
                            .copied()
                            .unwrap_or(Mat4::IDENTITY);
                        let nm = Mat3::from_mat4(m).inverse().transpose();
                        let pos: Vec<Vec3> = unit
                            .source
                            .iter()
                            .map(|&i| {
                                m.transform_point3(Vec3::from(stream.vertices[i as usize].position))
                            })
                            .collect();
                        let nrm: Vec<Vec3> = unit
                            .source
                            .iter()
                            .map(|&i| {
                                (nm * Vec3::from(stream.vertices[i as usize].normal))
                                    .normalize_or_zero()
                            })
                            .collect();
                        let tex: Vec<Vec2> =
                            unit.uv.iter().map(|&p| Vec2::from(p) * size).collect();
                        for (k, &d) in unit.draws.iter().enumerate() {
                            let draw = &scene.draws[d];
                            let material =
                                scene.materials.get(draw.material).unwrap_or_else(|| {
                                    scene.materials.last().expect("default material")
                                });
                            let sheer = sheer(material);
                            let blocks = blocks_light(material) || sheer.is_some();
                            let shadowless = match sheer {
                                Some(t) => sheer_code(t),
                                None if casts_shadow(material) => 0.0,
                                None => 1.0,
                            };
                            for t in unit.indices[k].as_chunks::<3>().0 {
                                let (ia, ib, ic) = (t[0] as usize, t[1] as usize, t[2] as usize);
                                let (pa, pb, pc) = (pos[ia], pos[ib], pos[ic]);
                                let cr = (pb - pa).cross(pc - pa);
                                let vn = nrm[ia] + nrm[ib] + nrm[ic];
                                let mut face = cr.normalize_or_zero();
                                if face == Vec3::ZERO {
                                    face = vn.normalize_or(Vec3::Y);
                                } else if face.dot(vn) < 0.0 {
                                    face = -face;
                                }
                                if blocks && cr.length_squared() > 1e-24 {
                                    traced.positions.extend([
                                        pa.to_array(),
                                        pb.to_array(),
                                        pc.to_array(),
                                    ]);
                                    traced.uv.extend([
                                        tex[ia].to_array(),
                                        tex[ib].to_array(),
                                        tex[ic].to_array(),
                                    ]);
                                    traced.face.push(face.extend(shadowless).to_array());
                                }
                                let chart = chart_base[ui]
                                    + unit
                                        .chart_starts
                                        .partition_point(|&s| s as usize <= ia)
                                        .saturating_sub(1)
                                        as u32;
                                let (a, b, c) = (tex[ia], tex[ib], tex[ic]);
                                let lo = a.min(b).min(c) - Vec2::splat(REACH);
                                let hi = a.max(b).max(c) + Vec2::splat(REACH);
                                let x0 = (lo.x - 0.5).ceil().max(0.0) as u32;
                                let y0 = (lo.y - 0.5).ceil().max(0.0) as u32;
                                let x1 = ((hi.x - 0.5).floor().max(-1.0) as i64).min(w as i64 - 1);
                                let y1 = ((hi.y - 0.5).floor().max(-1.0) as i64).min(h as i64 - 1);
                                for y in y0 as i64..=y1 {
                                    for x in x0 as i64..=x1 {
                                        let p = Vec2::new(x as f32 + 0.5, y as f32 + 0.5);
                                        let (bary, dist) = closest(p, a, b, c);
                                        if dist > REACH {
                                            continue;
                                        }
                                        let i = (y as u32 * w + x as u32) as usize;
                                        // SAFETY: `i` < w * h, and see `SharedAtlas`.
                                        unsafe {
                                            if dist >= *shared.best.add(i) {
                                                continue;
                                            }
                                            *shared.best.add(i) = dist;
                                        }
                                        let src = [
                                            unit.source[ia] as usize,
                                            unit.source[ib] as usize,
                                            unit.source[ic] as usize,
                                        ];
                                        let v = |s: usize| &stream.vertices[s];
                                        let uv0 = Vec2::from(v(src[0]).uv) * bary.x
                                            + Vec2::from(v(src[1]).uv) * bary.y
                                            + Vec2::from(v(src[2]).uv) * bary.z;
                                        let uv1 = match &stream.uv1 {
                                            Some(u1) => {
                                                Vec2::from(u1[src[0]]) * bary.x
                                                    + Vec2::from(u1[src[1]]) * bary.y
                                                    + Vec2::from(u1[src[2]]) * bary.z
                                            }
                                            None => uv0,
                                        };
                                        let color = match &stream.colors {
                                            Some(c) => {
                                                Vec4::from(c[src[0]]) * bary.x
                                                    + Vec4::from(c[src[1]]) * bary.y
                                                    + Vec4::from(c[src[2]]) * bary.z
                                            }
                                            None => Vec4::ONE,
                                        };
                                        let sp = materials.at(scene, material, uv0, uv1, color);
                                        let mut sn = (nrm[ia] * bary.x
                                            + nrm[ib] * bary.y
                                            + nrm[ic] * bary.z)
                                            .normalize_or(face);
                                        if sn.dot(face) < 0.0 {
                                            sn = (sn - face * (2.0 * sn.dot(face)))
                                                .normalize_or(face);
                                        }
                                        // SAFETY: as above.
                                        unsafe {
                                            *shared.position.add(i) =
                                                pa * bary.x + pb * bary.y + pc * bary.z;
                                            *shared.normal.add(i) = sn;
                                            *shared.face.add(i) = face;
                                            *shared.albedo.add(i) = sp.albedo;
                                            *shared.emission.add(i) = sp.emission;
                                            *shared.chart.add(i) = chart;
                                        }
                                    }
                                }
                            }
                        }
                    }
                    traced
                })
            })
            .collect();
        handles
            .into_iter()
            .map(|h| h.join().expect("raster thread"))
            .collect()
    });
    let mut traced = Traced::default();
    for p in parts {
        traced.positions.extend(p.positions);
        traced.uv.extend(p.uv);
        traced.face.extend(p.face);
    }
    let (mut lo, mut hi) = (Vec3::splat(f32::INFINITY), Vec3::splat(f32::NEG_INFINITY));
    for p in &traced.positions {
        lo = lo.min(Vec3::from(*p));
        hi = hi.max(Vec3::from(*p));
    }
    traced.bounds_min = lo;
    traced.bounds_max = hi;
    (atlas, traced)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn closest_point() {
        let (a, b, c) = (Vec2::ZERO, Vec2::new(4.0, 0.0), Vec2::new(0.0, 4.0));
        let (bary, d) = closest(Vec2::new(1.0, 1.0), a, b, c);
        assert_eq!(d, 0.0);
        assert!((bary.x - 0.5).abs() < 1e-6 && (bary.y - 0.25).abs() < 1e-6);
        let (bary, d) = closest(Vec2::new(2.0, -0.5), a, b, c);
        assert!((d - 0.5).abs() < 1e-6);
        assert!((bary.y - 0.5).abs() < 1e-6 && bary.z == 0.0);
    }
}
