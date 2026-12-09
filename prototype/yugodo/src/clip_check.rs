//! Clipping, measured: which part of a character's body is inside which
//! feature prop part, how deep, and where. The measuring core of
//! `GET /api/window/clipping` (the frame on screen) and of the motion check
//! (`crate::motion_check`: every state of a character's motion, posed off
//! screen).
//!
//! The window skins on the GPU and keeps no vertices on the CPU, so the first
//! measurement of a model reads its vertices from the file ([`Skin`], cached)
//! and skins them with a joint palette (world space, the same matrices the
//! GPU gets). Each prop part becomes its real closed mesh in the world
//! (prefabs expanded, one [`Solid`] per slot); a skinned vertex is inside a
//! part when a ray from it crosses the part's surface an odd number of times,
//! and its depth is its distance to that surface.
//!
//! A vertex belongs to the humanoid bone its strongest joint is, or hangs
//! from (fingers count as the hand, toes as the foot, eyes and jaw as the
//! head). Vertices whose strongest joint is not a humanoid bone itself (hair,
//! skirts, tails, ribbons: spring bones and accessories) are **secondary**:
//! reported apart, since no pose of the skeleton moves them on their own.
//!
//! Limits: morph targets (expressions) are left out; `model` parts and the
//! scene file are not measured; characters are not measured against each
//! other or themselves.

use std::collections::HashMap;
use std::sync::Arc;

use glam::{Mat4, Vec3};

use crate::feature::{euler_quat, Part, Shape};

/// Soft parts (cushions, upholstery, fabric) may be pressed in this deep
/// before it reads as clipping (a seat gives under the body).
pub const SOFT_MM: f32 = 20.0;
/// A loose cushion (the `cushion` prefab: a throw pillow) squashes far more
/// than a sprung seat.
pub const PILLOW_MM: f32 = 35.0;
/// Hard parts: skin and cloth may touch them this deep (the meshes are not
/// exact, and a sole 6 mm into a floor does not show).
pub const HARD_MM: f32 = 8.0;
/// Hair, skirts and other secondary vertices: looser (they lie on things).
pub const SECONDARY_SOFT_MM: f32 = 30.0;
pub const SECONDARY_HARD_MM: f32 = 12.0;
/// More vertices than this are thinned out evenly (time, not precision: a
/// hand still has hundreds).
const MAX_POINTS: usize = 120_000;
/// Inside points whose depth is measured, per finding (the deepest of them
/// is the finding's depth: too few and it reads shallower than it is).
const DEPTH_SAMPLES: usize = 4000;
/// The same while searching for a pose (many measurements).
const DEPTH_SAMPLES_FAST: usize = 600;
/// Cell of the (y, z) buckets of the inside test.
const CELL: f32 = 0.02;
/// Cell of the triangle grid of the nearest-surface search, and the most
/// cells one solid gets (bigger solids get bigger cells).
/// A point inside a solid with the surface at most this far above it is
/// pressed into the solid's top: it rests on it (metres).
const PRESS_M: f32 = 0.08;
const GRID_CELL: f32 = 0.04;
const GRID_MAX_CELLS: usize = 40_000;

/// A body part of the report.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct Region {
    /// The humanoid bone it is, or hangs from (`rightHand` for a finger).
    pub bone: &'static str,
    /// Its strongest joint is not that bone itself (hair, skirt, tail…).
    pub secondary: bool,
}

/// A character's vertices as read from its file: rest position, the palette
/// entries that move it and the body part it belongs to.
pub struct Skin {
    rest: Vec<Vec3>,
    joints: Vec<[u32; 4]>,
    weights: Vec<[f32; 4]>,
    /// Per vertex: index into `regions`.
    region: Vec<u8>,
    /// Per vertex: the skeleton node of its strongest joint.
    node: Vec<u16>,
    regions: Vec<Region>,
    /// Skeleton node names by index (to name a secondary finding).
    node_names: Vec<String>,
}

/// The body part a bone counts as.
pub fn region_of(bone: rig::HumanoidBone) -> &'static str {
    let name = bone.name();
    let left = name.starts_with("left");
    let side = |l: &'static str, r: &'static str| if left { l } else { r };
    if ["Thumb", "Index", "Middle", "Ring", "Little"].iter().any(|f| name.contains(f)) {
        return side("leftHand", "rightHand");
    }
    if name.contains("Toes") {
        return side("leftFoot", "rightFoot");
    }
    if name.contains("Eye") || name == "jaw" {
        return "head";
    }
    name
}

impl Skin {
    /// Every vertex some draw uses, once (thinned to [`MAX_POINTS`]), with
    /// its body part worked out from `rig` (the same file's skeleton).
    pub fn from_model(model: &crate::model::Model, rig: &rig::Rig) -> Skin {
        let skeleton = rig.skeleton();
        let n = skeleton.nodes.len();
        let mut own: Vec<Option<rig::HumanoidBone>> = vec![None; n];
        for (bone, node) in rig.bone_map().iter() {
            if node < n {
                own[node] = Some(bone);
            }
        }
        // Node → (bone it is or hangs from, hangs).
        let resolved: Vec<Region> = (0..n)
            .map(|node| {
                let (mut at, mut steps, mut secondary) = (Some(node), 0, false);
                while let Some(i) = at {
                    if let Some(b) = own.get(i).copied().flatten() {
                        return Region { bone: region_of(b), secondary };
                    }
                    secondary = true;
                    steps += 1;
                    if steps > n {
                        break;
                    }
                    at = skeleton.nodes.get(i).and_then(|x| x.parent);
                }
                Region { bone: "body", secondary: true }
            })
            .collect();
        let slot_node = |palette_index: u32| -> Option<usize> {
            match *model.palette_layout.get(palette_index as usize)? {
                crate::model::PaletteSlot::Joint { skin, joint } => rig.skins().get(skin)?.joints.get(joint).copied(),
                crate::model::PaletteSlot::Node(node) => Some(node),
            }
        };
        let mut seen: Vec<Vec<bool>> = model.streams.iter().map(|s| vec![false; s.vertices.len()]).collect();
        let mut skin = Skin {
            rest: Vec::new(),
            joints: Vec::new(),
            weights: Vec::new(),
            region: Vec::new(),
            node: Vec::new(),
            regions: Vec::new(),
            node_names: skeleton.nodes.iter().map(|x| x.name.clone()).collect(),
        };
        let total: usize = model.draws.iter().map(|d| d.indices.len()).sum();
        // Thin evenly while reading (an upper bound: shared vertices count once).
        let step = total.div_ceil(MAX_POINTS * 3).max(1);
        let mut count = 0usize;
        for draw in &model.draws {
            let (Some(stream), Some(used)) = (model.streams.get(draw.stream), seen.get_mut(draw.stream)) else { continue };
            for &i in &draw.indices {
                let i = i as usize;
                if i >= stream.vertices.len() || used[i] {
                    continue;
                }
                used[i] = true;
                count += 1;
                if count % step != 0 {
                    continue;
                }
                let v = &stream.vertices[i];
                let position = Vec3::from_array(v.position);
                if !position.is_finite() {
                    continue;
                }
                let joints = v.joints.map(|j| draw.joint_offset + u32::from(j));
                let strongest = (0..4).max_by(|&a, &b| v.weights[a].total_cmp(&v.weights[b])).unwrap_or(0);
                let node = slot_node(joints[strongest]);
                let region = node.and_then(|x| resolved.get(x).copied()).unwrap_or(Region { bone: "body", secondary: true });
                skin.push(position, joints, v.weights, region, node.unwrap_or(0));
            }
        }
        skin
    }

