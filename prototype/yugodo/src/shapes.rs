//! Prop part shapes as triangle meshes (see `crate::feature::Shape`).
//!
//! Every shape fills its part's `size` box, centred on the origin. Curved
//! surfaces get smooth normals, flat faces crisp ones (their own vertices).
//! Each vertex carries position, normal and a UV; the UV is a natural one for
//! the shape (around/along for round sides, planar for flat faces), so a
//! material may also project its own from position + normal.

use glam::Vec3;
use serde::{Deserialize, Serialize};
use std::f32::consts::{FRAC_PI_2, FRAC_PI_4, PI, TAU};

use crate::feature::Shape;

pub const DEFAULT_SEGMENTS: u32 = 32;
pub const MAX_SEGMENTS: u32 = 64;

/// Shape options of a part (flattened into the part's JSON).
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct ShapeOpts {
    /// `rounded_box`: edge bevel radius (m).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub radius: Option<f32>,
    /// `cone` / `cylinder`: top diameter as a ratio of the bottom (0 = point).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub top: Option<f32>,
    /// `torus`: tube thickness across (m); default `size[1]`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tube: Option<f32>,
    /// `tube`: wall thickness (m).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub wall: Option<f32>,
    /// Round shapes: segments around (default 32, at most 64).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub segments: Option<u32>,
    /// `mesh`: the recipe the AI modelled (see `crate::modeling`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mesh: Option<Box<crate::modeling::Recipe>>,
}

impl ShapeOpts {
    pub fn segments(&self) -> u32 {
        self.segments.unwrap_or(DEFAULT_SEGMENTS).clamp(3, MAX_SEGMENTS)
    }
}

pub struct Mesh {
    pub pos: Vec<[f32; 3]>,
    pub nrm: Vec<[f32; 3]>,
    pub uv: Vec<[f32; 2]>,
    pub idx: Vec<u32>,
}

impl Mesh {
    pub fn new() -> Self {
        Mesh { pos: Vec::new(), nrm: Vec::new(), uv: Vec::new(), idx: Vec::new() }
    }

    fn push(&mut self, p: Vec3, n: Vec3, uv: [f32; 2]) -> u32 {
        let n = n.try_normalize().unwrap_or(Vec3::Y);
        self.pos.push(p.to_array());
        self.nrm.push(n.to_array());
        self.uv.push(uv);
        (self.pos.len() - 1) as u32
    }

    /// One triangle, wound counter-clockwise as seen from its normals' side;
    /// dropped when two corners coincide (poles, cone tips).
    fn tri(&mut self, a: u32, b: u32, c: u32) {
        let p = |i: u32| Vec3::from_array(self.pos[i as usize]);
        let n = |i: u32| Vec3::from_array(self.nrm[i as usize]);
        let (pa, pb, pc) = (p(a), p(b), p(c));
        if pa == pb || pb == pc || pa == pc {
            return;
        }
        if (pb - pa).cross(pc - pa).dot(n(a) + n(b) + n(c)) < 0.0 {
            self.idx.extend([a, c, b]);
        } else {
            self.idx.extend([a, b, c]);
        }
    }

    /// A grid of `cols` x `rows` vertices (row-major from `first`) as triangles.
    fn grid(&mut self, first: u32, cols: u32, rows: u32) {
        for r in 0..rows - 1 {
            for c in 0..cols - 1 {
                let a = first + r * cols + c;
                let (b, d, e) = (a + 1, a + cols, a + cols + 1);
                self.tri(a, b, e);
                self.tri(a, e, d);
            }
        }
    }

    pub fn triangles(&self) -> usize {
        self.idx.len() / 3
    }
}

impl Default for Mesh {
    fn default() -> Self {
        Self::new()
    }
}

