//! AI-first mesh modeling: `shape: "mesh"` parts (see `features/README.md`,
//! "自己建模").
//!
//! A part's `mesh` is a recipe, not a vertex dump: a base shape (box,
//! cylinder, sphere, grid, polygon, extrude, lathe, sweep, raw) and then an
//! ordered list of operations, like Blender's edit-mode tools and modifier
//! stack (see `docs/research/2026-12-11_blender-modeling-for-ai.md`). The
//! modeller is an AI that cannot see vertex numbers, so operations pick
//! faces by meaning: tags the base shapes give (`top`, `side`…) or that an
//! operation's `as` names, the face's direction, where its centre lies.
//! Everything is in metres. The same recipe always builds the same mesh;
//! [`report`] measures what it built (bounds, holes, flipped faces, volume,
//! every tag) so the AI can check its work in numbers.
//!
//! Internally the mesh is a polygon soup with shared vertices (`PMesh`),
//! faces wound counter-clockwise seen from outside; it becomes triangles
//! with crease-aware normals only at the end ([`to_mesh`]).

use glam::{Quat, Vec2, Vec3};
use serde::{Deserialize, Serialize};
use std::collections::{HashMap, HashSet};
use std::sync::{Arc, Mutex, OnceLock};

use crate::shapes::Mesh;

pub const MAX_OPS: usize = 64;
pub const MAX_TRIANGLES: usize = 200_000;
pub const MAX_POINTS: usize = 4096;
pub const MAX_SEGMENTS: u32 = 128;
pub const MAX_CUTS: u32 = 64;
pub const MAX_LEVELS: u32 = 4;
/// Longest any coordinate may reach (m), like a part's 50 m.
const MAX_EXTENT: f32 = 50.0;

type Res<T> = Result<T, String>;

// ---------------------------------------------------------------------------
// The recipe (JSON).

/// `mesh` of a `shape: "mesh"` part.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Recipe {
    pub base: Base,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub ops: Vec<Op>,
    /// Edges bent more than this (degrees) stay crisp; 0 = every face flat,
    /// 180 = everything smooth. Default 30.
    #[serde(default = "default_angle")]
    pub smooth_angle: f32,
}

fn default_angle() -> f32 {
    30.0
}
fn seg32() -> u32 {
    32
}
fn seg16() -> u32 {
    16
}
fn rings16() -> u32 {
    16
}
fn full_turn() -> f32 {
    360.0
}
fn one2() -> [f32; 2] {
    [1.0, 1.0]
}
fn yes() -> bool {
    true
}
fn one_u() -> u32 {
    1
}
fn onef() -> f32 {
    1.0
}
fn halff() -> f32 {
    0.5
}
fn weld_d() -> f32 {
    0.0005
}
fn all_sel() -> Sel {
    Sel::Name("all".into())
}

/// The shape a recipe starts from. Every one is in metres around the origin.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case", deny_unknown_fields)]
pub enum Base {
    /// Centred box. Tags `top` `bottom` `front`(+z) `back` `+x` `-x` (also
    /// `+y` `-y` `+z` `-z`). `cuts` = extra cuts along x, y, z (1 = halves).
    Box {
        size: [f32; 3],
        #[serde(default)]
        cuts: [u32; 3],
    },
    /// Upright, centred. Tags `top` `bottom` `side`; `cuts` = rings across
    /// the height.
    Cylinder {
        radius: f32,
        height: f32,
        #[serde(default = "seg32")]
        segments: u32,
        #[serde(default)]
        cuts: u32,
    },
    /// Centred UV sphere. Tag `surface`.
    Sphere {
        radius: f32,
        #[serde(default = "seg32")]
        segments: u32,
        #[serde(default = "rings16")]
        rings: u32,
    },
    /// Flat sheet on the XZ plane facing up (+y), centred. Tag `top`.
    Grid {
        size: [f32; 2],
        #[serde(default)]
        cuts: [u32; 2],
    },
    /// One flat face from an outline drawn on the XY plane (front view,
    /// x right, y up), facing +z. Concave is fine. Tag `front`.
    Polygon { points: Vec<[f32; 2]> },
    /// An outline drawn on the XY plane (front view) pushed out `depth`
    /// along z, centred. Tags `front` `back` `side`.
    Extrude { points: Vec<[f32; 2]>, depth: f32 },
    /// A side profile `[radius, height]` turned around the Y axis (cups,
    /// vases, bottles, shades). List it from the bottom up along the
    /// outside; a point at radius 0 closes the shape there. Open ends get
    /// caps (`bottom`, `top`) with `caps`. Tags `side` `top` `bottom`.
    Lathe {
        profile: Vec<[f32; 2]>,
        #[serde(default = "seg32")]
        segments: u32,
        /// Degrees turned (360 = all the way round; less leaves it open).
        #[serde(default = "full_turn")]
        angle: f32,
        #[serde(default = "yes")]
        caps: bool,
    },
    /// A cross-section carried along a 3D path (pipes, rails, cables,
    /// handles). `radius` makes a round section; `section` gives an outline
    /// `[x, y]` instead (x = to the path's side, y = its up). Tags `side`
    /// `start` `end`.
    Sweep {
        path: Vec<[f32; 3]>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        radius: Option<f32>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        section: Option<Vec<[f32; 2]>>,
        /// Points around a round section.
        #[serde(default = "seg16")]
        segments: u32,
        /// The path is a loop (a ring, a frame); no caps.
        #[serde(default)]
        closed: bool,
        /// Rounds the path's corners: points added per stretch (0 = sharp).
        #[serde(default)]
        smooth: u32,
        /// Section size at the start and at the end (tapering).
        #[serde(default = "one2")]
        scale: [f32; 2],
        /// Degrees the section turns from start to end.
        #[serde(default)]
        twist: f32,
        #[serde(default = "yes")]
        caps: bool,
    },
    /// Vertices and faces given directly (each face lists vertex numbers
    /// counter-clockwise seen from outside). No tags.
    Raw { vertices: Vec<[f32; 3]>, faces: Vec<Vec<u32>> },
}

/// Which faces an operation works on: `"all"`, a tag name, or a filter.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(untagged)]
pub enum Sel {
    Name(String),
    Where(Box<Where>),
}

/// A face filter; every given condition must hold.
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Where {
    /// Has this tag (`"all"`: any face).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tag: Option<String>,
    /// Faces this way (within `within` degrees).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub normal: Option<[f32; 3]>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub within: Option<f32>,
    /// The face's centre is at least this on every axis.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub min: Option<[f32; 3]>,
    /// The face's centre is at most this on every axis.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max: Option<[f32; 3]>,
    /// Leaves out faces with this tag.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub not: Option<String>,
}

/// One number for all three axes, or three.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(untagged)]
pub enum Scale3 {
    One(f32),
    Three([f32; 3]),
}