    /// From plain data (tests, synthetic figures): every vertex moved by one
    /// palette entry.
    pub fn from_points(points: &[(Vec3, u32, Region)]) -> Skin {
        let mut skin = Skin { rest: Vec::new(), joints: Vec::new(), weights: Vec::new(), region: Vec::new(), node: Vec::new(), regions: Vec::new(), node_names: Vec::new() };
        for &(p, joint, region) in points {
            skin.push(p, [joint, 0, 0, 0], [1.0, 0.0, 0.0, 0.0], region, 0);
        }
        skin
    }

    fn push(&mut self, position: Vec3, joints: [u32; 4], weights: [f32; 4], region: Region, node: usize) {
        let index = match self.regions.iter().position(|r| *r == region) {
            Some(i) => i,
            None => {
                self.regions.push(region);
                self.regions.len() - 1
            }
        };
        self.rest.push(position);
        self.joints.push(joints);
        self.weights.push(weights);
        self.region.push(index.min(255) as u8);
        self.node.push(node.min(u16::MAX as usize) as u16);
    }

    pub fn len(&self) -> usize {
        self.rest.len()
    }

    pub fn is_empty(&self) -> bool {
        self.rest.is_empty()
    }

    /// The body part of vertex `i`.
    pub fn region(&self, i: usize) -> Region {
        self.regions[self.region[i] as usize]
    }

    fn node_name(&self, i: usize) -> Option<&str> {
        self.node_names.get(self.node[i] as usize).map(String::as_str).filter(|n| !n.is_empty())
    }

    /// The vertices where `palette` (world space, as sent to the GPU) puts
    /// them, one per vertex in order.
    pub fn posed(&self, palette: &[Mat4]) -> Vec<Vec3> {
        let mut out = Vec::with_capacity(self.rest.len());
        for ((p, j), w) in self.rest.iter().zip(&self.joints).zip(&self.weights) {
            let total: f32 = w.iter().sum();
            let mut at = Vec3::ZERO;
            if total > 1e-6 {
                for k in 0..4 {
                    if w[k] > 0.0
                        && let Some(m) = palette.get(j[k] as usize)
                    {
                        at += m.transform_point3(*p) * (w[k] / total);
                    }
                }
            } else if let Some(m) = palette.get(j[0] as usize) {
                at = m.transform_point3(*p);
            }
            // Keep one point per vertex (the body parts are per vertex).
            out.push(if at.is_finite() { at } else { *p });
        }
        out
    }

    /// The `count` lowest posed points of the body parts `pick` accepts
    /// (primary vertices only): what the body would rest on.
    pub fn lowest(&self, points: &[Vec3], count: usize, pick: impl Fn(&'static str) -> bool) -> Vec<Vec3> {
        let mut list: Vec<Vec3> = points
            .iter()
            .enumerate()
            .filter(|(i, _)| {
                let r = self.region(*i);
                !r.secondary && pick(r.bone)
            })
            .map(|(_, p)| *p)
            .collect();
        list.sort_by(|a, b| a.y.total_cmp(&b.y));
        list.truncate(count);
        list
    }
}

/// Triangles of a solid by the grid cell their bounds cover, for the
/// nearest-surface search.
struct TriGrid {
    origin: Vec3,
    cell: f32,
    dims: [i32; 3],
    /// Cell → range of `items`.
    start: Vec<u32>,
    items: Vec<u32>,
}

impl TriGrid {
    fn new(tris: &[[Vec3; 3]], lo: Vec3, hi: Vec3) -> TriGrid {
        let size = (hi - lo).max(Vec3::splat(1e-4));
        let mut cell = GRID_CELL;
        let dims_for = |cell: f32| [(size.x / cell).ceil().max(1.0) as i32, (size.y / cell).ceil().max(1.0) as i32, (size.z / cell).ceil().max(1.0) as i32];
        let mut dims = dims_for(cell);
        while (dims[0] as usize) * (dims[1] as usize) * (dims[2] as usize) > GRID_MAX_CELLS {
            cell *= 1.26;
            dims = dims_for(cell);
        }
        let cells = (dims[0] * dims[1] * dims[2]) as usize;
        let range = |t: &[Vec3; 3]| {
            let l = ((t[0].min(t[1]).min(t[2]) - lo) / cell).floor();
            let h = ((t[0].max(t[1]).max(t[2]) - lo) / cell).floor();
            let c = |v: f32, d: i32| (v as i32).clamp(0, d - 1);
            ([c(l.x, dims[0]), c(l.y, dims[1]), c(l.z, dims[2])], [c(h.x, dims[0]), c(h.y, dims[1]), c(h.z, dims[2])])
        };
        let at = |x: i32, y: i32, z: i32| ((z * dims[1] + y) * dims[0] + x) as usize;
        let mut counts = vec![0u32; cells + 1];
        for t in tris {
            let (a, b) = range(t);
            for z in a[2]..=b[2] {
                for y in a[1]..=b[1] {
                    for x in a[0]..=b[0] {
                        counts[at(x, y, z) + 1] += 1;
                    }
                }
            }
        }
        for i in 0..cells {
            counts[i + 1] += counts[i];
        }
        let mut items = vec![0u32; counts[cells] as usize];
        let mut fill = counts.clone();
        for (k, t) in tris.iter().enumerate() {
            let (a, b) = range(t);
            for z in a[2]..=b[2] {
                for y in a[1]..=b[1] {
                    for x in a[0]..=b[0] {
                        let c = at(x, y, z);
                        items[fill[c] as usize] = k as u32;
                        fill[c] += 1;
                    }
                }
            }
        }
        TriGrid { origin: lo, cell, dims, start: counts, items }
    }