/// The mesh of one part: `half` is half its `size`.
pub fn build(shape: Shape, half: Vec3, o: &ShapeOpts) -> Mesh {
    let half = half.abs().max(Vec3::splat(1e-5));
    let s = o.segments();
    let mut m = Mesh::new();
    match shape {
        Shape::Box => add_box(&mut m, half),
        Shape::RoundedBox => {
            let r = o.radius.unwrap_or(0.0).clamp(0.0, half.min_element());
            if r <= 1e-5 {
                add_box(&mut m, half)
            } else {
                add_rounded_box(&mut m, half, r, s)
            }
        }
        Shape::Cylinder => add_frustum(&mut m, half, o.top.unwrap_or(1.0), s),
        Shape::Cone => add_frustum(&mut m, half, o.top.unwrap_or(0.0), s),
        Shape::Sphere => add_sphere(&mut m, half, s),
        Shape::HalfSphere => add_half_sphere(&mut m, half, s),
        Shape::Capsule => add_capsule(&mut m, half, s),
        Shape::Torus => add_torus(&mut m, half, o.tube.map(|t| t * 0.5).unwrap_or(half.y), s),
        Shape::Wedge => add_wedge(&mut m, half),
        Shape::Tube => {
            let w = o.wall.unwrap_or(half.x.min(half.z) * 0.2).max(1e-4);
            if w >= half.x.min(half.z) {
                add_frustum(&mut m, half, 1.0, s)
            } else {
                add_tube(&mut m, half, w, s)
            }
        }
        // Built from its file by `crate::prop_model`; a box stands in here.
        Shape::Model => add_box(&mut m, half),
        // Built per slot by `crate::prefab`; a box stands in here.
        Shape::Prefab => add_box(&mut m, half),
        // Modelled from its recipe, in metres, fitted into `size`.
        Shape::Mesh => {
            return match &o.mesh {
                Some(r) => crate::modeling::build(r, half),
                None => {
                    add_box(&mut m, half);
                    m
                }
            };
        }
    }
    m
}

fn add_box(m: &mut Mesh, half: Vec3) {
    for (n, u, v) in box_faces() {
        let c = |a: f32, b: f32| (n + u * a + v * b) * half;
        let i0 = m.push(c(-1.0, -1.0), n, [0.0, 1.0]);
        m.push(c(1.0, -1.0), n, [1.0, 1.0]);
        m.push(c(-1.0, 1.0), n, [0.0, 0.0]);
        m.push(c(1.0, 1.0), n, [1.0, 0.0]);
        m.grid(i0, 2, 2);
    }
}

fn box_faces() -> [(Vec3, Vec3, Vec3); 6] {
    [
        (Vec3::X, Vec3::NEG_Z, Vec3::Y),
        (Vec3::NEG_X, Vec3::Z, Vec3::Y),
        (Vec3::Y, Vec3::X, Vec3::NEG_Z),
        (Vec3::NEG_Y, Vec3::X, Vec3::Z),
        (Vec3::Z, Vec3::X, Vec3::Y),
        (Vec3::NEG_Z, Vec3::NEG_X, Vec3::Y),
    ]
}

/// Each face is a grid whose outer bands bend over the bevel (45° of it per
/// face, so neighbouring faces meet exactly); the middle stays flat.
fn add_rounded_box(m: &mut Mesh, half: Vec3, r: f32, s: u32) {
    let q = (s / 8).max(1);
    let inner = half - Vec3::splat(r);
    // Offsets along one face axis, in units of r beyond the inner box.
    let mut t: Vec<f32> = Vec::new();
    for k in (1..=q).rev() {
        t.push(-(FRAC_PI_4 * k as f32 / q as f32).tan());
    }
    t.push(0.0);
    t.push(0.0);
    for k in 1..=q {
        t.push((FRAC_PI_4 * k as f32 / q as f32).tan());
    }
    let n_t = t.len() as u32;
    for (n, u, v) in box_faces() {
        let first = m.pos.len() as u32;
        for (j, &tv) in t.iter().enumerate() {
            for (i, &tu) in t.iter().enumerate() {
                // The middle pair sits at ∓inner along that axis.
                let side = |k: usize| if k < t.len() / 2 { -1.0 } else { 1.0 };
                let iu = side(i) * (u * inner).abs().max_element();
                let iv = side(j) * (v * inner).abs().max_element();
                let base = n * (n * inner).abs().max_element() + u * iu + v * iv;
                let dir = (n + u * tu + v * tv).normalize();
                let p = base + dir * r;
                let w = (u * half).abs().max_element();
                let h = (v * half).abs().max_element();
                let pu = p.dot(u);
                let pv = p.dot(v);
                m.push(p, dir, [0.5 + pu / (2.0 * w), 0.5 - pv / (2.0 * h)]);
            }
        }
        m.grid(first, n_t, n_t);
    }
}