impl Scale3 {
    fn vec(self) -> Vec3 {
        match self {
            Scale3::One(s) => Vec3::splat(s),
            Scale3::Three(v) => Vec3::from_array(v),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Axis {
    X,
    Y,
    Z,
}

impl Axis {
    fn i(self) -> usize {
        self as usize
    }
}

fn axis_x() -> Axis {
    Axis::X
}
fn axis_y() -> Axis {
    Axis::Y
}

/// One step of the recipe.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "op", rename_all = "snake_case", deny_unknown_fields)]
pub enum Op {
    /// Pushes the faces out and builds walls from their edge (Blender E).
    /// `distance` along their average direction, or `offset` as a vector.
    /// `individual`: each face on its own. `as` names the moved faces; the
    /// walls are `<as>_side`.
    Extrude {
        faces: Sel,
        #[serde(default)]
        distance: f32,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        offset: Option<[f32; 3]>,
        #[serde(default)]
        individual: bool,
        #[serde(default, rename = "as", skip_serializing_if = "Option::is_none")]
        name: Option<String>,
    },
    /// Shrinks the faces inside their own edge by `thickness`, leaving a
    /// ring (Blender I); `depth` then raises (+) or sinks (−) the inner part.
    /// The inner faces keep their tags and get `as`; the ring is `<as>_ring`.
    Inset {
        faces: Sel,
        thickness: f32,
        #[serde(default)]
        depth: f32,
        #[serde(default)]
        individual: bool,
        #[serde(default, rename = "as", skip_serializing_if = "Option::is_none")]
        name: Option<String>,
    },
    /// Moves the faces' corners by `by` (m).
    Move { faces: Sel, by: [f32; 3] },
    /// Scales the faces' corners about `center` (default: the middle of
    /// their bounds). `by` = one number or three. `individual`: each
    /// connected patch about its own middle (four table feet each shrink in
    /// place instead of all moving towards the table's middle).
    Scale {
        faces: Sel,
        by: Scale3,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        center: Option<[f32; 3]>,
        #[serde(default)]
        individual: bool,
    },
    /// Turns the faces' corners by Euler XYZ degrees about `center`;
    /// `individual` as for `scale`.
    Rotate {
        faces: Sel,
        by: [f32; 3],
        #[serde(default, skip_serializing_if = "Option::is_none")]
        center: Option<[f32; 3]>,
        #[serde(default)]
        individual: bool,
    },
    /// Removes the faces (leaves a hole).
    Delete { faces: Sel },
    /// Turns the faces inside out.
    Flip { faces: Sel },
    /// Names the faces for later steps.
    Tag {
        faces: Sel,
        #[serde(rename = "as")]
        name: String,
    },
    /// Splits every face into four per level; `smooth` rounds the whole
    /// shape (Catmull–Clark, like Blender's Subdivision Surface).
    Subdivide {
        #[serde(default = "one_u")]
        levels: u32,
        #[serde(default = "yes")]
        smooth: bool,
    },
    /// Adds a mirrored copy across the plane through the origin, and joins
    /// the corners lying on that plane (within `merge` m).
    Mirror {
        #[serde(default = "axis_x")]
        axis: Axis,
        #[serde(default = "weld_d")]
        merge: f32,
    },
    /// `count` copies in all, each `offset` from the last; `merge` > 0
    /// joins touching corners.
    Array {
        count: u32,
        offset: [f32; 3],
        #[serde(default)]
        merge: f32,
    },
    /// Gives a sheet a thickness inward (`inner`, rim `rim`, or `<as>`,
    /// `<as>_rim`).
    Solidify {
        thickness: f32,
        #[serde(default, rename = "as", skip_serializing_if = "Option::is_none")]
        name: Option<String>,
    },
    /// Joins corners closer than `distance`.
    Weld {
        #[serde(default = "weld_d")]
        distance: f32,
    },
    /// Scales across `axis` from `from` at its low end to `to` at its high
    /// end (a tapered leg, a bottle neck).
    Taper {
        #[serde(default = "axis_y")]
        axis: Axis,
        #[serde(default = "onef")]
        from: f32,
        to: f32,
    },
    /// Turns the shape about `axis` by `angle` degrees from its low end to
    /// its high end.
    Twist {
        #[serde(default = "axis_y")]
        axis: Axis,
        angle: f32,
    },
    /// Relaxes the corners of the faces towards their neighbours.
    Smooth {
        #[serde(default = "all_sel")]
        faces: Sel,
        #[serde(default = "one_u")]
        iterations: u32,
        #[serde(default = "halff")]
        factor: f32,
    },
}

impl Op {
    fn name(&self) -> &'static str {
        match self {
            Op::Extrude { .. } => "extrude",
            Op::Inset { .. } => "inset",
            Op::Move { .. } => "move",
            Op::Scale { .. } => "scale",
            Op::Rotate { .. } => "rotate",
            Op::Delete { .. } => "delete",
            Op::Flip { .. } => "flip",
            Op::Tag { .. } => "tag",
            Op::Subdivide { .. } => "subdivide",
            Op::Mirror { .. } => "mirror",
            Op::Array { .. } => "array",
            Op::Solidify { .. } => "solidify",
            Op::Weld { .. } => "weld",
            Op::Taper { .. } => "taper",
            Op::Twist { .. } => "twist",
            Op::Smooth { .. } => "smooth",
        }
    }
}

// ---------------------------------------------------------------------------
// The polygon mesh.

#[derive(Debug, Clone, Default)]
struct Face {
    v: Vec<u32>,
    t: Vec<u16>,
}

#[derive(Debug, Clone, Default)]
struct PMesh {
    v: Vec<Vec3>,
    f: Vec<Face>,
    tags: Vec<String>,
}

impl PMesh {
    fn tag_id(&mut self, name: &str) -> u16 {
        if let Some(i) = self.tags.iter().position(|t| t == name) {
            return i as u16;
        }
        self.tags.push(name.to_string());
        (self.tags.len() - 1) as u16
    }

    fn vert(&mut self, p: Vec3) -> u32 {
        self.v.push(p);
        (self.v.len() - 1) as u32
    }

    fn face(&mut self, v: Vec<u32>, tags: &[&str]) {
        let t = tags.iter().map(|n| self.tag_id(n)).collect();
        self.f.push(Face { v, t });
    }

    /// Newell normal: length = twice the face's area.
    fn newell(&self, f: &Face) -> Vec3 {
        let mut n = Vec3::ZERO;
        for i in 0..f.v.len() {
            let a = self.v[f.v[i] as usize];
            let b = self.v[f.v[(i + 1) % f.v.len()] as usize];
            n += Vec3::new((a.y - b.y) * (a.z + b.z), (a.z - b.z) * (a.x + b.x), (a.x - b.x) * (a.y + b.y));
        }
        n
    }

    fn normal(&self, f: &Face) -> Vec3 {
        self.newell(f).normalize_or_zero()
    }

    fn area(&self, f: &Face) -> f32 {
        self.newell(f).length() * 0.5
    }

    fn centre(&self, f: &Face) -> Vec3 {
        f.v.iter().map(|&i| self.v[i as usize]).sum::<Vec3>() / f.v.len().max(1) as f32
    }

    fn tag_names(&self) -> String {
        let mut used: Vec<&str> = Vec::new();
        for f in &self.f {
            for &t in &f.t {
                let n = self.tags[t as usize].as_str();
                if !used.contains(&n) {
                    used.push(n);
                }
            }
        }
        if used.is_empty() { "(none)".into() } else { used.join(", ") }
    }

    fn select(&self, sel: &Sel) -> Res<Vec<usize>> {
        let w = match sel {
            Sel::Name(n) => Where { tag: Some(n.clone()), ..Default::default() },
            Sel::Where(w) => (**w).clone(),
        };
        let tag = |name: &Option<String>| -> Res<Option<u16>> {
            match name.as_deref() {
                None | Some("all") => Ok(None),
                Some(n) => match self.tags.iter().position(|t| t == n) {
                    Some(i) => Ok(Some(i as u16)),
                    None => Err(format!("no faces tagged {n:?}; tags now: {}", self.tag_names())),
                },
            }
        };
        let want = tag(&w.tag)?;
        let not = match w.not.as_deref() {
            None => None,
            Some(n) => self.tags.iter().position(|t| t == n).map(|i| i as u16),
        };
        let dir = w.normal.map(|n| Vec3::from_array(n).normalize_or_zero());
        if dir == Some(Vec3::ZERO) {
            return Err("normal [0, 0, 0] has no direction".into());
        }
        let cos = w.within.unwrap_or(45.0).clamp(0.0, 180.0).to_radians().cos();
        let lo = w.min.map(Vec3::from_array);
        let hi = w.max.map(Vec3::from_array);
        let out: Vec<usize> = (0..self.f.len())
            .filter(|&i| {
                let f = &self.f[i];
                if want.is_some_and(|t| !f.t.contains(&t)) || not.is_some_and(|t| f.t.contains(&t)) {
                    return false;
                }
                if let Some(d) = dir
                    && self.normal(f).dot(d) < cos - 1e-5
                {
                    return false;
                }
                let c = self.centre(f);
                if lo.is_some_and(|lo| c.cmplt(lo - 1e-5).any()) || hi.is_some_and(|hi| c.cmpgt(hi + 1e-5).any()) {
                    return false;
                }
                true
            })
            .collect();
        if out.is_empty() {
            return Err(format!("{} selects no faces; tags now: {}", describe(sel), self.tag_names()));
        }
        Ok(out)
    }

    /// Unique corners of the faces, in first-seen order.
    fn corners(&self, faces: &[usize]) -> Vec<u32> {
        let mut seen = HashSet::new();
        let mut out = Vec::new();
        for &f in faces {
            for &v in &self.f[f].v {
                if seen.insert(v) {
                    out.push(v);
                }
            }
        }
        out
    }

    /// Directed edges of `faces` that no other face of the set runs back
    /// along: the region's outline, each with the face it belongs to.
    fn outline(&self, faces: &[usize]) -> Vec<(u32, u32, usize)> {
        let mut edges = HashSet::new();
        for &f in faces {
            let v = &self.f[f].v;
            for i in 0..v.len() {
                edges.insert((v[i], v[(i + 1) % v.len()]));
            }
        }
        let mut out = Vec::new();
        for &f in faces {
            let v = &self.f[f].v;
            for i in 0..v.len() {
                let (a, b) = (v[i], v[(i + 1) % v.len()]);
                if !edges.contains(&(b, a)) {
                    out.push((a, b, f));
                }
            }
        }
        out
    }

    fn bounds(&self) -> (Vec3, Vec3) {
        let used = self.used();
        let mut lo = Vec3::splat(f32::MAX);
        let mut hi = Vec3::splat(f32::MIN);
        for (i, p) in self.v.iter().enumerate() {
            if used[i] {
                lo = lo.min(*p);
                hi = hi.max(*p);
            }
        }
        if lo.x > hi.x { (Vec3::ZERO, Vec3::ZERO) } else { (lo, hi) }
    }

    fn used(&self) -> Vec<bool> {
        let mut used = vec![false; self.v.len()];
        for f in &self.f {
            for &v in &f.v {
                used[v as usize] = true;
            }
        }
        used
    }

    /// Drops corners no face uses.
    fn compact(&mut self) {
        let used = self.used();
        let mut map = vec![u32::MAX; self.v.len()];
        let mut v = Vec::new();
        for (i, p) in self.v.iter().enumerate() {
            if used[i] {
                map[i] = v.len() as u32;
                v.push(*p);
            }
        }
        self.v = v;
        for f in &mut self.f {
            for x in &mut f.v {
                *x = map[*x as usize];
            }
        }
    }

    /// Joins corners closer than `d` (only those `pick` allows), then drops
    /// faces that collapsed and pairs of faces that cancel out.
    fn weld(&mut self, d: f32, pick: impl Fn(Vec3) -> bool) {
        let d = d.max(1e-7);
        let cell = |p: Vec3| ((p / d).floor()).as_ivec3();
        let mut grid: HashMap<glam::IVec3, Vec<u32>> = HashMap::new();
        let mut map: Vec<u32> = (0..self.v.len() as u32).collect();
        let used = self.used();
        for i in 0..self.v.len() {
            let p = self.v[i];
            if !used[i] || !pick(p) {
                continue;
            }
            let c = cell(p);
            let mut found = None;
            'search: for dx in -1..=1 {
                for dy in -1..=1 {
                    for dz in -1..=1 {
                        if let Some(list) = grid.get(&(c + glam::IVec3::new(dx, dy, dz))) {
                            for &j in list {
                                if self.v[j as usize].distance(p) <= d {
                                    found = Some(j);
                                    break 'search;
                                }
                            }
                        }
                    }
                }
            }
            match found {
                Some(j) => map[i] = j,
                None => grid.entry(c).or_default().push(i as u32),
            }
        }
        for f in &mut self.f {
            for x in &mut f.v {
                *x = map[*x as usize];
            }
        }
        self.clean();
    }

    /// Removes repeated corners in a face, faces left with fewer than three,
    /// and faces that exactly cover each other (both, when they face
    /// opposite ways: the seam of a mirror).
    fn clean(&mut self) {
        for f in &mut self.f {
            let mut v: Vec<u32> = Vec::with_capacity(f.v.len());
            for &x in &f.v {
                if v.last() != Some(&x) {
                    v.push(x);
                }
            }
            while v.len() > 1 && v.first() == v.last() {
                v.pop();
            }
            f.v = v;
        }
        self.f.retain(|f| {
            let set: HashSet<u32> = f.v.iter().copied().collect();
            f.v.len() >= 3 && set.len() == f.v.len()
        });
        let key = |f: &Face| {
            let mut k = f.v.clone();
            k.sort_unstable();
            k
        };
        let mut groups: HashMap<Vec<u32>, Vec<usize>> = HashMap::new();
        for (i, f) in self.f.iter().enumerate() {
            groups.entry(key(f)).or_default().push(i);
        }
        let mut drop = HashSet::new();
        for list in groups.values() {
            if list.len() < 2 {
                continue;
            }
            let n0 = self.newell(&self.f[list[0]]);
            let opposite = list.iter().skip(1).any(|&i| self.newell(&self.f[i]).dot(n0) < 0.0);
            let skip = if opposite { 0 } else { 1 };
            drop.extend(list.iter().skip(skip).copied());
        }
        if !drop.is_empty() {
            let mut i = 0;
            self.f.retain(|_| {
                i += 1;
                !drop.contains(&(i - 1))
            });
        }
    }

    fn flip_all(&mut self) {
        for f in &mut self.f {
            f.v.reverse();
        }
    }

    /// Edge counts: (open, non-manifold, flipped).
    fn edge_problems(&self) -> (usize, usize, usize) {
        let mut directed: HashMap<(u32, u32), u32> = HashMap::new();
        for f in &self.f {
            for i in 0..f.v.len() {
                *directed.entry((f.v[i], f.v[(i + 1) % f.v.len()])).or_default() += 1;
            }
        }
        let mut undirected: HashMap<(u32, u32), (u32, u32)> = HashMap::new();
        for (&(a, b), &n) in &directed {
            let e = undirected.entry((a.min(b), a.max(b))).or_default();
            if a < b { e.0 += n } else { e.1 += n }
        }
        let (mut open, mut many, mut flipped) = (0, 0, 0);
        for &(fw, bw) in undirected.values() {
            match (fw, bw) {
                (1, 1) => {}
                (1, 0) | (0, 1) => open += 1,
                (f, b) if f + b > 2 => many += 1,
                _ => flipped += 1,
            }
        }
        (open, many, flipped)
    }

    /// Signed volume (positive when the faces point out).
    fn volume(&self) -> f32 {
        let mut vol = 0.0;
        for f in &self.f {
            let a = self.v[f.v[0] as usize];
            for i in 1..f.v.len() - 1 {
                let b = self.v[f.v[i] as usize];
                let c = self.v[f.v[i + 1] as usize];
                vol += a.dot(b.cross(c)) / 6.0;
            }
        }
        vol
    }

    /// A closed shape whose faces point inward is turned outward.
    fn orient(&mut self) {
        let (open, many, flipped) = self.edge_problems();
        if open == 0 && many == 0 && flipped == 0 && self.volume() < 0.0 {
            self.flip_all();
        }
    }

    fn triangles(&self) -> usize {
        self.f.iter().map(|f| f.v.len().saturating_sub(2)).sum()
    }
}

fn describe(sel: &Sel) -> String {
    match sel {
        Sel::Name(n) => format!("faces {n:?}"),
        Sel::Where(w) => format!("faces {}", serde_json::to_string(w).unwrap_or_default()),
    }
}

// ---------------------------------------------------------------------------
// Base shapes.

fn ccw(points: &[[f32; 2]]) -> Res<Vec<Vec2>> {
    let mut p: Vec<Vec2> = Vec::new();
    for q in points {
        let q = Vec2::from_array(*q);
        if p.last().is_none_or(|l: &Vec2| l.distance(q) > 1e-6) {
            p.push(q);
        }
    }
    while p.len() > 1 && p[0].distance(p[p.len() - 1]) <= 1e-6 {
        p.pop();
    }
    if p.len() < 3 {
        return Err("an outline needs at least 3 different points".into());
    }
    let area: f32 = (0..p.len()).map(|i| p[i].perp_dot(p[(i + 1) % p.len()])).sum::<f32>() * 0.5;
    if area.abs() < 1e-9 {
        return Err("the outline has no area (its points are on one line)".into());
    }
    if area < 0.0 {
        p.reverse();
    }
    Ok(p)
}

/// A grid of quads on one side of a box (or a sheet): `o` + `u`·s + `v`·t
/// for s, t in −1..1, `n` = how many pieces along u and v.
fn add_sheet(m: &mut PMesh, o: Vec3, u: Vec3, v: Vec3, n: [u32; 2], tags: &[&str]) {
    let (nu, nv) = (n[0].max(1), n[1].max(1));
    let first = m.v.len() as u32;
    for j in 0..=nv {
        for i in 0..=nu {
            let s = i as f32 / nu as f32 * 2.0 - 1.0;
            let t = j as f32 / nv as f32 * 2.0 - 1.0;
            m.vert(o + u * s + v * t);
        }
    }
    let at = |i: u32, j: u32| first + j * (nu + 1) + i;
    for j in 0..nv {
        for i in 0..nu {
            m.face(vec![at(i, j), at(i + 1, j), at(i + 1, j + 1), at(i, j + 1)], tags);
        }
    }
}

fn base_box(size: [f32; 3], cuts: [u32; 3]) -> PMesh {
    let h = Vec3::from_array(size) * 0.5;
    let n = |a: usize| cuts[a] + 1;
    let mut m = PMesh::default();
    let (x, y, z) = (Vec3::X * h.x, Vec3::Y * h.y, Vec3::Z * h.z);
    add_sheet(&mut m, y, z, x, [n(2), n(0)], &["top", "+y"]);
    add_sheet(&mut m, -y, x, z, [n(0), n(2)], &["bottom", "-y"]);
    add_sheet(&mut m, x, y, z, [n(1), n(2)], &["+x"]);
    add_sheet(&mut m, -x, z, y, [n(2), n(1)], &["-x"]);
    add_sheet(&mut m, z, x, y, [n(0), n(1)], &["front", "+z"]);
    add_sheet(&mut m, -z, y, x, [n(1), n(0)], &["back", "-z"]);
    m.weld(1e-6 * (1.0 + h.max_element()), |_| true);
    m
}

/// `profile` points `[r, y]` turned around Y; see [`Base::Lathe`].
fn lathe(profile: &[Vec2], segments: u32, angle: f32, caps: bool, side: &str) -> Res<PMesh> {
    if profile.len() < 2 {
        return Err("a lathe profile needs at least 2 points".into());
    }
    if profile.iter().any(|p| p.x < -1e-6) {
        return Err("lathe profile radius (first number) must be 0 or more".into());
    }
    let full = angle >= 359.999;
    let cols = if full { segments } else { segments + 1 };
    let mut m = PMesh::default();
    let mut rows: Vec<Vec<u32>> = Vec::new();
    for p in profile {
        if p.x <= 1e-6 {
            let pole = m.vert(Vec3::new(0.0, p.y, 0.0));
            rows.push(vec![pole; cols as usize]);
        } else {
            let row = (0..cols)
                .map(|j| {
                    let a = (angle.to_radians()) * j as f32 / segments as f32;
                    m.vert(Vec3::new(p.x * a.sin(), p.y, p.x * a.cos()))
                })
                .collect();
            rows.push(row);
        }
    }
    let wrap = |j: u32| if full { j % cols } else { j };
    for i in 0..rows.len() - 1 {
        for j in 0..segments {
            let (j0, j1) = (wrap(j) as usize, wrap(j + 1) as usize);
            m.face(vec![rows[i][j0], rows[i][j1], rows[i + 1][j1], rows[i + 1][j0]], &[side]);
        }
    }
    let last = rows.len() - 1;
    if caps && full {
        if profile[0].x > 1e-6 {
            let mut ring = rows[0].clone();
            ring.reverse();
            m.face(ring, &["bottom"]);
        }
        if profile[last].x > 1e-6 {
            m.face(rows[last].clone(), &["top"]);
        }
    }
    m.clean();
    Ok(m)
}

fn catmull_rom(p: &[Vec3], closed: bool, per: u32) -> Vec<Vec3> {
    if per == 0 || p.len() < 3 {
        return p.to_vec();
    }
    let n = p.len();
    let at = |i: isize| -> Vec3 {
        if closed { p[i.rem_euclid(n as isize) as usize] } else { p[i.clamp(0, n as isize - 1) as usize] }
    };
    let stretches = if closed { n } else { n - 1 };
    let mut out = Vec::new();
    for s in 0..stretches as isize {
        let (p0, p1, p2, p3) = (at(s - 1), at(s), at(s + 1), at(s + 2));
        for k in 0..=per {
            let t = k as f32 / (per + 1) as f32;
            let (t2, t3) = (t * t, t * t * t);
            out.push(
                0.5 * ((2.0 * p1) + (-p0 + p2) * t + (2.0 * p0 - 5.0 * p1 + 4.0 * p2 - p3) * t2 + (-p0 + 3.0 * p1 - 3.0 * p2 + p3) * t3),
            );
        }
    }
    if !closed {
        out.push(p[n - 1]);
    }
    out
}

#[allow(clippy::too_many_arguments)]
fn sweep(path: &[[f32; 3]], radius: Option<f32>, section: Option<&[[f32; 2]]>, segments: u32, closed: bool, smooth: u32, scale: [f32; 2], twist: f32, caps: bool) -> Res<PMesh> {
    let mut pts: Vec<Vec3> = Vec::new();
    for p in path {
        let p = Vec3::from_array(*p);
        if pts.last().is_none_or(|l: &Vec3| l.distance(p) > 1e-6) {
            pts.push(p);
        }
    }
    if closed && pts.len() > 2 && pts[0].distance(pts[pts.len() - 1]) <= 1e-6 {
        pts.pop();
    }
    if pts.len() < 2 || (closed && pts.len() < 3) {
        return Err("a sweep path needs at least 2 different points (3 when closed)".into());
    }
    let pts = catmull_rom(&pts, closed, smooth);
    let sec: Vec<Vec2> = match (radius, section) {
        (_, Some(s)) => ccw(s)?,
        (Some(r), None) => (0..segments).map(|k| Vec2::from_angle(std::f32::consts::TAU * k as f32 / segments as f32) * r).collect(),
        (None, None) => return Err("a sweep needs radius or section".into()),
    };
    let n = pts.len();
    let tangent = |i: usize| -> Vec3 {
        let (a, b) = if closed {
            (pts[(i + n - 1) % n], pts[(i + 1) % n])
        } else {
            (pts[i.saturating_sub(1)], pts[(i + 1).min(n - 1)])
        };
        (b - a).normalize_or(Vec3::Z)
    };
    // Rotation-minimising frames (parallel transport).
    let t0 = tangent(0);
    let mut up = Vec3::Y - t0 * t0.dot(Vec3::Y);
    if up.length() < 1e-3 {
        up = Vec3::Z - t0 * t0.dot(Vec3::Z);
    }
    let mut frames = vec![(t0, up.normalize())];
    for i in 1..n {
        let (pt, pn) = frames[i - 1];
        let t = tangent(i);
        let q = Quat::from_rotation_arc(pt, t);
        let nn = (q * pn - t * t.dot(q * pn)).normalize_or(pn);
        frames.push((t, nn));
    }
    // Arc length for scale and twist along the path.
    let mut len = vec![0.0f32; n];
    for i in 1..n {
        len[i] = len[i - 1] + pts[i].distance(pts[i - 1]);
    }
    let total = if closed { len[n - 1] + pts[n - 1].distance(pts[0]) } else { len[n - 1] }.max(1e-6);
    // A closed loop's frames come back turned: spread the difference.
    let mut fix = 0.0;
    if closed {
        let (tl, nl) = frames[n - 1];
        let q = Quat::from_rotation_arc(tl, frames[0].0);
        let back = q * nl;
        let (t0, n0) = frames[0];
        let b0 = t0.cross(n0);
        fix = -back.dot(b0).atan2(back.dot(n0));
    }
    let mut m = PMesh::default();
    let mut rings: Vec<Vec<u32>> = Vec::new();
    for i in 0..n {
        let s = len[i] / total;
        let (t, nrm) = frames[i];
        let turn = (twist.to_radians() + fix) * s;
        let nrm = Quat::from_axis_angle(t, turn) * nrm;
        let b = t.cross(nrm);
        let k = scale[0] + (scale[1] - scale[0]) * s;
        let ring = sec.iter().map(|q| m.vert(pts[i] + (b * q.x + nrm * q.y) * k)).collect();
        rings.push(ring);
    }
    let segs = if closed { n } else { n - 1 };
    let c = sec.len();
    for i in 0..segs {
        let (r0, r1) = (&rings[i], &rings[(i + 1) % n]);
        for k in 0..c {
            let k1 = (k + 1) % c;
            m.f.push(Face { v: vec![r0[k], r1[k], r1[k1], r0[k1]], t: vec![] });
        }
    }
    let side = m.tag_id("side");
    for f in &mut m.f {
        f.t.push(side);
    }
    if caps && !closed {
        m.face(rings[0].clone(), &["start"]);
        let mut end = rings[n - 1].clone();
        end.reverse();
        m.face(end, &["end"]);
    }
    m.clean();
    Ok(m)
}

fn base(b: &Base) -> Res<PMesh> {
    let pos = |v: f32, what: &str| -> Res<()> {
        if v.is_finite() && v > 0.0 && v <= MAX_EXTENT {
            Ok(())
        } else {
            Err(format!("{what} must be more than 0 and at most {MAX_EXTENT} m"))
        }
    };
    let segs = |s: u32| -> Res<u32> {
        if (3..=MAX_SEGMENTS).contains(&s) { Ok(s) } else { Err(format!("segments 3–{MAX_SEGMENTS}")) }
    };
    let cuts = |c: u32| -> Res<()> {
        if c <= MAX_CUTS { Ok(()) } else { Err(format!("cuts 0–{MAX_CUTS}")) }
    };
    let pts2 = |p: &[[f32; 2]]| -> Res<()> {
        if p.len() > MAX_POINTS || p.iter().flatten().any(|v| !v.is_finite() || v.abs() > MAX_EXTENT) {
            return Err(format!("at most {MAX_POINTS} points, each within ±{MAX_EXTENT} m"));
        }
        Ok(())
    };
    let mut m = match b {
        Base::Box { size, cuts: c } => {
            for s in size {
                pos(*s, "box size")?;
            }
            for k in c {
                cuts(*k)?;
            }
            base_box(*size, *c)
        }
        Base::Cylinder { radius, height, segments, cuts: c } => {
            pos(*radius, "radius")?;
            pos(*height, "height")?;
            cuts(*c)?;
            let prof: Vec<Vec2> = (0..=c + 1).map(|i| Vec2::new(*radius, -height * 0.5 + height * i as f32 / (c + 1) as f32)).collect();
            lathe(&prof, segs(*segments)?, 360.0, true, "side")?
        }
        Base::Sphere { radius, segments, rings } => {
            pos(*radius, "radius")?;
            let rings = (*rings).clamp(2, MAX_SEGMENTS);
            let prof: Vec<Vec2> = (0..=rings)
                .map(|i| {
                    let a = -std::f32::consts::FRAC_PI_2 + std::f32::consts::PI * i as f32 / rings as f32;
                    let r = if i == 0 || i == rings { 0.0 } else { radius * a.cos() };
                    Vec2::new(r, radius * a.sin())
                })
                .collect();
            lathe(&prof, segs(*segments)?, 360.0, true, "surface")?
        }
        Base::Grid { size, cuts: c } => {
            pos(size[0], "grid size")?;
            pos(size[1], "grid size")?;
            cuts(c[0])?;
            cuts(c[1])?;
            let mut m = PMesh::default();
            add_sheet(&mut m, Vec3::ZERO, Vec3::Z * size[1] * 0.5, Vec3::X * size[0] * 0.5, [c[1] + 1, c[0] + 1], &["top"]);
            m
        }
        Base::Polygon { points } => {
            pts2(points)?;
            let p = ccw(points)?;
            let mut m = PMesh::default();
            let v = p.iter().map(|q| m.vert(Vec3::new(q.x, q.y, 0.0))).collect();
            m.face(v, &["front"]);
            m
        }
        Base::Extrude { points, depth } => {
            pts2(points)?;
            pos(*depth, "extrude depth")?;
            let p = ccw(points)?;
            let h = depth * 0.5;
            let mut m = PMesh::default();
            let front: Vec<u32> = p.iter().map(|q| m.vert(Vec3::new(q.x, q.y, h))).collect();
            let back: Vec<u32> = p.iter().map(|q| m.vert(Vec3::new(q.x, q.y, -h))).collect();
            m.face(front.clone(), &["front"]);
            let mut b = back.clone();
            b.reverse();
            m.face(b, &["back"]);
            for i in 0..p.len() {
                let j = (i + 1) % p.len();
                m.face(vec![front[j], front[i], back[i], back[j]], &["side"]);
            }
            m
        }
        Base::Lathe { profile, segments, angle, caps } => {
            pts2(profile)?;
            if !(angle.is_finite() && *angle > 0.0 && *angle <= 360.0) {
                return Err("lathe angle more than 0 and at most 360 degrees".into());
            }
            let prof: Vec<Vec2> = profile.iter().map(|p| Vec2::from_array(*p)).collect();
            lathe(&prof, segs(*segments)?, *angle, *caps, "side")?
        }
        Base::Sweep { path, radius, section, segments, closed, smooth, scale, twist, caps } => {
            if path.len() > MAX_POINTS || path.iter().flatten().any(|v| !v.is_finite() || v.abs() > MAX_EXTENT) {
                return Err(format!("sweep path: at most {MAX_POINTS} points within ±{MAX_EXTENT} m"));
            }
            if let Some(r) = radius {
                pos(*r, "sweep radius")?;
            }
            if let Some(s) = section {
                pts2(s)?;
            }
            if *smooth > 16 {
                return Err("sweep smooth 0–16".into());
            }
            if !(scale.iter().all(|s| s.is_finite() && *s >= 0.0 && *s <= 100.0) && twist.is_finite()) {
                return Err("sweep scale 0–100, twist a number of degrees".into());
            }
            sweep(path, *radius, section.as_deref(), segs(*segments)?, *closed, *smooth, *scale, *twist, *caps)?
        }
        Base::Raw { vertices, faces } => {
            if vertices.len() > 65_536 || vertices.iter().flatten().any(|v| !v.is_finite() || v.abs() > MAX_EXTENT) {
                return Err(format!("raw: at most 65536 vertices within ±{MAX_EXTENT} m"));
            }
            let mut m = PMesh { v: vertices.iter().map(|p| Vec3::from_array(*p)).collect(), ..Default::default() };
            for (i, f) in faces.iter().enumerate() {
                if f.len() < 3 || f.iter().any(|&x| x as usize >= vertices.len()) {
                    return Err(format!("raw face {i}: needs 3 or more vertex numbers below {}", vertices.len()));
                }
                m.f.push(Face { v: f.clone(), t: vec![] });
            }
            m.clean();
            m
        }
    };
    m.orient();
    Ok(m)
}

// ---------------------------------------------------------------------------
// Operations.

fn name_tag(m: &mut PMesh, name: &Option<String>, suffix: &str) -> Option<u16> {
    name.as_ref().map(|n| m.tag_id(&format!("{n}{suffix}")))
}

fn extrude_region(m: &mut PMesh, faces: &[usize], d: Vec3, name: &Option<String>) {
    let outline = m.outline(faces);
    let mut map: HashMap<u32, u32> = HashMap::new();
    for v in m.corners(faces) {
        let p = m.v[v as usize] + d;
        map.insert(v, m.vert(p));
    }
    let side = name_tag(m, name, "_side");
    let cap = name_tag(m, name, "");
    for (a, b, _) in outline {
        m.f.push(Face { v: vec![a, b, map[&b], map[&a]], t: side.into_iter().collect() });
    }
    for &f in faces {
        for x in &mut m.f[f].v {
            *x = map[x];
        }
        if let Some(c) = cap
            && !m.f[f].t.contains(&c)
        {
            m.f[f].t.push(c);
        }
    }
}

fn inset_region(m: &mut PMesh, faces: &[usize], thickness: f32, depth: f32, name: &Option<String>) {
    let outline = m.outline(faces);
    let region_n: Vec3 = faces.iter().map(|&f| m.newell(&m.f[f])).sum::<Vec3>().normalize_or(Vec3::Y);
    // Inward directions of the outline edges at each corner.
    let mut dirs: HashMap<u32, (Vec3, Vec3)> = HashMap::new();
    for &(a, b, f) in &outline {
        let n = m.normal(&m.f[f]);
        let e = (m.v[b as usize] - m.v[a as usize]).normalize_or_zero();
        let inward = n.cross(e).normalize_or_zero();
        dirs.entry(a).or_default().1 += inward;
        dirs.entry(b).or_default().0 += inward;
    }
    let mut map: HashMap<u32, u32> = HashMap::new();
    for (&v, &(din, dout)) in &dirs {
        let (din, dout) = (din.normalize_or(dout), dout.normalize_or(din));
        let mid = (din + dout).normalize_or(din);
        let len = thickness / mid.dot(din).max(0.25);
        let p = m.v[v as usize] + mid * len + region_n * depth;
        map.insert(v, m.vert(p));
    }
    // Corners inside the region just rise or sink with it.
    for v in m.corners(faces) {
        if !map.contains_key(&v) {
            m.v[v as usize] += region_n * depth;
        }
    }
    let ring = name_tag(m, name, "_ring");
    let cap = name_tag(m, name, "");
    for (a, b, _) in outline {
        m.f.push(Face { v: vec![a, b, map[&b], map[&a]], t: ring.into_iter().collect() });
    }
    for &f in faces {
        for x in &mut m.f[f].v {
            if let Some(&y) = map.get(x) {
                *x = y;
            }
        }
        if let Some(c) = cap
            && !m.f[f].t.contains(&c)
        {
            m.f[f].t.push(c);
        }
    }
}

fn subdivide(m: &PMesh, smooth: bool) -> PMesh {
    let key = |a: u32, b: u32| (a.min(b), a.max(b));
    let mut edge_faces: HashMap<(u32, u32), Vec<usize>> = HashMap::new();
    for (fi, f) in m.f.iter().enumerate() {
        for i in 0..f.v.len() {
            edge_faces.entry(key(f.v[i], f.v[(i + 1) % f.v.len()])).or_default().push(fi);
        }
    }
    let fp: Vec<Vec3> = m.f.iter().map(|f| m.centre(f)).collect();
    let mut out = PMesh { tags: m.tags.clone(), ..Default::default() };
    // Corner points.
    let mut vfaces: Vec<Vec<usize>> = vec![Vec::new(); m.v.len()];
    for (fi, f) in m.f.iter().enumerate() {
        for &v in &f.v {
            vfaces[v as usize].push(fi);
        }
    }
    let mut vedges: Vec<Vec<(u32, u32)>> = vec![Vec::new(); m.v.len()];
    for &e in edge_faces.keys() {
        vedges[e.0 as usize].push(e);
        vedges[e.1 as usize].push(e);
    }
    for (i, p) in m.v.iter().enumerate() {
        let p = *p;
        let np = if !smooth || vfaces[i].is_empty() {
            p
        } else {
            let border: Vec<&(u32, u32)> = vedges[i].iter().filter(|e| edge_faces[*e].len() != 2).collect();
            if border.is_empty() {
                let n = vedges[i].len() as f32;
                let f = vfaces[i].iter().map(|&f| fp[f]).sum::<Vec3>() / vfaces[i].len() as f32;
                let r = vedges[i].iter().map(|e| (m.v[e.0 as usize] + m.v[e.1 as usize]) * 0.5).sum::<Vec3>() / n;
                (f + 2.0 * r + (n - 3.0) * p) / n
            } else if border.len() == 2 {
                let other = |e: &(u32, u32)| if e.0 as usize == i { m.v[e.1 as usize] } else { m.v[e.0 as usize] };
                (6.0 * p + other(border[0]) + other(border[1])) / 8.0
            } else {
                p
            }
        };
        out.vert(np);
    }
    let mut epoint: HashMap<(u32, u32), u32> = HashMap::new();
    let mut keys: Vec<&(u32, u32)> = edge_faces.keys().collect();
    keys.sort_unstable();
    for e in keys {
        let fs = &edge_faces[e];
        let mid = (m.v[e.0 as usize] + m.v[e.1 as usize]) * 0.5;
        let p = if smooth && fs.len() == 2 { (mid * 2.0 + fp[fs[0]] + fp[fs[1]]) * 0.25 } else { mid };
        epoint.insert(*e, out.vert(p));
    }
    for (fi, f) in m.f.iter().enumerate() {
        let c = out.vert(fp[fi]);
        let n = f.v.len();
        for i in 0..n {
            let (prev, v, next) = (f.v[(i + n - 1) % n], f.v[i], f.v[(i + 1) % n]);
            out.f.push(Face { v: vec![v, epoint[&key(v, next)], c, epoint[&key(prev, v)]], t: f.t.clone() });
        }
    }
    out
}

fn vertex_normals(m: &PMesh) -> Vec<Vec3> {
    let mut n = vec![Vec3::ZERO; m.v.len()];
    for f in &m.f {
        let fnrm = m.newell(f);
        for &v in &f.v {
            n[v as usize] += fnrm;
        }
    }
    n.into_iter().map(|v| v.normalize_or_zero()).collect()
}

fn solidify(m: &mut PMesh, t: f32, name: &Option<String>) {
    let all: Vec<usize> = (0..m.f.len()).collect();
    let outline = m.outline(&all);
    let vn = vertex_normals(m);
    let base = m.v.len() as u32;
    for i in 0..m.v.len() {
        let p = m.v[i] - vn[i] * t;
        m.v.push(p);
    }
    let inner = m.tag_id(name.as_deref().unwrap_or("inner"));
    let rim = m.tag_id(&name.as_ref().map_or("rim".to_string(), |n| format!("{n}_rim")));
    let copies: Vec<Face> = m
        .f
        .iter()
        .map(|f| {
            let mut v: Vec<u32> = f.v.iter().map(|x| x + base).collect();
            v.reverse();
            Face { v, t: vec![inner] }
        })
        .collect();
    m.f.extend(copies);
    for (a, b, _) in outline {
        m.f.push(Face { v: vec![b, a, a + base, b + base], t: vec![rim] });
    }
}

fn deform(m: &mut PMesh, axis: Axis, f: impl Fn(f32, Vec3, Vec3) -> Vec3) {
    let (lo, hi) = m.bounds();
    let c = (lo + hi) * 0.5;
    let k = axis.i();
    let span = (hi[k] - lo[k]).max(1e-6);
    for p in &mut m.v {
        let s = ((p[k] - lo[k]) / span).clamp(0.0, 1.0);
        *p = f(s, *p, c);
    }
}

fn apply(m: &mut PMesh, op: &Op) -> Res<()> {
    let finite3 = |v: &[f32; 3]| v.iter().all(|x| x.is_finite() && x.abs() <= MAX_EXTENT);
    match op {
        Op::Extrude { faces, distance, offset, individual, name } => {
            let sel = m.select(faces)?;
            if !distance.is_finite() || offset.is_some_and(|o| !finite3(&o)) {
                return Err("distance / offset must be numbers".into());
            }
            if *distance == 0.0 && offset.is_none_or(|o| Vec3::from_array(o) == Vec3::ZERO) {
                return Err("extrude needs a distance or an offset".into());
            }
            let groups: Vec<Vec<usize>> = if *individual { sel.iter().map(|&f| vec![f]).collect() } else { vec![sel] };
            for g in groups {
                let d = match offset {
                    Some(o) => Vec3::from_array(*o),
                    None => g.iter().map(|&f| m.newell(&m.f[f])).sum::<Vec3>().normalize_or(Vec3::Y) * *distance,
                };
                extrude_region(m, &g, d, name);
            }
        }
        Op::Inset { faces, thickness, depth, individual, name } => {
            let sel = m.select(faces)?;
            if !(thickness.is_finite() && *thickness > 0.0 && depth.is_finite()) {
                return Err("inset thickness more than 0, depth a number".into());
            }
            let groups: Vec<Vec<usize>> = if *individual { sel.iter().map(|&f| vec![f]).collect() } else { vec![sel] };
            for g in groups {
                inset_region(m, &g, *thickness, *depth, name);
            }
        }
        Op::Move { faces, by } => {
            let sel = m.select(faces)?;
            if !finite3(by) {
                return Err("move by: three numbers".into());
            }
            for v in m.corners(&sel) {
                m.v[v as usize] += Vec3::from_array(*by);
            }
        }
        Op::Scale { faces, by, center, individual } => {
            let sel = m.select(faces)?;
            let s = by.vec();
            if !s.is_finite() || s.abs().max_element() > 100.0 {
                return Err("scale by: numbers up to 100".into());
            }
            for vs in patches(m, &sel, *individual) {
                let c = centre_of(m, &vs, center);
                for v in vs {
                    let p = &mut m.v[v as usize];
                    *p = c + (*p - c) * s;
                }
            }
        }
        Op::Rotate { faces, by, center, individual } => {
            let sel = m.select(faces)?;
            if !by.iter().all(|x| x.is_finite()) {
                return Err("rotate by: three numbers (degrees)".into());
            }
            let q = Quat::from_euler(glam::EulerRot::XYZ, by[0].to_radians(), by[1].to_radians(), by[2].to_radians());
            for vs in patches(m, &sel, *individual) {
                let c = centre_of(m, &vs, center);
                for v in vs {
                    let p = &mut m.v[v as usize];
                    *p = c + q * (*p - c);
                }
            }
        }
        Op::Delete { faces } => {
            let sel: HashSet<usize> = m.select(faces)?.into_iter().collect();
            let mut i = 0;
            m.f.retain(|_| {
                i += 1;
                !sel.contains(&(i - 1))
            });
        }
        Op::Flip { faces } => {
            for f in m.select(faces)? {
                m.f[f].v.reverse();
            }
        }
        Op::Tag { faces, name } => {
            let sel = m.select(faces)?;
            let t = m.tag_id(name);
            for f in sel {
                if !m.f[f].t.contains(&t) {
                    m.f[f].t.push(t);
                }
            }
        }
        Op::Subdivide { levels, smooth } => {
            if !(1..=MAX_LEVELS).contains(levels) {
                return Err(format!("subdivide levels 1–{MAX_LEVELS}"));
            }
            let quads: usize = m.f.iter().map(|f| f.v.len()).sum();
            if quads * 2 * 4usize.pow(levels - 1) > MAX_TRIANGLES {
                return Err(format!("subdivide would make more than {MAX_TRIANGLES} triangles; use fewer levels or fewer segments"));
            }
            for _ in 0..*levels {
                *m = subdivide(m, *smooth);
            }
        }
        Op::Mirror { axis, merge } => {
            let k = axis.i();
            let n = m.v.len() as u32;
            let copy: Vec<Vec3> = m
                .v
                .iter()
                .map(|p| {
                    let mut q = *p;
                    q[k] = -q[k];
                    q
                })
                .collect();
            m.v.extend(copy);
            let faces: Vec<Face> = m
                .f
                .iter()
                .map(|f| {
                    let mut v: Vec<u32> = f.v.iter().map(|x| x + n).collect();
                    v.reverse();
                    Face { v, t: f.t.clone() }
                })
                .collect();
            m.f.extend(faces);
            let d = merge.max(1e-6);
            for p in &mut m.v {
                if p[k].abs() <= d {
                    p[k] = 0.0;
                }
            }
            m.weld(d, |p| p[k] == 0.0);
        }
        Op::Array { count, offset, merge } => {
            if !(1..=64).contains(count) || !finite3(offset) {
                return Err("array count 1–64 and an offset [x, y, z]".into());
            }
            if m.triangles() * *count as usize > MAX_TRIANGLES {
                return Err(format!("array would make more than {MAX_TRIANGLES} triangles"));
            }
            let (v0, f0) = (m.v.clone(), m.f.clone());
            for i in 1..*count {
                let base = m.v.len() as u32;
                let d = Vec3::from_array(*offset) * i as f32;
                m.v.extend(v0.iter().map(|p| *p + d));
                m.f.extend(f0.iter().map(|f| Face { v: f.v.iter().map(|x| x + base).collect(), t: f.t.clone() }));
            }
            if *merge > 0.0 {
                m.weld(*merge, |_| true);
            }
        }
        Op::Solidify { thickness, name } => {
            if !(thickness.is_finite() && *thickness != 0.0 && thickness.abs() <= MAX_EXTENT) {
                return Err("solidify thickness: a number other than 0".into());
            }
            solidify(m, *thickness, name);
        }
        Op::Weld { distance } => {
            if !(distance.is_finite() && *distance > 0.0 && *distance <= 1.0) {
                return Err("weld distance more than 0, at most 1 m".into());
            }
            m.weld(*distance, |_| true);
        }
        Op::Taper { axis, from, to } => {
            if !(from.is_finite() && to.is_finite() && *from >= 0.0 && *to >= 0.0 && *from <= 100.0 && *to <= 100.0) {
                return Err("taper from / to 0–100".into());
            }
            let k = axis.i();
            deform(m, *axis, |s, p, c| {
                let f = from + (to - from) * s;
                let mut q = c + (p - c) * f;
                q[k] = p[k];
                q
            });
        }
        Op::Twist { axis, angle } => {
            if !angle.is_finite() {
                return Err("twist angle: degrees".into());
            }
            let ax = [Vec3::X, Vec3::Y, Vec3::Z][axis.i()];
            let k = axis.i();
            deform(m, *axis, |s, p, c| {
                let mut c = c;
                c[k] = p[k];
                c + Quat::from_axis_angle(ax, angle.to_radians() * s) * (p - c)
            });
        }
        Op::Smooth { faces, iterations, factor } => {
            let sel = m.select(faces)?;
            if !(1..=50).contains(iterations) || !(factor.is_finite() && (0.0..=1.0).contains(factor)) {
                return Err("smooth iterations 1–50, factor 0–1".into());
            }
            let vs: HashSet<u32> = m.corners(&sel).into_iter().collect();
            let mut nb: HashMap<u32, HashSet<u32>> = HashMap::new();
            for f in &m.f {
                for i in 0..f.v.len() {
                    let (a, b) = (f.v[i], f.v[(i + 1) % f.v.len()]);
                    nb.entry(a).or_default().insert(b);
                    nb.entry(b).or_default().insert(a);
                }
            }
            for _ in 0..*iterations {
                let old = m.v.clone();
                for &v in &vs {
                    let n = &nb[&v];
                    let avg = n.iter().map(|&u| old[u as usize]).sum::<Vec3>() / n.len() as f32;
                    m.v[v as usize] = old[v as usize].lerp(avg, *factor);
                }
            }
        }
    }
    if m.triangles() > MAX_TRIANGLES {
        return Err(format!("more than {MAX_TRIANGLES} triangles"));
    }
    if m.v.iter().any(|p| !p.is_finite() || p.abs().max_element() > MAX_EXTENT) {
        return Err(format!("a corner went past ±{MAX_EXTENT} m"));
    }
    Ok(())
}

/// The corners of the faces: all together, or (`individual`) one list per
/// patch of faces joined by shared corners.
fn patches(m: &PMesh, faces: &[usize], individual: bool) -> Vec<Vec<u32>> {
    if !individual {
        return vec![m.corners(faces)];
    }
    let mut parent: Vec<usize> = (0..faces.len()).collect();
    fn root(p: &mut [usize], mut i: usize) -> usize {
        while p[i] != i {
            p[i] = p[p[i]];
            i = p[i];
        }
        i
    }
    let mut owner: HashMap<u32, usize> = HashMap::new();
    for (k, &f) in faces.iter().enumerate() {
        for &v in &m.f[f].v {
            if let Some(&o) = owner.get(&v) {
                let (a, b) = (root(&mut parent, k), root(&mut parent, o));
                parent[a] = b;
            } else {
                owner.insert(v, k);
            }
        }
    }
    let mut groups: Vec<(usize, Vec<usize>)> = Vec::new();
    for k in 0..faces.len() {
        let r = root(&mut parent, k);
        match groups.iter_mut().find(|g| g.0 == r) {
            Some(g) => g.1.push(faces[k]),
            None => groups.push((r, vec![faces[k]])),
        }
    }
    groups.into_iter().map(|(_, fs)| m.corners(&fs)).collect()
}

fn centre_of(m: &PMesh, vs: &[u32], center: &Option<[f32; 3]>) -> Vec3 {
    if let Some(c) = center {
        return Vec3::from_array(*c);
    }
    let (mut lo, mut hi) = (Vec3::splat(f32::MAX), Vec3::splat(f32::MIN));
    for &v in vs {
        lo = lo.min(m.v[v as usize]);
        hi = hi.max(m.v[v as usize]);
    }
    (lo + hi) * 0.5
}

/// One line per step: what it did, for the report.
struct Step {
    what: String,
    faces: usize,
}

fn run(r: &Recipe) -> Res<(PMesh, Vec<Step>)> {
    if r.ops.len() > MAX_OPS {
        return Err(format!("at most {MAX_OPS} ops"));
    }
    if !(r.smooth_angle.is_finite() && (0.0..=180.0).contains(&r.smooth_angle)) {
        return Err("smooth_angle 0–180 degrees".into());
    }
    let mut m = base(&r.base).map_err(|e| format!("mesh base: {e}"))?;
    let mut steps = vec![Step { what: format!("base {}", base_name(&r.base)), faces: m.f.len() }];
    for (i, op) in r.ops.iter().enumerate() {
        apply(&mut m, op).map_err(|e| format!("mesh op {i} ({}): {e}", op.name()))?;
        if m.f.is_empty() {
            return Err(format!("mesh op {i} ({}): no faces left", op.name()));
        }
        steps.push(Step { what: format!("op {i} {}", op.name()), faces: m.f.len() });
    }
    m.compact();
    m.orient();
    Ok((m, steps))
}

fn base_name(b: &Base) -> &'static str {
    match b {
        Base::Box { .. } => "box",
        Base::Cylinder { .. } => "cylinder",
        Base::Sphere { .. } => "sphere",
        Base::Grid { .. } => "grid",
        Base::Polygon { .. } => "polygon",
        Base::Extrude { .. } => "extrude",
        Base::Lathe { .. } => "lathe",
        Base::Sweep { .. } => "sweep",
        Base::Raw { .. } => "raw",
    }
}