    fn cell_items(&self, x: i32, y: i32, z: i32) -> &[u32] {
        let c = ((z * self.dims[1] + y) * self.dims[0] + x) as usize;
        &self.items[self.start[c] as usize..self.start[c + 1] as usize]
    }
}

/// One prop part in the world: its closed surface.
pub struct Solid {
    /// What to call it in the report: feature, prop, group and part index.
    pub feature: String,
    pub prop: String,
    pub group: String,
    pub part: usize,
    pub label: String,
    pub soft: bool,
    /// A loose cushion (softer still).
    pub pillow: bool,
    tris: Vec<[Vec3; 3]>,
    pub lo: Vec3,
    pub hi: Vec3,
    /// Triangles by the (y, z) cell their bounds cover (the inside test).
    cells: HashMap<(i32, i32), Vec<u32>>,
    /// Triangles by the (x, z) cell their bounds cover (what is straight
    /// above and below a point).
    columns: HashMap<(i32, i32), Vec<u32>>,
    grid: TriGrid,
}

impl Solid {
    /// How deep a body part may press into it (millimetres).
    pub fn allowed_mm(&self, secondary: bool) -> f32 {
        match (secondary, self.pillow, self.soft) {
            (false, true, _) => PILLOW_MM,
            (false, false, true) => SOFT_MM,
            (false, false, false) => HARD_MM,
            (true, true, _) => PILLOW_MM + 10.0,
            (true, false, true) => SECONDARY_SOFT_MM,
            (true, false, false) => SECONDARY_HARD_MM,
        }
    }

    /// `loose cushion`, `soft` or `hard`.
    pub fn kind(&self) -> &'static str {
        if self.pillow {
            "loose cushion"
        } else if self.soft {
            "soft"
        } else {
            "hard"
        }
    }

    /// Its surface (world space).
    pub fn triangles(&self) -> &[[Vec3; 3]] {
        &self.tris
    }

    /// `feature/prop #part shape`, for a line of text.
    pub fn name(&self) -> String {
        format!("{}/{} {}", self.feature, self.prop, self.label)
    }

    #[allow(clippy::too_many_arguments)]
    fn from_tris(feature: &str, prop: &str, group: &str, part: usize, label: String, soft: bool, pillow: bool, tris: Vec<[Vec3; 3]>) -> Option<Solid> {
        if tris.is_empty() {
            return None;
        }
        let lo = tris.iter().flatten().fold(Vec3::splat(f32::MAX), |a, p| a.min(*p));
        let hi = tris.iter().flatten().fold(Vec3::splat(f32::MIN), |a, p| a.max(*p));
        if !lo.is_finite() || !hi.is_finite() {
            return None;
        }
        let mut cells: HashMap<(i32, i32), Vec<u32>> = HashMap::new();
        let mut columns: HashMap<(i32, i32), Vec<u32>> = HashMap::new();
        for (k, t) in tris.iter().enumerate() {
            let l = t[0].min(t[1]).min(t[2]);
            let h = t[0].max(t[1]).max(t[2]);
            for j in (l.z / CELL).floor() as i32..=(h.z / CELL).floor() as i32 {
                for i in (l.y / CELL).floor() as i32..=(h.y / CELL).floor() as i32 {
                    cells.entry((i, j)).or_default().push(k as u32);
                }
                for i in (l.x / CELL).floor() as i32..=(h.x / CELL).floor() as i32 {
                    columns.entry((i, j)).or_default().push(k as u32);
                }
            }
        }
        let grid = TriGrid::new(&tris, lo, hi);
        Some(Solid { feature: feature.to_string(), prop: prop.to_string(), group: group.to_string(), part, label, soft, pillow, tris, lo, hi, cells, columns, grid })
    }

    /// Whether `p` is inside the closed surface.
    pub fn contains(&self, p: Vec3) -> bool {
        if p.cmplt(self.lo).any() || p.cmpgt(self.hi).any() {
            return false;
        }
        let dir = Vec3::new(1.0, 0.000_37, 0.000_91).normalize();
        let key = ((p.y / CELL).floor() as i32, (p.z / CELL).floor() as i32);
        let Some(list) = self.cells.get(&key) else { return false };
        list.iter().filter(|&&k| hit(p, dir, &self.tris[k as usize])).count() % 2 == 1
    }

    /// How far `p` is from resting on this solid from above: 0 when it is
    /// pressed into the solid's top (inside it, the surface at most
    /// [`PRESS_M`] above), else the drop to the surface straight below it
    /// when within `reach`. That surface has to face up (within 45° of
    /// level): a cushion leaning on a backrest holds nothing up. `None`:
    /// this solid does not hold `p` up (it is beside it, above it, far
    /// below, too steep, or `p` is deep inside it).
    pub fn rest_gap(&self, p: Vec3, reach: f32) -> Option<f32> {
        if p.x < self.lo.x || p.x > self.hi.x || p.z < self.lo.z || p.z > self.hi.z || p.y < self.lo.y || p.y > self.hi.y + reach {
            return None;
        }
        let list = self.columns.get(&((p.x / CELL).floor() as i32, (p.z / CELL).floor() as i32))?;
        // Nudged off the axis, as the inside test's ray is.
        let up = Vec3::new(0.000_37, 1.0, 0.000_91).normalize();
        let level = |t: &[Vec3; 3]| (t[1] - t[0]).cross(t[2] - t[0]).normalize_or_zero().y.abs() >= 0.7;
        // The nearest crossing above and below, and whether it is level.
        let (mut above, mut crossings, mut below) = ((f32::MAX, false), 0, (f32::MAX, false));
        for &k in list {
            let t = &self.tris[k as usize];
            if let Some(d) = ray(p, up, t) {
                crossings += 1;
                if d < above.0 {
                    above = (d, level(t));
                }
            }
            if let Some(d) = ray(p, -up, t)
                && d < below.0
            {
                below = (d, level(t));
            }
        }
        if crossings % 2 == 1 { (above.0 <= PRESS_M && above.1).then_some(0.0) } else { (below.0 <= reach && below.1).then_some(below.0) }
    }