/// Cylinder (`top` = 1), frustum or cone (`top` = 0): top diameter = bottom x `top`.
fn add_frustum(m: &mut Mesh, half: Vec3, top: f32, s: u32) {
    let top = top.clamp(0.0, 1.0);
    let ring = |i: u32| {
        let a = i as f32 / s as f32 * TAU;
        (a.cos(), a.sin())
    };
    let first = m.pos.len() as u32;
    for (row, (y, k)) in [(-half.y, 1.0), (half.y, top)].into_iter().enumerate() {
        for i in 0..=s {
            let (c, sn) = ring(i);
            let along = Vec3::new(c * half.x * (top - 1.0), 2.0 * half.y, sn * half.z * (top - 1.0));
            let around = Vec3::new(-sn * half.x, 0.0, c * half.z);
            let n = along.cross(around);
            m.push(Vec3::new(c * half.x * k, y, sn * half.z * k), n, [i as f32 / s as f32, 1.0 - row as f32]);
        }
    }
    m.grid(first, s + 1, 2);
    add_disc(m, half, -half.y, 1.0, 0.0, Vec3::NEG_Y, s);
    if top > 0.0 {
        add_disc(m, half, half.y, top, 0.0, Vec3::Y, s);
    }
}

/// A flat ring (or disc when `inner` = 0) at height `y`, radii scaled by `k`.
fn add_disc(m: &mut Mesh, half: Vec3, y: f32, k: f32, inner: f32, n: Vec3, s: u32) {
    let first = m.pos.len() as u32;
    for rk in [inner, 1.0] {
        for i in 0..=s {
            let a = i as f32 / s as f32 * TAU;
            let (c, sn) = (a.cos() * rk, a.sin() * rk);
            m.push(Vec3::new(c * half.x * k, y, sn * half.z * k), n, [0.5 + c * 0.5, 0.5 + sn * 0.5]);
        }
    }
    m.grid(first, s + 1, 2);
}

/// Latitude/longitude grid of the ellipsoid with radii `r` for polar angles
/// `phi0..phi1` (0 = top), shifted up by `dy`.
fn add_lat_long(m: &mut Mesh, r: Vec3, phi0: f32, phi1: f32, rows: u32, s: u32, dy: f32, v0: f32, v1: f32) {
    let first = m.pos.len() as u32;
    for j in 0..=rows {
        let f = j as f32 / rows as f32;
        let phi = phi0 + (phi1 - phi0) * f;
        for i in 0..=s {
            let u = i as f32 / s as f32;
            let th = u * TAU;
            let d = Vec3::new(snap(phi.sin()) * th.cos(), snap(phi.cos()), snap(phi.sin()) * th.sin());
            m.push(d * r + Vec3::Y * dy, d / r, [u, v0 + (v1 - v0) * f]);
        }
    }
    m.grid(first, s + 1, rows + 1);
}

/// Exact zeros at poles and equators, so coinciding corners really coincide.
fn snap(x: f32) -> f32 {
    if x.abs() < 1e-6 {
        0.0
    } else {
        x
    }
}

fn add_sphere(m: &mut Mesh, half: Vec3, s: u32) {
    add_lat_long(m, half, 0.0, PI, (s / 2).max(2), s, 0.0, 0.0, 1.0);
}

/// Dome filling the size box: flat side at the bottom, top at the top.
fn add_half_sphere(m: &mut Mesh, half: Vec3, s: u32) {
    let r = Vec3::new(half.x, half.y * 2.0, half.z);
    add_lat_long(m, r, 0.0, FRAC_PI_2, (s / 4).max(2), s, -half.y, 0.0, 1.0);
    add_disc(m, half, -half.y, 1.0, 0.0, Vec3::NEG_Y, s);
}