// ---------------------------------------------------------------------------
// Triangles with normals.

/// Ear clipping of one face (`n` = its normal); a fan when it gives up.
fn triangulate(pts: &[Vec3], n: Vec3) -> Vec<[usize; 3]> {
    let k = pts.len();
    if k == 3 {
        return vec![[0, 1, 2]];
    }
    let n = n.normalize_or(Vec3::Y);
    let u = n.any_orthonormal_vector();
    let w = n.cross(u);
    let p: Vec<Vec2> = pts.iter().map(|q| Vec2::new(q.dot(u), q.dot(w))).collect();
    let mut idx: Vec<usize> = (0..k).collect();
    let mut out = Vec::with_capacity(k - 2);
    let inside = |a: Vec2, b: Vec2, c: Vec2, q: Vec2| {
        let d1 = (b - a).perp_dot(q - a);
        let d2 = (c - b).perp_dot(q - b);
        let d3 = (a - c).perp_dot(q - c);
        d1 >= -1e-12 && d2 >= -1e-12 && d3 >= -1e-12
    };
    let mut guard = 0;
    while idx.len() > 3 && guard < k * k {
        guard += 1;
        let m = idx.len();
        let mut clipped = false;
        for i in 0..m {
            let (ia, ib, ic) = (idx[(i + m - 1) % m], idx[i], idx[(i + 1) % m]);
            let (a, b, c) = (p[ia], p[ib], p[ic]);
            if (b - a).perp_dot(c - b) <= 1e-12 {
                continue;
            }
            if idx.iter().any(|&j| j != ia && j != ib && j != ic && p[j] != a && p[j] != b && p[j] != c && inside(a, b, c, p[j])) {
                continue;
            }
            out.push([ia, ib, ic]);
            idx.remove(i);
            clipped = true;
            break;
        }
        if !clipped {
            break;
        }
    }
    if idx.len() == 3 {
        out.push([idx[0], idx[1], idx[2]]);
    } else if idx.len() > 3 {
        for i in 1..idx.len() - 1 {
            out.push([idx[0], idx[i], idx[i + 1]]);
        }
    }
    out
}