    /// How far `p` (inside) is from the surface going along `dir`.
    pub fn exit(&self, p: Vec3, dir: Vec3) -> Option<f32> {
        self.tris.iter().filter_map(|t| ray(p, dir, t)).min_by(f32::total_cmp)
    }

    /// The nearest point of the surface to `p` and its distance, when
    /// within `max` metres.
    pub fn nearest(&self, p: Vec3, max: f32) -> Option<(f32, Vec3)> {
        let to_box = (self.lo - p).max(p - self.hi).max(Vec3::ZERO).length();
        if to_box > max {
            return None;
        }
        let g = &self.grid;
        let q = (p - g.origin) / g.cell;
        let c = [(q.x.floor() as i32).clamp(0, g.dims[0] - 1), (q.y.floor() as i32).clamp(0, g.dims[1] - 1), (q.z.floor() as i32).clamp(0, g.dims[2] - 1)];
        // How far `p` is from its (clamped) start cell: unvisited triangles
        // are at least `r · cell − slack` away after shell `r`.
        let cell_lo = g.origin + Vec3::new(c[0] as f32, c[1] as f32, c[2] as f32) * g.cell;
        let slack = (cell_lo - p).max(p - (cell_lo + Vec3::splat(g.cell))).max(Vec3::ZERO).length();
        let mut best = (max * max, None);
        let shells = ((max + slack) / g.cell).ceil() as i32 + 1;
        for r in 0..=shells.min(g.dims[0].max(g.dims[1]).max(g.dims[2])) {
            let (x0, x1) = ((c[0] - r).max(0), (c[0] + r).min(g.dims[0] - 1));
            let (y0, y1) = ((c[1] - r).max(0), (c[1] + r).min(g.dims[1] - 1));
            let (z0, z1) = ((c[2] - r).max(0), (c[2] + r).min(g.dims[2] - 1));
            for z in z0..=z1 {
                for y in y0..=y1 {
                    for x in x0..=x1 {
                        // Only the shell: cells at index distance exactly `r`.
                        if (x - c[0]).abs().max((y - c[1]).abs()).max((z - c[2]).abs()) != r {
                            continue;
                        }
                        for &k in g.cell_items(x, y, z) {
                            let on = closest(p, &self.tris[k as usize]);
                            let d = (on - p).length_squared();
                            if d < best.0 {
                                best = (d, Some(on));
                            }
                        }
                    }
                }
            }
            if best.1.is_some() && best.0.sqrt() <= r as f32 * g.cell - slack {
                break;
            }
        }
        best.1.map(|on| (best.0.sqrt(), on))
    }
}

fn part_label(i: usize, p: &Part) -> String {
    let what = match p.shape {
        Shape::Prefab => p.prefab.clone().unwrap_or_default(),
        s => format!("{s:?}").to_lowercase(),
    };
    format!("#{i} {what}")
}

/// Whether a part is measured at all: seen by the camera, not thread-thin,
/// a closed shape (not an open cloth or a plant), not a `model` file.
pub fn measured(part: &Part) -> bool {
    part.camera
        && !part.size.iter().any(|s| *s < 0.012)
        && part.shape != Shape::Model
        && !matches!(part.prefab.as_deref(), Some("throw" | "monstera" | "potted_plant"))
}

/// The part's own matrix in its group, and the radius of a sphere around it.
pub fn part_place(part: &Part) -> (Mat4, f32) {
    (
        Mat4::from_rotation_translation(euler_quat(Vec3::from_array(part.rot)), Vec3::from_array(part.pos)),
        Vec3::from_array(part.size).length() * 0.5,
    )
}

/// One part placed by its group's world `matrix`: one solid, or one per slot
/// of a prefab (an armchair's frame is hard, its cushions soft).
pub fn part_solids(feature: &str, prop: &str, group: &str, index: usize, part: &Part, matrix: Mat4) -> Vec<Solid> {
    let mut out = Vec::new();
    if !matrix.is_finite() || !measured(part) {
        return out;
    }
    let t = matrix * part_place(part).0;
    let soft_prefab = matches!(part.prefab.as_deref(), Some("soft_box" | "cushion"));
    for (q, mesh) in crate::prefab::expand_parts(&[part]) {
        let m = mesh.unwrap_or_else(|| crate::shapes::build(q.shape, Vec3::from_array(q.size) * 0.5, &q.geom));
        let pos: Vec<Vec3> = m.pos.iter().map(|p| t.transform_point3(Vec3::from_array(*p))).collect();
        let mut tris = Vec::new();
        for c in m.idx.chunks_exact(3) {
            let (Some(a), Some(b), Some(cc)) = (pos.get(c[0] as usize), pos.get(c[1] as usize), pos.get(c[2] as usize)) else { continue };
            tris.push([*a, *b, *cc]);
        }
        use crate::texgen::Material as M;
        let soft = soft_prefab || matches!(q.material, M::Fabric | M::Leather | M::Carpet);
        let mut label = part_label(index, part);
        if part.shape == Shape::Prefab {
            label = format!("{label} ({:?})", q.material).to_lowercase();
        }
        out.extend(Solid::from_tris(feature, prop, group, index, label, soft, part.prefab.as_deref() == Some("cushion"), tris));
    }
    out
}

/// The parts of one prop group, placed by the group's world `matrix`. Parts
/// wholly outside `near` (a world box around the characters) are left out.
pub fn solids(feature: &str, prop: &str, group: &str, parts: &[(usize, &Part)], matrix: Mat4, near: Option<(Vec3, Vec3)>) -> Vec<Solid> {
    let mut out = Vec::new();
    if !matrix.is_finite() {
        return out;
    }
    let scale = matrix.to_scale_rotation_translation().0.max_element();
    for &(index, part) in parts {
        if let Some((lo, hi)) = near {
            let (place, radius) = part_place(part);
            let c = (matrix * place).transform_point3(Vec3::ZERO);
            if (c.clamp(lo, hi) - c).length() > radius * scale {
                continue;
            }
        }
        out.extend(part_solids(feature, prop, group, index, part, matrix));
    }
    out
}