/// Round ends of radius min(x, z) (vertically) on a straight middle.
fn add_capsule(m: &mut Mesh, half: Vec3, s: u32) {
    let rc = half.x.min(half.z).min(half.y);
    let r = Vec3::new(half.x, rc, half.z);
    let mid = half.y - rc;
    let rows = (s / 4).max(2);
    let vm = if half.y > 0.0 { 0.5 * mid / half.y } else { 0.0 };
    add_lat_long(m, r, 0.0, FRAC_PI_2, rows, s, mid, 0.0, 0.5 - vm);
    if mid > 0.0 {
        // The straight band between the two halves.
        let first = m.pos.len() as u32;
        for (y, v) in [(mid, 0.5 - vm), (-mid, 0.5 + vm)] {
            for i in 0..=s {
                let u = i as f32 / s as f32;
                let (c, sn) = ((u * TAU).cos(), (u * TAU).sin());
                m.push(Vec3::new(c * r.x, y, sn * r.z), Vec3::new(c / r.x, 0.0, sn / r.z), [u, v]);
            }
        }
        m.grid(first, s + 1, 2);
    }
    add_lat_long(m, r, FRAC_PI_2, PI, rows, s, -mid, 0.5 + vm, 1.0);
}

/// Ring lying flat: `half` x/z = outer radii, `ry` = tube radius vertically
/// (`half.y`), `rt` = tube radius across.
fn add_torus(m: &mut Mesh, half: Vec3, rt: f32, s: u32) {
    // At most 0.45 of the outer radius, so the hole never closes.
    let rt = rt.clamp(1e-5, 0.45 * half.x.min(half.z));
    let ry = half.y;
    let (big_x, big_z) = (half.x - rt, half.z - rt);
    let minor = (s / 2).max(6);
    let first = m.pos.len() as u32;
    for j in 0..=minor {
        let v = j as f32 / minor as f32;
        let phi = v * TAU;
        for i in 0..=s {
            let u = i as f32 / s as f32;
            let th = u * TAU;
            let d = Vec3::new(th.cos(), 0.0, th.sin());
            let p = Vec3::new(big_x * th.cos(), 0.0, big_z * th.sin()) + d * (rt * phi.cos()) + Vec3::Y * (ry * phi.sin());
            let n = d * (phi.cos() / rt) + Vec3::Y * (phi.sin() / ry);
            m.push(p, n, [u, v]);
        }
    }
    m.grid(first, s + 1, minor + 1);
}

/// Box whose top slopes from full height at -z down to the bottom at +z.
fn add_wedge(m: &mut Mesh, h: Vec3) {
    let p = |x: f32, y: f32, z: f32| Vec3::new(x * h.x, y * h.y, z * h.z);
    let quad = |m: &mut Mesh, c: [Vec3; 4], n: Vec3| {
        let i = m.push(c[0], n, [0.0, 1.0]);
        m.push(c[1], n, [1.0, 1.0]);
        m.push(c[2], n, [0.0, 0.0]);
        m.push(c[3], n, [1.0, 0.0]);
        m.grid(i, 2, 2);
    };
    quad(m, [p(-1., -1., 1.), p(1., -1., 1.), p(-1., -1., -1.), p(1., -1., -1.)], Vec3::NEG_Y);
    quad(m, [p(1., -1., -1.), p(-1., -1., -1.), p(1., 1., -1.), p(-1., 1., -1.)], Vec3::NEG_Z);
    let slope = Vec3::new(0.0, 2.0 * h.z, 2.0 * h.y);
    quad(m, [p(-1., -1., 1.), p(1., -1., 1.), p(-1., 1., -1.), p(1., 1., -1.)], slope);
    for x in [-1.0, 1.0] {
        let n = Vec3::X * x;
        let a = m.push(p(x, -1., -1.), n, [0.0, 1.0]);
        let b = m.push(p(x, -1., 1.), n, [1.0, 1.0]);
        let c = m.push(p(x, 1., -1.), n, [0.0, 0.0]);
        m.tri(a, b, c);
    }
}