/// The polygon mesh as triangles: edges bent more than `angle` degrees
/// keep separate normals.
fn to_mesh(m: &PMesh, angle: f32) -> Mesh {
    let fnrm: Vec<Vec3> = m.f.iter().map(|f| m.newell(f)).collect();
    let unit: Vec<Vec3> = fnrm.iter().map(|n| n.normalize_or(Vec3::Y)).collect();
    let mut vfaces: Vec<Vec<usize>> = vec![Vec::new(); m.v.len()];
    for (fi, f) in m.f.iter().enumerate() {
        for &v in &f.v {
            vfaces[v as usize].push(fi);
        }
    }
    let cos = angle.to_radians().cos();
    // Faces meet smoothly across an edge they share when they bend less
    // than `angle`; at each corner, faces joined that way share a normal.
    let mut edge_faces: HashMap<(u32, u32), Vec<usize>> = HashMap::new();
    for (fi, f) in m.f.iter().enumerate() {
        for i in 0..f.v.len() {
            let (a, b) = (f.v[i], f.v[(i + 1) % f.v.len()]);
            edge_faces.entry((a.min(b), a.max(b))).or_default().push(fi);
        }
    }
    let mut joins: HashMap<u32, Vec<(usize, usize)>> = HashMap::new();
    if angle > 0.0 {
        for (&(a, b), fs) in &edge_faces {
            if fs.len() == 2 && unit[fs[0]].dot(unit[fs[1]]) >= cos - 1e-6 {
                joins.entry(a).or_default().push((fs[0], fs[1]));
                joins.entry(b).or_default().push((fs[0], fs[1]));
            }
        }
    }
    let corner_normal = |v: u32, fi: usize| -> Vec3 {
        let list = &vfaces[v as usize];
        let Some(pairs) = joins.get(&v) else { return unit[fi] };
        let mut parent: Vec<usize> = (0..list.len()).collect();
        fn root(p: &mut [usize], mut i: usize) -> usize {
            while p[i] != i {
                p[i] = p[p[i]];
                i = p[i];
            }
            i
        }
        let pos = |f: usize| list.iter().position(|&g| g == f);
        for &(f1, f2) in pairs {
            if let (Some(i), Some(j)) = (pos(f1), pos(f2)) {
                let (ri, rj) = (root(&mut parent, i), root(&mut parent, j));
                parent[ri] = rj;
            }
        }
        let Some(me) = pos(fi) else { return unit[fi] };
        let r = root(&mut parent, me);
        let mut n = Vec3::ZERO;
        for k in 0..list.len() {
            if root(&mut parent, k) == r {
                n += fnrm[list[k]];
            }
        }
        n.normalize_or(unit[fi])
    };
    let mut out = Mesh::new();
    let mut seen: HashMap<(u32, [i32; 3]), u32> = HashMap::new();
    for (fi, f) in m.f.iter().enumerate() {
        let mut corner = Vec::with_capacity(f.v.len());
        for &v in &f.v {
            let n = corner_normal(v, fi);
            let q = (n * 1000.0).round().as_ivec3().to_array();
            let id = *seen.entry((v, q)).or_insert_with(|| {
                let p = m.v[v as usize];
                let a = n.abs();
                let uv = if a.y >= a.x && a.y >= a.z {
                    [p.x, p.z]
                } else if a.x >= a.z {
                    [p.z, p.y]
                } else {
                    [p.x, p.y]
                };
                out.pos.push(p.to_array());
                out.nrm.push(n.to_array());
                out.uv.push(uv);
                (out.pos.len() - 1) as u32
            });
            corner.push(id);
        }
        let pts: Vec<Vec3> = f.v.iter().map(|&v| m.v[v as usize]).collect();
        for t in triangulate(&pts, fnrm[fi]) {
            out.idx.extend([corner[t[0]], corner[t[1]], corner[t[2]]]);
        }
    }
    out
}