/// Solids already built, by part and place: a room's furniture is measured
/// again and again and does not move.
#[derive(Default)]
pub struct SolidCache {
    map: HashMap<u64, Arc<Vec<Solid>>>,
}

impl SolidCache {
    /// What names a part in the cache, wherever it stands: work it out once
    /// for a part that is looked up many times ([`SolidCache::get_keyed`]).
    pub fn key(feature: &str, prop: &str, group: &str, index: usize, part: &Part) -> u64 {
        use std::hash::{Hash, Hasher};
        let mut h = std::collections::hash_map::DefaultHasher::new();
        (feature, prop, group, index).hash(&mut h);
        serde_json::to_string(part).unwrap_or_default().hash(&mut h);
        h.finish()
    }

    /// The solids of one part at `matrix` (built on first use).
    pub fn get(&mut self, feature: &str, prop: &str, group: &str, index: usize, part: &Part, matrix: Mat4) -> Arc<Vec<Solid>> {
        self.get_keyed(Self::key(feature, prop, group, index, part), feature, prop, group, index, part, matrix)
    }

    /// [`SolidCache::get`] with the part's [`SolidCache::key`] at hand.
    #[allow(clippy::too_many_arguments)]
    pub fn get_keyed(&mut self, part_key: u64, feature: &str, prop: &str, group: &str, index: usize, part: &Part, matrix: Mat4) -> Arc<Vec<Solid>> {
        use std::hash::{Hash, Hasher};
        let mut h = std::collections::hash_map::DefaultHasher::new();
        part_key.hash(&mut h);
        for v in matrix.to_cols_array() {
            v.to_bits().hash(&mut h);
        }
        let key = h.finish();
        if self.map.len() > 6000 {
            self.map.clear();
        }
        self.map.entry(key).or_insert_with(|| Arc::new(part_solids(feature, prop, group, index, part, matrix))).clone()
    }

    pub fn len(&self) -> usize {
        self.map.len()
    }

    pub fn is_empty(&self) -> bool {
        self.map.is_empty()
    }
}

/// Whether a ray from `o` along `dir` crosses triangle `t` ahead of it.
fn hit(o: Vec3, dir: Vec3, t: &[Vec3; 3]) -> bool {
    let (e1, e2) = (t[1] - t[0], t[2] - t[0]);
    let p = dir.cross(e2);
    let det = e1.dot(p);
    if det.abs() < 1e-12 {
        return false;
    }
    let inv = 1.0 / det;
    let s = o - t[0];
    let u = s.dot(p) * inv;
    if !(0.0..=1.0).contains(&u) {
        return false;
    }
    let q = s.cross(e1);
    let v = dir.dot(q) * inv;
    if v < 0.0 || u + v > 1.0 {
        return false;
    }
    e2.dot(q) * inv > 1e-6
}

/// Distance along `dir` from `o` to triangle `t`, when the ray crosses it.
fn ray(o: Vec3, dir: Vec3, t: &[Vec3; 3]) -> Option<f32> {
    let (e1, e2) = (t[1] - t[0], t[2] - t[0]);
    let p = dir.cross(e2);
    let det = e1.dot(p);
    if det.abs() < 1e-12 {
        return None;
    }
    let inv = 1.0 / det;
    let s = o - t[0];
    let u = s.dot(p) * inv;
    if !(0.0..=1.0).contains(&u) {
        return None;
    }
    let q = s.cross(e1);
    let v = dir.dot(q) * inv;
    if v < 0.0 || u + v > 1.0 {
        return None;
    }
    let d = e2.dot(q) * inv;
    (d > 1e-6).then_some(d)
}

/// Closest point on triangle `t` to `p` (Ericson, Real-Time Collision Detection 5.1.5).
fn closest(p: Vec3, t: &[Vec3; 3]) -> Vec3 {
    let (a, b, c) = (t[0], t[1], t[2]);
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

/// One body part inside one prop part.
#[derive(Clone, Debug, serde::Serialize)]
pub struct Finding {
    /// The humanoid bone the body part is, or hangs from.
    pub region: &'static str,
    /// Hair, skirt, tail…: not the bone's own skin.
    pub secondary: bool,
    /// Secondary: the model's node the deepest point is skinned to.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub node: Option<String>,
    pub feature: String,
    pub prop: String,
    pub group: String,
    pub part: usize,
    pub part_label: String,
    pub soft: bool,
    /// `loose cushion`, `soft` or `hard`: how much it gives.
    pub kind: &'static str,
    /// Vertices of that body part inside the part.
    pub points: usize,
    /// Deepest of them, millimetres: to the nearest surface; for a hard
    /// part, by the way out below when that is farther (it went through).
    pub depth_mm: f32,
    pub allowed_mm: f32,
    /// Deeper than allowed.
    pub clips: bool,
    /// The deepest point (world metres).
    pub at: [f32; 3],
    /// Which way the body part gets out (unit vector, world): by the
    /// shortest path to the surface, unless that leads away from the rest
    /// of the body part (a foot sunk through a cushion is nearer its
    /// underside): then back the way it went in.
    pub out: [f32; 3],
    /// How far the deepest point is from the surface going that way.
    pub exit_mm: f32,
}

impl Finding {
    /// Millimetres beyond what is allowed (0 when it only presses).
    pub fn excess_mm(&self) -> f32 {
        (self.depth_mm - self.allowed_mm).max(0.0)
    }

    /// One line of plain text.
    pub fn line(&self) -> String {
        let what = match (&self.node, self.secondary) {
            (Some(node), true) => format!("{} (hangs from {}: hair / cloth / accessory)", node, self.region),
            _ => self.region.to_string(),
        };
        format!(
            "{} is {} mm inside {}/{} {} ({}, {} mm allowed); it gets out {} {:?}, {} mm that way",
            what,
            self.depth_mm,
            self.feature,
            self.prop,
            self.part_label,
            self.kind,
            self.allowed_mm,
            way_words(self.out),
            self.out,
            self.exit_mm
        )
    }
}

/// A direction in a word (the vector follows it in the text).
pub fn way_words(out: [f32; 3]) -> &'static str {
    if out[1] > 0.75 {
        "upward"
    } else if out[1] < -0.75 {
        "downward"
    } else {
        "sideways toward"
    }
}