/// Hollow cylinder with walls `w` thick.
fn add_tube(m: &mut Mesh, half: Vec3, w: f32, s: u32) {
    let inner = Vec3::new(half.x - w, half.y, half.z - w);
    for (r, out) in [(half, 1.0), (inner, -1.0)] {
        let first = m.pos.len() as u32;
        for (row, y) in [-half.y, half.y].into_iter().enumerate() {
            for i in 0..=s {
                let a = i as f32 / s as f32 * TAU;
                let n = Vec3::new(a.cos() / r.x, 0.0, a.sin() / r.z) * out;
                m.push(Vec3::new(a.cos() * r.x, y, a.sin() * r.z), n, [i as f32 / s as f32, 1.0 - row as f32]);
            }
        }
        m.grid(first, s + 1, 2);
    }
    // Ends: rings scaled so the inner edge meets the inner wall.
    for (y, n) in [(-half.y, Vec3::NEG_Y), (half.y, Vec3::Y)] {
        let first = m.pos.len() as u32;
        for r in [inner, half] {
            for i in 0..=s {
                let a = i as f32 / s as f32 * TAU;
                let (c, sn) = (a.cos(), a.sin());
                m.push(Vec3::new(c * r.x, y, sn * r.z), n, [0.5 + c * r.x / half.x * 0.5, 0.5 + sn * r.z / half.z * 0.5]);
            }
        }
        m.grid(first, s + 1, 2);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashMap;

    const ALL: [Shape; 10] = [
        Shape::Box,
        Shape::RoundedBox,
        Shape::Cylinder,
        Shape::Cone,
        Shape::Sphere,
        Shape::HalfSphere,
        Shape::Capsule,
        Shape::Torus,
        Shape::Wedge,
        Shape::Tube,
    ];

    fn opts() -> ShapeOpts {
        ShapeOpts { radius: Some(0.05), wall: Some(0.03), top: None, tube: None, segments: None, mesh: None }
    }

    /// Every edge (after welding equal positions) belongs to exactly two
    /// triangles, used once in each direction.
    fn watertight(m: &Mesh) -> Result<(), String> {
        let key = |i: u32| {
            let p = m.pos[i as usize];
            [(p[0] * 1e5).round() as i64, (p[1] * 1e5).round() as i64, (p[2] * 1e5).round() as i64]
        };
        let mut edges: HashMap<([i64; 3], [i64; 3]), i32> = HashMap::new();
        for t in m.idx.chunks(3) {
            for (a, b) in [(t[0], t[1]), (t[1], t[2]), (t[2], t[0])] {
                *edges.entry((key(a), key(b))).or_default() += 1;
            }
        }
        for (&(a, b), &n) in &edges {
            if n != 1 || edges.get(&(b, a)) != Some(&1) {
                return Err(format!("edge {a:?}->{b:?} used {n}, back {:?}", edges.get(&(b, a))));
            }
        }
        Ok(())
    }

    #[test]
    fn every_shape_is_sane_and_fills_its_box() {
        let half = Vec3::new(0.2, 0.15, 0.25);
        for shape in ALL {
            let m = build(shape, half, &opts());
            assert!(m.triangles() > 0, "{shape:?}");
            assert_eq!(m.pos.len(), m.nrm.len());
            assert_eq!(m.pos.len(), m.uv.len());
            assert!(m.idx.iter().all(|&i| (i as usize) < m.pos.len()), "{shape:?}");
            let (mut lo, mut hi) = (Vec3::splat(f32::MAX), Vec3::splat(f32::MIN));
            for (p, n) in m.pos.iter().zip(&m.nrm) {
                let (p, n) = (Vec3::from_array(*p), Vec3::from_array(*n));
                assert!(p.is_finite() && n.is_finite(), "{shape:?} NaN");
                assert!((n.length() - 1.0).abs() < 1e-4, "{shape:?} normal {n}");
                lo = lo.min(p);
                hi = hi.max(p);
            }
            assert!(m.uv.iter().all(|u| u[0].is_finite() && u[1].is_finite()));
            assert!((hi - half).abs().max_element() < 1e-3, "{shape:?} hi {hi}");
            assert!((lo + half).abs().max_element() < 1e-3, "{shape:?} lo {lo}");
            watertight(&m).unwrap_or_else(|e| panic!("{shape:?}: {e}"));
        }
    }

    #[test]
    fn counts_follow_segments() {
        let half = Vec3::splat(0.5);
        let o = |s| ShapeOpts { segments: Some(s), ..Default::default() };
        // Box: 6 faces x 4 corners, 12 triangles.
        let b = build(Shape::Box, half, &o(32));
        assert_eq!((b.pos.len(), b.triangles()), (24, 12));
        // Cylinder: side 2(s+1), two discs 2(s+1) each; s*2 + 2*s (centre rings drop one triangle each).
        let c = build(Shape::Cylinder, half, &o(16));
        assert_eq!(c.pos.len(), 6 * 17);
        assert_eq!(c.triangles(), 16 * 2 + 2 * 16);
        // Sphere: (s/2 + 1)(s+1) vertices; poles drop a triangle per segment.
        let s = build(Shape::Sphere, half, &o(16));
        assert_eq!(s.pos.len(), 9 * 17);
        assert_eq!(s.triangles(), 8 * 16 * 2 - 2 * 16);
        // Segments are clamped to 64.
        let big = build(Shape::Sphere, half, &o(500));
        assert_eq!(big.pos.len(), 33 * 65);
        // Default 32.
        assert_eq!(build(Shape::Torus, half, &ShapeOpts::default()).pos.len(), 17 * 33);
    }

    #[test]
    fn parts_read_the_new_fields_and_a_full_prop_builds_fast() {
        let names = ["box", "rounded_box", "cylinder", "cone", "sphere", "half_sphere", "capsule", "torus", "wedge", "tube"];
        let parts: Vec<crate::feature::Part> = (0..crate::feature::MAX_PARTS)
            .map(|i| {
                let json = format!(
                    r#"{{"shape":"{}","size":[0.2,0.1,0.2],"pos":[{},0,0],"radius":0.02,"top":0.6,"wall":0.01,"tube":0.03,"segments":64}}"#,
                    names[i % names.len()],
                    i as f32 * 0.3
                );
                serde_json::from_str(&json).expect("part reads")
            })
            .collect();
        assert_eq!(parts[1].geom.radius, Some(0.02));
        assert_eq!(parts[1].geom.segments(), 64);
        let back = serde_json::to_value(&parts[1]).unwrap();
        assert_eq!(back["shape"], "rounded_box");
        assert_eq!(back["segments"], 64);
        let refs: Vec<&crate::feature::Part> = parts.iter().collect();
        let t = std::time::Instant::now();
        let glb = crate::feature::group_glb(&refs);
        let ms = t.elapsed().as_secs_f64() * 1000.0;
        let scene = scene::load_bytes(&glb, "all", None, scene::LoadOptions::default()).expect("reads");
        println!("128 parts at 64 segments: {ms:.1} ms, {} triangles, {} KB", scene.report.triangles, glb.len() / 1024);
        assert!(scene.report.triangles > 50_000);
        assert!(ms < 2000.0, "{ms} ms");
    }

    #[test]
    fn flat_faces_stay_crisp_and_round_ones_smooth() {
        let half = Vec3::new(0.3, 0.2, 0.3);
        let rb = build(Shape::RoundedBox, half, &ShapeOpts { radius: Some(0.05), ..Default::default() });
        // A vertex in the middle of the top face points straight up.
        let top = rb.pos.iter().zip(&rb.nrm).filter(|(p, _)| p[1] > 0.19999 && p[0].abs() < 0.2501 && p[2].abs() < 0.2501);
        assert!(top.clone().count() > 0);
        assert!(top.into_iter().all(|(_, n)| n[1] > 0.9999));
        // Bevel vertices lean.
        assert!(rb.nrm.iter().any(|n| n[1] > 0.3 && n[1] < 0.95));
        // Cone: side normals tilt up; tip is a point.
        let cone = build(Shape::Cone, half, &ShapeOpts::default());
        assert!(cone.nrm.iter().any(|n| n[1] > 0.3 && n[1] < 0.9));
        // Frustum keeps a top disc.
        let fr = build(Shape::Cone, half, &ShapeOpts { top: Some(0.6), ..Default::default() });
        assert!(fr.triangles() > cone.triangles());
        // Rounded box with radius 0 is a plain box.
        assert_eq!(build(Shape::RoundedBox, half, &ShapeOpts::default()).triangles(), 12);
    }
}