// ---------------------------------------------------------------------------
// Public entry points.

struct Built {
    mesh: Mesh,
    lo: Vec3,
    hi: Vec3,
}

fn cache() -> &'static Mutex<Vec<(String, Arc<Built>)>> {
    static C: OnceLock<Mutex<Vec<(String, Arc<Built>)>>> = OnceLock::new();
    C.get_or_init(|| Mutex::new(Vec::new()))
}

fn built(r: &Recipe) -> Res<Arc<Built>> {
    let key = serde_json::to_string(r).unwrap_or_default();
    if let Some((_, b)) = cache().lock().unwrap_or_else(|e| e.into_inner()).iter().find(|(k, _)| *k == key) {
        return Ok(b.clone());
    }
    let (m, _) = run(r)?;
    let (lo, hi) = m.bounds();
    let b = Arc::new(Built { mesh: to_mesh(&m, r.smooth_angle), lo, hi });
    let mut c = cache().lock().unwrap_or_else(|e| e.into_inner());
    if c.len() >= 32 {
        c.remove(0);
    }
    c.push((key, b.clone()));
    Ok(b)
}

/// Builds the recipe, or says which step failed and why.
pub fn check(r: &Recipe) -> Res<()> {
    built(r).map(|_| ())
}

/// The size the recipe comes out at (m), each side at least 1 mm.
pub fn natural_size(r: &Recipe) -> Res<[f32; 3]> {
    let b = built(r)?;
    Ok((b.hi - b.lo).max(Vec3::splat(0.001)).to_array())
}