fn round3(v: Vec3) -> [f32; 3] {
    v.to_array().map(|x| (x * 1000.0).round() / 1000.0)
}

/// Every body part of a character (`points` as posed, one per vertex of
/// `skin`) inside any of `solids`, deepest first. Solids that enclose the
/// whole character (a room shell) are skipped: everything would be
/// "inside". `fast` measures the depth on fewer points (pose search).
pub fn measure(skin: &Skin, points: &[Vec3], solids: &[&Solid], fast: bool) -> Vec<Finding> {
    let mut out = Vec::new();
    if points.is_empty() || points.len() != skin.len() {
        return out;
    }
    let lo = points.iter().fold(Vec3::splat(f32::MAX), |a, p| a.min(*p));
    let hi = points.iter().fold(Vec3::splat(f32::MIN), |a, p| a.max(*p));
    let samples = if fast { DEPTH_SAMPLES_FAST } else { DEPTH_SAMPLES };
    let mut by_region: Vec<Vec<u32>> = vec![Vec::new(); skin.regions.len()];
    // Every body part's points added up: what is left after taking the
    // inside ones away is the part of it that sticks out.
    let mut whole: Vec<(Vec3, f32)> = vec![(Vec3::ZERO, 0.0); skin.regions.len()];
    for (i, p) in points.iter().enumerate() {
        let w = &mut whole[skin.region[i] as usize];
        *w = (w.0 + *p, w.1 + 1.0);
    }
    for s in solids {
        let disjoint = hi.cmplt(s.lo).any() || lo.cmpgt(s.hi).any();
        let encloses = s.lo.cmple(lo).all() && s.hi.cmpge(hi).all();
        if disjoint || encloses {
            continue;
        }
        for list in &mut by_region {
            list.clear();
        }
        let mut any = false;
        for (i, p) in points.iter().enumerate() {
            if s.contains(*p) {
                by_region[skin.region[i] as usize].push(i as u32);
                any = true;
            }
        }
        if !any {
            continue;
        }
        for (r, list) in by_region.iter().enumerate() {
            if list.is_empty() {
                continue;
            }
            let region = skin.regions[r];
            let step = list.len().div_ceil(samples).max(1);
            let mut deepest: (f32, usize, Vec3) = (0.0, list[0] as usize, Vec3::ZERO);
            for &i in list.iter().step_by(step) {
                let p = points[i as usize];
                // Deeper than half a metre reads as half a metre.
                let (d, on) = s.nearest(p, 0.5).unwrap_or((0.5, p + Vec3::Y * 0.5));
                if d > deepest.0 {
                    deepest = (d, i as usize, (on - p).normalize_or_zero());
                }
            }
            let depth_mm = deepest.0 * 1000.0;
            let allowed = s.allowed_mm(region.secondary);
            // The way out (see `Finding::out`).
            let inside: Vec3 = list.iter().map(|&i| points[i as usize]).sum();
            let (count, all) = (list.len() as f32, whole[r]);
            let towards_rest = (all.1 > count).then(|| (all.0 - inside) / (all.1 - count) - inside / count).filter(|d| d.length() > 0.005).map(Vec3::normalize);
            let from = points[deepest.1];
            let (out_way, exit_mm) = match towards_rest {
                // The nearest surface is on the side the rest of the body
                // part is on (a thigh sunk in a seat: up): that way.
                Some(rest) if deepest.2.dot(rest) < 0.0 => {
                    // It is on the far side (through a cushion's underside):
                    // back out the other way, or towards the rest of the
                    // part, whichever is shorter.
                    [-deepest.2, rest]
                        .into_iter()
                        .filter_map(|way| s.exit(from, way).map(|d| (way, d * 1000.0)))
                        .min_by(|a, b| a.1.total_cmp(&b.1))
                        .unwrap_or((deepest.2, depth_mm))
                }
                _ => (deepest.2, depth_mm),
            };
            // A hard part is not pressed into: what has gone through to
            // its far side is in by the way back out, not by the few
            // millimetres left to the other face (a pelvis 32 mm down
            // through a 40 mm seat board is not "8 mm inside", and it gets
            // no better by sinking further).
            let depth_mm = if s.soft { depth_mm } else { depth_mm.max(exit_mm) };
            out.push(Finding {
                region: region.bone,
                secondary: region.secondary,
                node: region.secondary.then(|| skin.node_name(deepest.1).map(str::to_string)).flatten(),
                feature: s.feature.clone(),
                prop: s.prop.clone(),
                group: s.group.clone(),
                part: s.part,
                part_label: s.label.clone(),
                soft: s.soft,
                kind: s.kind(),
                points: list.len(),
                depth_mm: (depth_mm * 10.0).round() / 10.0,
                allowed_mm: allowed,
                clips: depth_mm > allowed,
                at: round3(points[deepest.1]),
                out: round3(out_way),
                exit_mm: exit_mm.round(),
            });
        }
    }
    out.sort_by(|a, b| b.depth_mm.total_cmp(&a.depth_mm));
    out
}

/// How far `points` are from resting on something from above
/// ([`Solid::rest_gap`]): the smallest gap of any of them (0: one of them
/// rests on a solid), with that solid. `None` when nothing is under any of
/// them within `reach`.
pub fn rest<'a>(points: &[Vec3], solids: &[&'a Solid], reach: f32) -> Option<(f32, &'a Solid)> {
    let mut best: Option<(f32, &Solid)> = None;
    for s in solids {
        for p in points {
            let limit = best.map_or(reach, |b| b.0);
            if let Some(gap) = s.rest_gap(*p, limit)
                && best.is_none_or(|b| gap < b.0)
            {
                best = Some((gap, s));
                if gap <= 0.0 {
                    return best;
                }
            }
        }
    }
    best
}

/// How far `points` are from touching anything: the smallest distance
/// (metres) from one of them to a solid's surface, 0 when one is inside a
/// solid, with that solid. `None` when nothing is within `max`.
pub fn contact<'a>(points: &[Vec3], solids: &[&'a Solid], max: f32) -> Option<(f32, &'a Solid)> {
    let mut best: Option<(f32, &Solid)> = None;
    for s in solids {
        for p in points {
            let limit = best.map_or(max, |b| b.0);
            if limit <= 0.0 {
                return best;
            }
            if s.contains(*p) {
                best = Some((0.0, s));
                break;
            }
            if let Some((d, _)) = s.nearest(*p, limit)
                && d < limit
            {
                best = Some((d, s));
            }
        }
    }
    best
}

#[cfg(test)]
mod tests {
    use super::*;

    fn cube(size: f32, at: Vec3, soft: bool) -> Solid {
        let part: Part = serde_json::from_value(serde_json::json!({
            "shape": "box", "size": [size, size, size], "pos": at.to_array(),
            "material": if soft { "fabric" } else { "plain" }
        }))
        .unwrap();
        solids("f", "p", "", &[(0, &part)], Mat4::IDENTITY, None).pop().unwrap()
    }

    const HAND: Region = Region { bone: "rightHand", secondary: false };
    const HEAD: Region = Region { bone: "head", secondary: false };
    const HIPS: Region = Region { bone: "hips", secondary: false };
    const HAIR: Region = Region { bone: "head", secondary: true };

    #[test]
    fn finds_depth_region_and_way_out() {
        let s = cube(0.4, Vec3::new(0.0, 0.2, 0.0), false);
        // A "hand" 5 cm below the top face, a "head" well outside.
        let skin = Skin::from_points(&[(Vec3::new(0.0, 0.35, 0.0), 0, HAND), (Vec3::new(0.01, 0.36, 0.0), 0, HAND), (Vec3::new(0.0, 1.5, 0.0), 0, HEAD)]);
        let points = skin.posed(&[Mat4::IDENTITY]);
        let f = measure(&skin, &points, &[&s], false);
        assert_eq!(f.len(), 1);
        assert_eq!(f[0].region, "rightHand");
        assert_eq!(f[0].points, 2);
        assert!((f[0].depth_mm - 50.0).abs() < 1.0, "{}", f[0].depth_mm);
        assert!(f[0].clips);
        assert!((f[0].excess_mm() - (50.0 - HARD_MM)).abs() < 1.0);
        assert!(f[0].out[1] > 0.99, "{:?}", f[0].out);
        assert!((f[0].exit_mm - 50.0).abs() <= 1.0, "{}", f[0].exit_mm);
    }

    #[test]
    fn a_foot_through_a_thin_cushion_gets_out_the_way_it_went_in() {
        // A cushion 10 cm thick; a foot sunk 7 cm into it from above: its
        // sole is nearer the underside, its ankle is above the cushion.
        let part: Part = serde_json::from_value(serde_json::json!({"shape": "box", "size": [0.6, 0.1, 0.6], "pos": [0.0, 0.45, 0.0], "material": "fabric"})).unwrap();
        let cushion = solids("f", "p", "", &[(0, &part)], Mat4::IDENTITY, None).pop().unwrap();
        let foot = Region { bone: "leftFoot", secondary: false };
        let skin = Skin::from_points(&[(Vec3::new(0.0, 0.43, 0.0), 0, foot), (Vec3::new(0.02, 0.43, 0.0), 0, foot), (Vec3::new(0.0, 0.53, 0.0), 0, foot), (Vec3::new(0.0, 0.56, 0.02), 0, foot)]);
        let f = measure(&skin, &skin.posed(&[Mat4::IDENTITY]), &[&cushion], false);
        assert_eq!(f.len(), 1);
        assert!((f[0].depth_mm - 30.0).abs() < 1.0, "nearest surface: the underside, {}", f[0].depth_mm);
        assert!(f[0].out[1] > 0.9, "but the foot gets out upward: {:?}", f[0].out);
        assert!((f[0].exit_mm - 70.0).abs() <= 1.0, "{}", f[0].exit_mm);
    }

    #[test]
    fn through_a_thin_hard_board_is_as_deep_as_the_way_back_out() {
        // A seat board 4 cm thick, top at 0.45; a pelvis whose underside is
        // 32 mm below the top (8 mm from the underside), the rest above.
        let part: Part = serde_json::from_value(serde_json::json!({"shape": "box", "size": [0.42, 0.04, 0.42], "pos": [0.0, 0.43, 0.0], "material": "wood"})).unwrap();
        let board = solids("f", "p", "", &[(0, &part)], Mat4::IDENTITY, None).pop().unwrap();
        let skin = Skin::from_points(&[(Vec3::new(0.0, 0.418, 0.0), 0, HIPS), (Vec3::new(0.02, 0.418, 0.0), 0, HIPS), (Vec3::new(0.0, 0.55, 0.0), 0, HIPS), (Vec3::new(0.0, 0.6, 0.02), 0, HIPS)]);
        let f = measure(&skin, &skin.posed(&[Mat4::IDENTITY]), &[&board], false);
        assert_eq!(f.len(), 1);
        assert!(f[0].out[1] > 0.9, "out upward: {:?}", f[0].out);
        assert!((f[0].exit_mm - 32.0).abs() <= 1.0, "{}", f[0].exit_mm);
        assert!((f[0].depth_mm - 32.0).abs() <= 1.0, "a hard part: the way back out, not the 8 mm to its underside: {}", f[0].depth_mm);
        assert!(f[0].clips);
    }

    #[test]
    fn soft_parts_allow_a_press_and_shells_are_skipped() {
        let seat = cube(0.4, Vec3::new(0.0, 0.2, 0.0), true);
        let skin = Skin::from_points(&[(Vec3::new(0.0, 0.39, 0.0), 0, HIPS), (Vec3::new(0.0, 0.9, 0.0), 0, HIPS)]);
        let points = skin.posed(&[Mat4::IDENTITY]);
        let f = measure(&skin, &points, &[&seat], false);
        assert_eq!(f.len(), 1);
        assert!(!f[0].clips, "10 mm into a cushion is a press");
        let room = cube(10.0, Vec3::new(0.0, 0.0, 0.0), false);
        assert!(measure(&skin, &points, &[&room], false).is_empty());
    }