/// The part's mesh: built in metres, centred on its bounds and scaled
/// (keeping proportions) to fill `half` × 2. A recipe that fails (already
/// refused when the feature was checked) draws as a small box.
pub fn build(r: &Recipe, half: Vec3) -> Mesh {
    let Ok(b) = built(r) else {
        return crate::shapes::build(crate::feature::Shape::Box, half, &Default::default());
    };
    let c = (b.lo + b.hi) * 0.5;
    let nat = (b.hi - b.lo) * 0.5;
    let mut s = f32::MAX;
    for k in 0..3 {
        if nat[k] > 1e-5 {
            s = s.min(half[k] / nat[k]);
        }
    }
    if !s.is_finite() || s == f32::MAX {
        s = 1.0;
    }
    let mut m = Mesh::new();
    m.pos = b.mesh.pos.iter().map(|p| ((Vec3::from_array(*p) - c) * s).to_array()).collect();
    m.nrm = b.mesh.nrm.clone();
    m.uv = b.mesh.uv.iter().map(|u| [u[0] * s, u[1] * s]).collect();
    m.idx = b.mesh.idx.clone();
    m
}

/// What the recipe builds, measured (for `POST /api/mesh` and the AI).
pub fn report(r: &Recipe) -> Res<serde_json::Value> {
    let (m, steps) = run(r)?;
    let (lo, hi) = m.bounds();
    let (open, many, flipped) = m.edge_problems();
    let closed = open == 0 && many == 0 && flipped == 0;
    let area: f32 = m.f.iter().map(|f| m.area(f)).sum();
    let degenerate = m.f.iter().filter(|f| m.area(f) < 1e-10).count();
    let mut tags = serde_json::Map::new();
    for (ti, name) in m.tags.iter().enumerate() {
        let fs: Vec<&Face> = m.f.iter().filter(|f| f.t.contains(&(ti as u16))).collect();
        if fs.is_empty() {
            continue;
        }
        let a: f32 = fs.iter().map(|f| m.area(f)).sum();
        let n = fs.iter().map(|f| m.newell(f)).sum::<Vec3>().normalize_or_zero();
        let c = fs.iter().map(|f| m.centre(f) * m.area(f)).sum::<Vec3>() / a.max(1e-12);
        tags.insert(
            name.clone(),
            serde_json::json!({"faces": fs.len(), "area_m2": round(a, 5), "normal": r3(n, 3), "center": r3(c, 4)}),
        );
    }
    let mut problems = Vec::new();
    if open > 0 {
        problems.push(format!("{open} open edges: the shape has holes (fine for a sheet; a solid needs 0)"));
    }
    if many > 0 {
        problems.push(format!("{many} edges shared by more than two faces (overlapping walls)"));
    }
    if flipped > 0 {
        problems.push(format!("{flipped} edges between faces that point opposite ways (use flip on the wrong ones)"));
    }
    if degenerate > 0 {
        problems.push(format!("{degenerate} faces with no area"));
    }
    let tris = to_mesh(&m, r.smooth_angle).triangles();
    Ok(serde_json::json!({
        "ok": problems.is_empty(),
        "size_m": r3(hi - lo, 4),
        "min": r3(lo, 4),
        "max": r3(hi, 4),
        "center": r3((lo + hi) * 0.5, 4),
        "vertices": m.v.len(),
        "faces": m.f.len(),
        "triangles": tris,
        "closed": closed,
        "volume_m3": if closed { Some(round(m.volume(), 6)) } else { None },
        "area_m2": round(area, 5),
        "open_edges": open,
        "tags": tags,
        "steps": steps.iter().map(|s| format!("{}: {} faces", s.what, s.faces)).collect::<Vec<_>>(),
        "problems": problems,
        "note": "As a part: centred on its bounds at the part's pos; size defaults to size_m (another size scales it, keeping proportions).",
    }))
}