    #[test]
    fn hair_is_reported_apart_with_its_own_allowance() {
        let back = cube(0.4, Vec3::new(0.0, 0.2, 0.0), false);
        // (A third point outside: a part around the whole figure is a shell.)
        let skin = Skin::from_points(&[(Vec3::new(0.0, 0.392, 0.0), 0, HAIR), (Vec3::new(0.0, 0.392, 0.05), 0, HEAD), (Vec3::new(0.0, 1.0, 0.0), 0, HIPS)]);
        let points = skin.posed(&[Mat4::IDENTITY]);
        let f = measure(&skin, &points, &[&back], false);
        assert_eq!(f.len(), 2);
        let hair = f.iter().find(|x| x.secondary).unwrap();
        let head = f.iter().find(|x| !x.secondary).unwrap();
        assert!(!hair.clips && head.clips, "8 mm: fine for hair on a hard part, not for the head");
    }

    #[test]
    fn the_palette_moves_the_points() {
        let s = cube(0.4, Vec3::new(0.0, 0.2, 0.0), false);
        // The hand on palette entry 0, the head (outside) on entry 1.
        let skin = Skin::from_points(&[(Vec3::new(0.0, 0.3, 0.0), 0, HAND), (Vec3::new(0.0, 1.5, 0.0), 1, HEAD)]);
        assert_eq!(measure(&skin, &skin.posed(&[Mat4::IDENTITY, Mat4::IDENTITY]), &[&s], false).len(), 1);
        let lifted = skin.posed(&[Mat4::from_translation(Vec3::Y * 0.2), Mat4::IDENTITY]);
        assert!(measure(&skin, &lifted, &[&s], false).is_empty());
    }

    #[test]
    fn nearest_surface_matches_brute_force() {
        let part: Part = serde_json::from_value(serde_json::json!({"shape": "sphere", "size": [0.6, 0.4, 0.5], "pos": [0.1, 0.3, -0.2]})).unwrap();
        let s = solids("f", "p", "", &[(0, &part)], Mat4::from_rotation_y(0.4), None).pop().unwrap();
        let mut seed = 7u32;
        let mut rnd = || {
            seed = seed.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
            (seed >> 8) as f32 / (1u32 << 24) as f32
        };
        for _ in 0..300 {
            let p = Vec3::new(rnd() - 0.4, rnd() * 0.9 - 0.1, rnd() - 0.7);
            let brute = s.tris.iter().map(|t| (closest(p, t) - p).length()).fold(f32::MAX, f32::min);
            match s.nearest(p, 0.25) {
                Some((d, on)) => {
                    assert!((d - brute).abs() < 1e-4, "{p:?}: grid {d} brute {brute}");
                    assert!(((on - p).length() - d).abs() < 1e-4);
                }
                None => assert!(brute > 0.25 - 1e-4, "{p:?}: missed a surface {brute} away"),
            }
        }
    }

    #[test]
    fn contact_is_zero_inside_and_the_gap_outside() {
        let seat = cube(0.4, Vec3::new(0.0, 0.2, 0.0), true);
        let resting = [Vec3::new(0.0, 0.39, 0.0)];
        assert_eq!(contact(&resting, &[&seat], 0.2).map(|c| c.0), Some(0.0));
        let floating = [Vec3::new(0.0, 0.46, 0.0), Vec3::new(0.1, 0.5, 0.0)];
        let gap = contact(&floating, &[&seat], 0.2).unwrap().0;
        assert!((gap - 0.06).abs() < 1e-3, "{gap}");
        assert!(contact(&[Vec3::new(0.0, 2.0, 0.0)], &[&seat], 0.2).is_none());
    }

    #[test]
    fn resting_means_held_up_from_below() {
        let seat = cube(0.4, Vec3::new(0.0, 0.2, 0.0), true);
        // Pressed 1 cm into the top; 6 cm above it.
        assert_eq!(rest(&[Vec3::new(0.0, 0.39, 0.0)], &[&seat], 0.2).map(|c| c.0), Some(0.0));
        let gap = rest(&[Vec3::new(0.05, 0.46, 0.0)], &[&seat], 0.2).unwrap().0;
        assert!((gap - 0.06).abs() < 1e-3, "{gap}");
        // Beside it (touching its side), under it, deep inside it: it
        // does not hold the point up.
        assert!(rest(&[Vec3::new(0.205, 0.2, 0.0)], &[&seat], 0.2).is_none());
        assert!(rest(&[Vec3::new(0.0, -0.05, 0.0)], &[&seat], 0.2).is_none());
        assert!(rest(&[Vec3::new(0.0, 0.2, 0.0)], &[&seat], 0.2).is_none());
        // The nearest of several points counts.
        let pts = [Vec3::new(0.0, 0.9, 0.0), Vec3::new(0.0, 0.41, 0.1)];
        assert!((rest(&pts, &[&seat], 0.6).unwrap().0 - 0.01).abs() < 1e-3);
        // A cushion leaning steeply (70° from level) holds nothing up,
        // neither a point just above its face nor one pressed into it.
        let part: Part = serde_json::from_value(serde_json::json!({"shape": "box", "size": [0.4, 0.08, 0.4], "pos": [0.0, 0.3, 0.0], "rot": [70, 0, 0], "material": "fabric"})).unwrap();
        let leaning = solids("f", "p", "", &[(0, &part)], Mat4::IDENTITY, None).pop().unwrap();
        for dy in [0.03f32, -0.01] {
            let on_face = Vec3::new(0.0, 0.3 + (0.04 / 70f32.to_radians().cos()) + dy, 0.0);
            assert!(rest(&[on_face], &[&leaning], 0.2).is_none(), "{dy}");
        }
    }

    #[test]
    fn fingers_count_as_the_hand() {
        assert_eq!(region_of(rig::HumanoidBone::RightIndexProximal), "rightHand");
        assert_eq!(region_of(rig::HumanoidBone::LeftToes), "leftFoot");
        assert_eq!(region_of(rig::HumanoidBone::LeftLowerLeg), "leftLowerLeg");
    }

    #[test]
    fn the_cache_builds_a_part_once_per_place() {
        let part: Part = serde_json::from_value(serde_json::json!({"shape": "box", "size": [0.2, 0.2, 0.2]})).unwrap();
        let mut cache = SolidCache::default();
        let a = cache.get("f", "p", "", 0, &part, Mat4::IDENTITY);
        let b = cache.get("f", "p", "", 0, &part, Mat4::IDENTITY);
        assert!(Arc::ptr_eq(&a, &b));
        let moved = cache.get("f", "p", "", 0, &part, Mat4::from_translation(Vec3::X));
        assert!(!Arc::ptr_eq(&a, &moved));
        assert_eq!(cache.len(), 2);
    }
}