/// Rounded in f64, so the JSON shows 0.095 rather than 0.0949999988.
fn round(v: f32, d: i32) -> f64 {
    let k = 10f64.powi(d);
    (v as f64 * k).round() / k
}

fn r3(v: Vec3, d: i32) -> [f64; 3] {
    [round(v.x, d), round(v.y, d), round(v.z, d)]
}

/// `parts` of a prop, with each `mesh` part's missing `size` filled in from
/// what its recipe builds (a recipe that fails keeps size 0 and is refused
/// with its own message when the feature is checked).
pub fn parts_with_sizes<'de, D: serde::Deserializer<'de>>(d: D) -> Result<Vec<crate::feature::Part>, D::Error> {
    let mut parts: Vec<crate::feature::Part> = Vec::deserialize(d)?;
    for p in &mut parts {
        if p.shape == crate::feature::Shape::Mesh
            && p.size == [0.0; 3]
            && let Some(r) = &p.geom.mesh
            && let Ok(s) = natural_size(r)
        {
            p.size = s;
        }
    }
    Ok(parts)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn recipe(json: &str) -> Recipe {
        serde_json::from_str(json).unwrap()
    }

    fn closed(r: &Recipe) -> (bool, f32) {
        let rep = report(r).unwrap();
        (rep["closed"].as_bool().unwrap(), rep["volume_m3"].as_f64().unwrap_or(0.0) as f32)
    }

    #[test]
    fn box_with_cuts_is_closed_and_the_right_volume() {
        let r = recipe(r#"{"base":{"type":"box","size":[1,2,3],"cuts":[2,1,0]}}"#);
        let (c, v) = closed(&r);
        assert!(c);
        assert!((v - 6.0).abs() < 1e-3, "{v}");
        assert_eq!(natural_size(&r).unwrap(), [1.0, 2.0, 3.0]);
    }

    #[test]
    fn extruding_the_top_grows_the_box_and_stays_closed() {
        let r = recipe(
            r#"{"base":{"type":"box","size":[1,1,1]},
                "ops":[{"op":"extrude","faces":"top","distance":0.5,"as":"lid"},
                       {"op":"inset","faces":"lid","thickness":0.1,"depth":-0.2,"as":"well"}]}"#,
        );
        let rep = report(&r).unwrap();
        assert_eq!(rep["closed"], true, "{rep}");
        let v = rep["volume_m3"].as_f64().unwrap();
        // 1 × 1.5, minus a sloped well (like Blender's inset with depth):
        // a frustum from 1 × 1 down to 0.8 × 0.8, 0.2 deep.
        assert!((v - (1.5 - 0.2 / 3.0 * (1.0 + 0.64 + 0.8))).abs() < 1e-3, "{v}");
        assert_eq!(rep["tags"]["lid_side"]["faces"], 4);
        assert_eq!(rep["tags"]["well_ring"]["faces"], 4);
        let n = rep["tags"]["lid_side"]["normal"].clone();
        assert!(n[1].as_f64().unwrap().abs() < 1e-3);
        // A straight well: inset, then extrude inward.
        let r = recipe(
            r#"{"base":{"type":"box","size":[1,1,1]},
                "ops":[{"op":"inset","faces":"top","thickness":0.1,"as":"well"},
                       {"op":"extrude","faces":"well","distance":-0.2}]}"#,
        );
        let rep = report(&r).unwrap();
        assert_eq!(rep["closed"], true, "{rep}");
        assert!((rep["volume_m3"].as_f64().unwrap() - (1.0 - 0.128)).abs() < 1e-3, "{rep}");
    }

    #[test]
    fn table_legs_from_a_cut_box() {
        // Top slab, cut so the four corner squares of the bottom can grow legs.
        let r = recipe(
            r#"{"base":{"type":"box","size":[1.2,0.04,0.6],"cuts":[4,0,4]},
                "ops":[{"op":"tag","faces":{"tag":"bottom","min":[0.36,-1,0.18]},"as":"leg"},
                       {"op":"tag","faces":{"tag":"bottom","max":[-0.36,1,-0.18]},"as":"leg"},
                       {"op":"tag","faces":{"tag":"bottom","min":[0.36,-1,-1],"max":[1,1,-0.18]},"as":"leg"},
                       {"op":"tag","faces":{"tag":"bottom","min":[-1,-1,0.18],"max":[-0.36,1,1]},"as":"leg"},
                       {"op":"extrude","faces":"leg","distance":0.7,"individual":true}]}"#,
        );
        let rep = report(&r).unwrap();
        assert_eq!(rep["closed"], true, "{rep}");
        assert_eq!(rep["tags"]["leg"]["faces"], 4);
        let size = rep["size_m"].as_array().unwrap();
        assert!((size[1].as_f64().unwrap() - 0.74).abs() < 1e-3, "{rep}");
        // Shrinking the four feet each in place keeps the table's footprint.
        let mut r = r;
        r.ops.push(serde_json::from_str(r#"{"op":"scale","faces":{"tag":"leg","max":[1,-0.5,1]},"by":[0.5,1,0.5],"individual":true}"#).unwrap());
        let rep = report(&r).unwrap();
        assert_eq!(rep["closed"], true);
        let w = rep["size_m"][0].as_f64().unwrap();
        assert!((w - 1.2).abs() < 1e-4, "{rep}");
        let leg = &rep["tags"]["leg"];
        assert!(leg["area_m2"].as_f64().unwrap() < 4.0 * 0.24 * 0.12 * 0.26, "{leg}");
    }

    #[test]
    fn a_lathed_cup_is_closed_and_outward() {
        let r = recipe(
            r#"{"base":{"type":"lathe","profile":[[0,0],[0.04,0],[0.042,0.09],[0.038,0.09],[0.036,0.006],[0,0.006]]}}"#,
        );
        let (c, v) = closed(&r);
        assert!(c);
        assert!(v > 0.0 && v < 0.042 * 0.042 * 3.15 * 0.09, "{v}");
    }

    #[test]
    fn a_profile_listed_the_other_way_is_turned_outward_too() {
        let r = recipe(r#"{"base":{"type":"lathe","profile":[[0,0.006],[0.036,0.006],[0.038,0.09],[0.042,0.09],[0.04,0],[0,0]]}}"#);
        let (c, v) = closed(&r);
        assert!(c && v > 0.0);
    }

    #[test]
    fn cylinder_and_sphere_volumes() {
        let (c, v) = closed(&recipe(r#"{"base":{"type":"cylinder","radius":0.5,"height":1,"segments":64,"cuts":3}}"#));
        assert!(c);
        assert!((v - std::f32::consts::PI * 0.25).abs() < 0.01, "{v}");
        let (c, v) = closed(&recipe(r#"{"base":{"type":"sphere","radius":1,"segments":64,"rings":32}}"#));
        assert!(c);
        assert!((v - 4.18879).abs() < 0.05, "{v}");
    }

    #[test]
    fn concave_outline_extrudes_closed() {
        let r = recipe(r#"{"base":{"type":"extrude","points":[[0,0],[1,0],[1,0.3],[0.3,0.3],[0.3,1],[0,1]],"depth":0.2}}"#);
        let (c, v) = closed(&r);
        assert!(c);
        assert!((v - 0.51 * 0.2).abs() < 1e-4, "{v}");
        let mesh = build(&r, Vec3::new(0.5, 0.5, 0.1));
        // 6 sides × 2 + two L-shaped caps of 4 triangles.
        assert_eq!(mesh.triangles(), 12 + 8);
    }

    #[test]
    fn sweeps_open_and_closed() {
        let r = recipe(r#"{"base":{"type":"sweep","path":[[0,0,0],[0,0.5,0],[0.3,0.8,0]],"radius":0.02,"smooth":4}}"#);
        let (c, v) = closed(&r);
        assert!(c && v > 0.0);
        let ring = recipe(r#"{"base":{"type":"sweep","path":[[1,0,0],[0,0,1],[-1,0,0],[0,0,-1]],"closed":true,"smooth":6,"radius":0.1,"segments":12}}"#);
        let rep = report(&ring).unwrap();
        assert_eq!(rep["closed"], true, "{rep}");
        assert!(rep["volume_m3"].as_f64().unwrap() > 0.0);
    }

    #[test]
    fn mirror_joins_the_seam() {
        // Half a box on +x with its seam face removed, mirrored: one closed box.
        let r = recipe(r#"{"base":{"type":"box","size":[0.5,1,1]},"ops":[{"op":"move","faces":"all","by":[0.25,0,0]},{"op":"delete","faces":"-x"},{"op":"mirror","axis":"x"}]}"#);
        let (c, v) = closed(&r);
        assert!(c);
        assert!((v - 1.0).abs() < 1e-3, "{v}");
        // Without deleting the seam face, the two copies' seam faces cancel.
        let r = recipe(r#"{"base":{"type":"box","size":[0.5,1,1]},"ops":[{"op":"move","faces":"all","by":[0.25,0,0]},{"op":"mirror"}]}"#);
        let (c, v) = closed(&r);
        assert!(c && (v - 1.0).abs() < 1e-3, "{v}");
    }

    #[test]
    fn subdivision_rounds_a_box_and_stays_closed() {
        let r = recipe(r#"{"base":{"type":"box","size":[1,1,1]},"ops":[{"op":"subdivide","levels":3}]}"#);
        let rep = report(&r).unwrap();
        assert_eq!(rep["closed"], true);
        assert_eq!(rep["faces"], 6 * 64);
        let v = rep["volume_m3"].as_f64().unwrap();
        // Catmull–Clark pulls a cube's corners in to 5/18 after one level.
        assert!(v < 1.0 && v > 0.3, "{v}");
    }

    #[test]
    fn solidify_turns_a_sheet_into_a_solid_and_array_repeats() {
        let r = recipe(r#"{"base":{"type":"grid","size":[1,1],"cuts":[3,3]},"ops":[{"op":"solidify","thickness":0.02},{"op":"array","count":3,"offset":[0,0.1,0]}]}"#);
        let rep = report(&r).unwrap();
        assert_eq!(rep["closed"], true, "{rep}");
        assert!((rep["volume_m3"].as_f64().unwrap() - 0.06).abs() < 1e-4);
    }

    #[test]
    fn taper_twist_scale_rotate_smooth_keep_it_closed() {
        let r = recipe(
            r#"{"base":{"type":"box","size":[0.2,1,0.2],"cuts":[0,8,0]},
                "ops":[{"op":"taper","to":0.5},{"op":"twist","angle":90},
                       {"op":"scale","faces":"top","by":1.2},{"op":"rotate","faces":"top","by":[0,45,0]},
                       {"op":"smooth","iterations":2}]}"#,
        );
        assert!(closed(&r).0);
    }

    #[test]
    fn mistakes_say_which_step_and_what_exists() {
        let r = recipe(r#"{"base":{"type":"box","size":[1,1,1]},"ops":[{"op":"extrude","faces":"lid","distance":1}]}"#);
        let e = check(&r).unwrap_err();
        assert!(e.contains("op 0 (extrude)") && e.contains("lid") && e.contains("top"), "{e}");
        let r = recipe(r#"{"base":{"type":"box","size":[1,1,1]},"ops":[{"op":"extrude","faces":{"normal":[0,1,0],"min":[0,5,0]},"distance":1}]}"#);
        assert!(check(&r).unwrap_err().contains("selects no faces"));
        assert!(serde_json::from_str::<Recipe>(r#"{"base":{"type":"box","size":[1,1,1],"sise":1}}"#).is_err());
        let big = recipe(r#"{"base":{"type":"sphere","radius":1,"segments":128,"rings":128},"ops":[{"op":"subdivide","levels":4}]}"#);
        assert!(check(&big).unwrap_err().contains("triangles"));
    }

    #[test]
    fn a_mesh_part_in_a_feature_gets_its_size_and_builds() {
        let text = r##"{"id":"cup","title":"Cup","props":[{"id":"cup","attach":{"to":"world"},"parts":[
            {"shape":"mesh","pos":[0,0.8,0],"color":"#D8D2C8","material":"ceramic_glossy",
             "mesh":{"base":{"type":"lathe","profile":[[0,0],[0.04,0],[0.042,0.09],[0.038,0.09],[0.036,0.006],[0,0.006]]}}},
            {"shape":"mesh","size":[0.2,0.2,0.2],"pos":[0.3,0.8,0],
             "mesh":{"base":{"type":"box","size":[1,1,1]},"ops":[{"op":"subdivide","levels":2}]}}]}]}"##;
        let f: crate::feature::Feature = serde_json::from_str(text).unwrap();
        f.validate().unwrap();
        let parts = &f.props[0].parts;
        assert!((parts[0].size[1] - 0.09).abs() < 1e-4, "{:?}", parts[0].size);
        assert_eq!(parts[1].size, [0.2, 0.2, 0.2]);
        let refs: Vec<&crate::feature::Part> = parts.iter().collect();
        assert!(!crate::feature::group_glb(&refs).is_empty());
        // Saved and read back, the recipe and the size are kept.
        let again: crate::feature::Feature = serde_json::from_str(&serde_json::to_string(&f).unwrap()).unwrap();
        assert_eq!(again, f);
        // A broken recipe is refused with the step that broke.
        let bad: crate::feature::Feature = serde_json::from_str(&text.replace("\"levels\":2", "\"levels\":9")).unwrap();
        let e = bad.validate().unwrap_err();
        assert!(e.contains("part 1") && e.contains("subdivide levels"), "{e}");
        let missing: crate::feature::Feature =
            serde_json::from_str(r#"{"id":"x","title":"x","props":[{"id":"x","parts":[{"shape":"mesh"}]}]}"#).unwrap();
        assert!(missing.validate().unwrap_err().contains("needs \"mesh\""));
    }

    #[test]
    fn build_fits_the_part_size_keeping_proportions() {
        let r = recipe(r#"{"base":{"type":"box","size":[2,1,1]}}"#);
        let m = build(&r, Vec3::new(0.5, 0.5, 0.5));
        let hi = m.pos.iter().fold(Vec3::splat(f32::MIN), |a, p| a.max(Vec3::from_array(*p)));
        assert!((hi - Vec3::new(0.5, 0.25, 0.25)).abs().max_element() < 1e-5, "{hi}");
        // 30° crease: a box keeps 24 corners (flat sides).
        assert_eq!(m.pos.len(), 24);
        let s = recipe(r#"{"base":{"type":"sphere","radius":1,"segments":16,"rings":8}}"#);
        let m = build(&s, Vec3::ONE);
        // Smooth: one normal per corner.
        assert_eq!(m.pos.len(), 16 * 7 + 2);
    }
}
