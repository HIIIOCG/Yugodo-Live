//! The measurement table (`GET /api/window/measure`): what is on the stage
//! right now, as numbers. An AI compares them with what the user asked for
//! instead of judging a small picture: each character's posture, what it
//! rests on and what its hands hold; each feature prop's size, place and
//! support; what the camera has in frame and what hides it; where the light
//! comes from; the picture's brightness and warmth, and how much of it
//! changed since the asker's previous measurement.
//!
//! The window copies a [`Scene`] out (joint positions, prop matrices and
//! their shared meshes, the frame's pixels: cheap); everything else here
//! runs on the asking thread. The thresholds and where they come from are
//! in docs/research/2026-12-08_measure-thresholds.md.

use crate::model::Model;
use glam::{Mat4, Vec3};
use serde_json::{Value, json};
use std::sync::Arc;

/// The trunk (hips to neck) further than this from upright: lying when
/// the thighs have left the vertical too, bent over when they have not
/// (REBA, RULA and ISO 11226 all end their trunk scale at 60°).
pub const LYING_TRUNK_DEG: f32 = 60.0;
/// The thighs (hip to knee) further than this from hanging straight down:
/// sitting (or squatting, with the feet under the hips and no seat).
pub const SITTING_THIGH_DEG: f32 = 45.0;
/// The shins (knee to ankle) further than this from hanging straight down
/// while the thighs are not raised: kneeling.
pub const KNEELING_SHIN_DEG: f32 = 60.0;
/// A thing rests on what is below it when the gap is at most this (metres).
pub const REST_GAP: f32 = 0.03;
/// How far below the hips a seat is looked for (metres).
const SEAT_REACH: f32 = 0.45;
/// How far below an ankle the ground is looked for (metres).
const FOOT_REACH: f32 = 0.25;
/// Hips this close to the floor with no seat under them: on the floor.
const FLOOR_SEAT: f32 = 0.30;
/// A foot's length as a share of the body height (Drillis & Contini 1966:
/// 0.152 H): the hips of a squat stay within it of the ankles.
const FOOT_LENGTH: f32 = 0.152;
/// A hand is at a thing when the wrist is within half a hand's length of
/// its surface, as a share of the body height (Drillis & Contini 1966:
/// hand length 0.108 H).
const HAND_REACH: f32 = 0.054;
/// A thing attached to a hand is in it when its surface is within a
/// hand's length of the wrist (farther is beyond the fingertips).
const HAND_LENGTH: f32 = 0.108;
/// Cells across the thumbnail the picture statistics are read from.
const THUMB_W: usize = 48;
/// A cell counts as changed when one of its channels moved by more than
/// this (0–1, as displayed) plus [`EDGE_SHARE`] of the cell's own spread
/// (the standard deviation of its pixels' luma): a cell on an edge moves
/// with the character's idle sway, a flat one only when something changed.
pub const CELL_STEP: f32 = 0.03;
pub const EDGE_SHARE: f32 = 0.5;
/// Less than this share of changed cells: nothing visible changed.
pub const STILL: f32 = 0.002;
/// What the numbers of the table are measured in. Left and right are said
/// both ways because that is where requests go wrong: a character facing
/// the camera has its own left on the right side of the picture.
pub const STAGE: &str = "metres; +Y up, the floor is y = 0; a character at yaw 0 faces +Z, where the default camera stands, so its own left (+X) is the right side of the picture; picture x runs left to right and y top to bottom (0–1); brightness 0–1 as displayed; warmth = red − blue (+ = warm)";
/// Brightness and warmth are said to have changed beyond these steps.
pub const BRIGHTNESS_STEP: f32 = 0.02;
pub const WARMTH_STEP: f32 = 0.01;
/// Colours are said to have changed when they are more than this many
/// times as saturated as before, or less than one part in it: at 1.11
/// times the bundled character changes by one just-noticeable step
/// (ΔE*ab 2.3; docs/research/2026-12-08_measure-thresholds.md, sections 6
/// and 7). A ratio, because the same grade moves the mean by little in a
/// picture that is mostly a grey wall and by a lot in a colourful one.
pub const COLOUR_RATIO: f32 = 1.10;
/// ...where there is colour to speak of: with less saturation than this
/// before and after, the ratio is noise (four times the 0.001 the idle
/// sway moves the picture's saturation by).
pub const COLOUR_FLOOR: f32 = 0.004;
/// The picture's contrast is said to have changed beyond this: three times
/// what the idle sway moves it by when nothing is changed (0.002).
pub const CONTRAST_STEP: f32 = 0.006;
/// A thing counts as in the picture with at least this share of it inside.
pub const IN_FRAME: f32 = 0.5;
/// A thing is flagged as hidden from this share on; a character from
/// [`BODY_HIDDEN`] on.
pub const THING_HIDDEN: f32 = 0.7;
pub const BODY_HIDDEN: f32 = 0.5;
/// Triangles per chunk of a prop's mesh (each chunk has its own box).
const CHUNK: usize = 96;
/// Points of a thing that are looked at from the camera.
const SAMPLES: usize = 24;
/// Things listed one per line before the rest is counted.
const LISTED: usize = 10;
/// Names in the one-line summary of the other things.
const NAMED: usize = 12;

/// Everything the measurements read, copied out of the window.
pub struct Scene {
    pub eye: Vec3,
    pub view_proj: Mat4,
    pub fov_y_deg: f32,
    /// Unit vector from the stage towards the main light.
    pub light: Option<Vec3>,
    /// The light's warmth (−1…+1) and its brightness in stops, as the manual
    /// exposure and as the compensation of the automatic one
    /// (`crate::tree::light_grade`).
    pub grade: Option<(f64, f64, f64)>,
    /// The scenery shown, if any (its own geometry is not measured).
    pub scenery: Option<String>,
    pub characters: Vec<Character>,
    pub things: Vec<Thing>,
    pub picture: Option<Picture>,
    /// Why there is no picture.
    pub picture_error: Option<String>,
    /// The window could not draw the last change before answering.
    pub stale: bool,
}

/// The 3D view as shown: 8-bit sRGB RGB, top row first.
pub struct Picture {
    pub width: u32,
    pub height: u32,
    pub rgb: Vec<u8>,
}

/// World positions of a character's joints now; pairs are left, right.
#[derive(Debug, Default, Clone, Copy)]
pub struct Joints {
    pub hips: Option<Vec3>,
    pub chest: Option<Vec3>,
    pub neck: Option<Vec3>,
    pub head: Option<Vec3>,
    pub upper_leg: [Option<Vec3>; 2],
    pub knee: [Option<Vec3>; 2],
    pub foot: [Option<Vec3>; 2],
    pub upper_arm: [Option<Vec3>; 2],
    pub elbow: [Option<Vec3>; 2],
    pub hand: [Option<Vec3>; 2],
}

pub struct Character {
    pub row: usize,
    pub title: String,
    /// Where it stands (its feet at the origin, facing +Z).
    pub place: Mat4,
    /// Height of the model in its rest pose (metres).
    pub height: f32,
    /// From the head joint to the top of the head (rest pose, metres).
    pub head_top: f32,
    /// Which way the top of the head and the face point now.
    pub head_up: Vec3,
    pub head_forward: Vec3,
    pub joints: Joints,
}

#[derive(Debug, Clone, PartialEq)]
pub enum Attach {
    World,
    Character(usize),
    /// Row and VRM bone name (`"rightHand"`).
    Bone(usize, String),
}

/// One group of a prop as drawn: its model (or, without one, its box) in
/// its own frame, and where that frame is.
pub struct Part {
    pub model: Option<Arc<Model>>,
    pub matrix: Mat4,
    pub lo: Vec3,
    pub hi: Vec3,
}

/// One feature prop (all its groups).
pub struct Thing {
    pub feature: String,
    pub prop: String,
    pub attach: Attach,
    pub parts: Vec<Part>,
    /// Put out of sight (held by a character that walked away).
    pub parked: bool,
}

/// Which things get a line of their own (and flags).
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Focus<'a> {
    /// All of them.
    All,
    /// None: only their names, in and out of frame.
    Names,
    /// Those of one feature; the others by name.
    Feature(&'a str),
}

impl Focus<'_> {
    fn on(&self, thing: &Thing) -> bool {
        match self {
            Focus::All => true,
            Focus::Names => false,
            Focus::Feature(id) => thing.feature == *id,
        }
    }
}

fn luma(c: [f32; 3]) -> f32 {
    0.2126 * c[0] + 0.7152 * c[1] + 0.0722 * c[2]
}

/// The picture reduced to a few cells.
#[derive(Debug, Clone)]
pub struct Thumb {
    pub w: usize,
    pub h: usize,
    pub cells: Vec<[f32; 3]>,
    /// Per cell: the standard deviation of its pixels' luma.
    pub spread: Vec<f32>,
    /// Mean luma of the picture as displayed (0 black, 1 white).
    pub brightness: f32,
    /// Mean red minus mean blue as displayed (+ warm, − cool).
    pub warmth: f32,
    /// Mean over the cells of the largest minus the smallest channel as
    /// displayed (0 grey, 1 pure colour).
    pub saturation: f32,
    /// Standard deviation of the cells' luma (0: one flat tone).
    pub contrast: f32,
}

/// What a measurement keeps for the asker's next one to be compared with.
#[derive(Debug, Clone)]
pub struct Baseline {
    pub thumb: Thumb,
    /// Per character row: brightness, warmth and saturation of the
    /// picture over its head and trunk.
    pub tones: Vec<(usize, [f32; 3])>,
    /// What the motion check found wrong at that measurement (the caller
    /// fills it: src/server.rs), numbers taken out, so that the next table
    /// can say which problems were there before the change.
    pub problems: Vec<String>,
}

impl Thumb {
    pub fn of(p: &Picture) -> Option<Thumb> {
        let (w, h) = (p.width as usize, p.height as usize);
        if w == 0 || h == 0 || p.rgb.len() < w * h * 3 {
            return None;
        }
        let tw = THUMB_W.min(w);
        let th = ((tw * h + w / 2) / w).clamp(1, h);
        let mut sum = vec![[0u64; 3]; tw * th];
        // Luma of a pixel in 1/10000 of the 8-bit step, and its square.
        let mut light = vec![(0u64, 0u64); tw * th];
        let mut count = vec![0u64; tw * th];
        for y in 0..h {
            let cy = y * th / h;
            let row = &p.rgb[y * w * 3..(y + 1) * w * 3];
            for x in 0..w {
                let i = cy * tw + x * tw / w;
                let px = &row[x * 3..x * 3 + 3];
                for c in 0..3 {
                    sum[i][c] += px[c] as u64;
                }
                let l = (2126 * px[0] as u64 + 7152 * px[1] as u64 + 722 * px[2] as u64) / 100;
                light[i].0 += l;
                light[i].1 += l * l;
                count[i] += 1;
            }
        }
        let spread: Vec<f32> = light
            .iter()
            .zip(&count)
            .map(|(&(l, ll), &n)| {
                let n = n.max(1) as f64;
                let mean = l as f64 / n;
                ((ll as f64 / n - mean * mean).max(0.0).sqrt() / 25_500.0) as f32
            })
            .collect();
        let cells: Vec<[f32; 3]> = sum
            .iter()
            .zip(&count)
            .map(|(s, &n)| {
                let k = 1.0 / (255.0 * n.max(1) as f64);
                [(s[0] as f64 * k) as f32, (s[1] as f64 * k) as f32, (s[2] as f64 * k) as f32]
            })
            .collect();
        let n = cells.len() as f32;
        let mean = cells.iter().fold([0.0f32; 3], |a, c| [a[0] + c[0] / n, a[1] + c[1] / n, a[2] + c[2] / n]);
        let saturation = cells.iter().map(|c| c[0].max(c[1]).max(c[2]) - c[0].min(c[1]).min(c[2])).sum::<f32>() / n;
        let brightness = luma(mean);
        let contrast = (cells.iter().map(|c| (luma(*c) - brightness).powi(2)).sum::<f32>() / n).sqrt();
        Some(Thumb { w: tw, h: th, cells, spread, brightness, warmth: mean[0] - mean[2], saturation, contrast })
    }

    /// Share of the cells that differ from `before` (none when the picture
    /// has another shape now).
    pub fn changed(&self, before: &Thumb) -> Option<f32> {
        if (self.w, self.h) != (before.w, before.h) || self.cells.is_empty() {
            return None;
        }
        let moved = (0..self.cells.len())
            .filter(|&i| {
                let step = CELL_STEP + EDGE_SHARE * self.spread[i].max(before.spread[i]);
                (0..3).any(|c| (self.cells[i][c] - before.cells[i][c]).abs() > step)
            })
            .count();
        Some(moved as f32 / self.cells.len() as f32)
    }

    /// Brightness, warmth and saturation of the cells in a box of the
    /// picture (corners in 0–1, x across and y down); none when the box is
    /// outside it. A cell counts by the share of it inside the box: the box
    /// follows a character that sways, and whole cells would come and go a
    /// column at a time (a fifth of a trunk four cells wide).
    pub fn tone(&self, lo: [f32; 2], hi: [f32; 2]) -> Option<[f32; 3]> {
        if self.cells.is_empty() || hi[0] < 0.0 || hi[1] < 0.0 || lo[0] > 1.0 || lo[1] > 1.0 || lo[0] > hi[0] || lo[1] > hi[1] {
            return None;
        }
        // The cells a span touches, each with the length of it inside the
        // span (in cells; a span thinner than a cell still counts its cell).
        let cover = |lo: f32, hi: f32, n: usize| -> Vec<(usize, f32)> {
            let (a, b) = (lo.clamp(0.0, 1.0) * n as f32, hi.clamp(0.0, 1.0) * n as f32);
            let (first, last) = ((a as usize).min(n - 1), (b as usize).min(n - 1));
            (first..=last).map(|i| (i, (b.min(i as f32 + 1.0) - a.max(i as f32)).max(1e-3))).collect()
        };
        let (across, down) = (cover(lo[0], hi[0], self.w), cover(lo[1], hi[1], self.h));
        let (mut sum, mut saturation, mut n) = ([0.0f32; 3], 0.0f32, 0.0f32);
        for &(y, wy) in &down {
            for &(x, wx) in &across {
                let (c, k) = (self.cells[y * self.w + x], wx * wy);
                sum = [sum[0] + c[0] * k, sum[1] + c[1] * k, sum[2] + c[2] * k];
                saturation += (c[0].max(c[1]).max(c[2]) - c[0].min(c[1]).min(c[2])) * k;
                n += k;
            }
        }
        let mean = [sum[0] / n, sum[1] / n, sum[2] / n];
        Some([luma(mean), mean[0] - mean[2], saturation / n])
    }
}

/// How the colours changed from a saturation `was` to `now`, in the
/// table's words; none within a step, or where there is no colour to
/// speak of.
pub fn colour_words(now: f32, was: f32) -> Option<String> {
    if now.max(was) < COLOUR_FLOOR {
        return None;
    }
    if was < COLOUR_FLOOR / 4.0 {
        return Some("more colourful (it was black and white)".to_string());
    }
    let ratio = now / was;
    if ratio > COLOUR_RATIO {
        Some(format!("more colourful (colours ×{ratio:.2})"))
    } else if ratio < 1.0 / COLOUR_RATIO {
        Some(format!("less colourful (colours ×{ratio:.2})"))
    } else {
        None
    }
}

// -- Geometry ---------------------------------------------------------------

struct Chunk {
    lo: Vec3,
    hi: Vec3,
    tris: Vec<[Vec3; 3]>,
    /// Hides what is behind it (not glass).
    opaque: bool,
    /// Drawn from both sides; else only where its front faces the camera.
    two_sided: bool,
}

fn bounds(points: impl Iterator<Item = Vec3>) -> (Vec3, Vec3) {
    points.fold((Vec3::splat(f32::INFINITY), Vec3::splat(f32::NEG_INFINITY)), |(lo, hi), p| (lo.min(p), hi.max(p)))
}

fn corners(lo: Vec3, hi: Vec3) -> [Vec3; 8] {
    std::array::from_fn(|i| Vec3::new(if i & 1 == 0 { lo.x } else { hi.x }, if i & 2 == 0 { lo.y } else { hi.y }, if i & 4 == 0 { lo.z } else { hi.z }))
}

/// A box (in its own frame, placed by `matrix`) as twelve triangles.
fn box_chunk(lo: Vec3, hi: Vec3, matrix: Mat4) -> Chunk {
    let c = corners(lo, hi).map(|p| matrix.transform_point3(p));
    const FACES: [[usize; 4]; 6] = [[0, 1, 3, 2], [4, 6, 7, 5], [0, 4, 5, 1], [2, 3, 7, 6], [0, 2, 6, 4], [1, 5, 7, 3]];
    let tris: Vec<[Vec3; 3]> = FACES.iter().flat_map(|f| [[c[f[0]], c[f[1]], c[f[2]]], [c[f[0]], c[f[2]], c[f[3]]]]).collect();
    let (lo, hi) = bounds(c.into_iter());
    Chunk { lo, hi, tris, opaque: true, two_sided: true }
}

/// A prop group's triangles in the world, in chunks with a box each. What
/// the camera does not draw (`camera: false` parts) is left out.
fn chunks_of(part: &Part) -> Vec<Chunk> {
    let mut out = Vec::new();
    let Some(model) = &part.model else {
        if part.lo.is_finite() && part.hi.is_finite() && part.matrix.is_finite() {
            out.push(box_chunk(part.lo, part.hi, part.matrix));
        }
        return out;
    };
    let offstage = crate::feature::offstage_draws(model);
    for (d, draw) in model.draws.iter().enumerate() {
        if offstage.get(d).copied().unwrap_or(false) {
            continue;
        }
        let Some(stream) = model.streams.get(draw.stream) else { continue };
        let material = model.materials.get(draw.material);
        let opaque = !material.is_some_and(|m| m.alpha_mode == crate::vrm::AlphaMode::Blend);
        let two_sided = material.is_none_or(|m| m.double_sided);
        let at = |i: u32| -> Option<Vec3> {
            let v = stream.vertices.get(i as usize)?;
            let joint = model.palette.get(draw.joint_offset as usize + v.joints[0] as usize).copied().unwrap_or(Mat4::IDENTITY);
            let p = (part.matrix * joint).transform_point3(Vec3::from_array(v.position));
            p.is_finite().then_some(p)
        };
        for block in draw.indices.chunks(3 * CHUNK) {
            let tris: Vec<[Vec3; 3]> = block.chunks_exact(3).filter_map(|t| Some([at(t[0])?, at(t[1])?, at(t[2])?])).collect();
            if tris.is_empty() {
                continue;
            }
            let (lo, hi) = bounds(tris.iter().flatten().copied());
            out.push(Chunk { lo, hi, tris, opaque, two_sided });
        }
    }
    out
}

/// Whether the segment from `a` along `d` (to `a + d`) passes through the box.
fn segment_box(a: Vec3, d: Vec3, lo: Vec3, hi: Vec3) -> bool {
    let (mut t0, mut t1) = (0.0f32, 1.0f32);
    for i in 0..3 {
        if d[i].abs() < 1e-9 {
            if a[i] < lo[i] || a[i] > hi[i] {
                return false;
            }
            continue;
        }
        let (mut n, mut f) = ((lo[i] - a[i]) / d[i], (hi[i] - a[i]) / d[i]);
        if n > f {
            std::mem::swap(&mut n, &mut f);
        }
        t0 = t0.max(n);
        t1 = t1.min(f);
        if t0 > t1 {
            return false;
        }
    }
    true
}

/// Where along the segment `a + t·d` (0–1) it crosses the triangle.
fn segment_tri(a: Vec3, d: Vec3, t: &[Vec3; 3]) -> Option<f32> {
    let (e1, e2) = (t[1] - t[0], t[2] - t[0]);
    let p = d.cross(e2);
    let det = e1.dot(p);
    if det.abs() < 1e-12 {
        return None;
    }
    let inv = 1.0 / det;
    let s = a - t[0];
    let u = s.dot(p) * inv;
    if !(0.0..=1.0).contains(&u) {
        return None;
    }
    let q = s.cross(e1);
    let v = d.dot(q) * inv;
    if v < 0.0 || u + v > 1.0 {
        return None;
    }
    let at = e2.dot(q) * inv;
    (0.0..=1.0).contains(&at).then_some(at)
}

/// The first crossing of the segment with the chunks (0–1 along it). With
/// `seen`, only what a camera at `a` sees: opaque, and one-sided faces only
/// from their front.
fn first_hit<'a>(chunks: impl Iterator<Item = &'a Chunk>, a: Vec3, d: Vec3, seen: bool) -> Option<f32> {
    let mut best: Option<f32> = None;
    for c in chunks {
        if (seen && !c.opaque) || !segment_box(a, d, c.lo, c.hi) {
            continue;
        }
        for t in &c.tris {
            if seen && !c.two_sided && (t[1] - t[0]).cross(t[2] - t[0]).dot(d) >= 0.0 {
                continue;
            }
            if let Some(at) = segment_tri(a, d, t)
                && best.is_none_or(|b| at < b)
            {
                best = Some(at);
            }
        }
    }
    best
}

/// The point of the triangle nearest to `p` (Ericson, Real-Time Collision
/// Detection, 5.1.5).
fn nearest_on_tri(p: Vec3, t: &[Vec3; 3]) -> Vec3 {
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
    if va <= 0.0 && d4 - d3 >= 0.0 && d5 - d6 >= 0.0 {
        return b + (c - b) * ((d4 - d3) / ((d4 - d3) + (d5 - d6)));
    }
    let k = 1.0 / (va + vb + vc);
    a + ab * (vb * k) + ac * (vc * k)
}

/// Whether a surface of the chunks is within `reach` of `p`.
fn surface_within<'a>(mut chunks: impl Iterator<Item = &'a Chunk>, p: Vec3, reach: f32) -> bool {
    chunks.any(|c| (p.clamp(c.lo, c.hi) - p).length() <= reach && c.tris.iter().any(|t| (nearest_on_tri(p, t) - p).length() <= reach))
}

/// How far the nearest surface of the chunks is from `p`.
fn surface_distance<'a>(chunks: impl Iterator<Item = &'a Chunk>, p: Vec3) -> f32 {
    let mut best = f32::INFINITY;
    for c in chunks {
        if (p.clamp(c.lo, c.hi) - p).length() < best {
            best = c.tris.iter().map(|t| (nearest_on_tri(p, t) - p).length()).fold(best, f32::min);
        }
    }
    best
}

/// Distance between the segment `a`–`b` and the segment `c`–`d`.
fn segment_distance(a: Vec3, b: Vec3, c: Vec3, d: Vec3) -> f32 {
    let (u, v, w) = (b - a, d - c, a - c);
    let (uu, uv, vv, uw, vw) = (u.dot(u), u.dot(v), v.dot(v), u.dot(w), v.dot(w));
    let den = uu * vv - uv * uv;
    let mut s = if den > 1e-9 { ((uv * vw - vv * uw) / den).clamp(0.0, 1.0) } else { 0.0 };
    let mut t = if vv > 1e-9 { ((uv * s + vw) / vv).clamp(0.0, 1.0) } else { 0.0 };
    if uu > 1e-9 {
        s = ((uv * t - uw) / uu).clamp(0.0, 1.0);
    }
    if vv > 1e-9 {
        t = ((uv * s + vw) / vv).clamp(0.0, 1.0);
    }
    ((a + u * s) - (c + v * t)).length()
}

fn angle_deg(a: Vec3, b: Vec3) -> f32 {
    match (a.try_normalize(), b.try_normalize()) {
        (Some(a), Some(b)) => a.dot(b).clamp(-1.0, 1.0).acos().to_degrees(),
        _ => 0.0,
    }
}

/// A world point in the picture: x 0 (left) to 1 (right), y 0 (top) to 1
/// (bottom); outside that range it is out of frame. None behind the camera.
pub fn in_picture(view_proj: Mat4, p: Vec3) -> Option<[f32; 2]> {
    let clip = view_proj * p.extend(1.0);
    if clip.w <= 1e-4 {
        return None;
    }
    let ndc = clip.truncate() / clip.w;
    Some([ndc.x * 0.5 + 0.5, 0.5 - ndc.y * 0.5])
}

fn framed(s: Option<[f32; 2]>) -> bool {
    s.is_some_and(|s| (0.0..=1.0).contains(&s[0]) && (0.0..=1.0).contains(&s[1]))
}

/// The box around these points in the picture, cut to it: its corners, and
/// none when nothing of it is inside (points behind the camera left out).
fn frame_box(view_proj: Mat4, points: impl Iterator<Item = Vec3>) -> Option<([f32; 2], [f32; 2])> {
    let (mut lo, mut hi) = ([f32::INFINITY; 2], [f32::NEG_INFINITY; 2]);
    for s in points.filter_map(|p| in_picture(view_proj, p)) {
        for i in 0..2 {
            lo[i] = lo[i].min(s[i]);
            hi[i] = hi[i].max(s[i]);
        }
    }
    let (lo, hi) = ([lo[0].max(0.0), lo[1].max(0.0)], [hi[0].min(1.0), hi[1].min(1.0)]);
    (lo[0] <= hi[0] && lo[1] <= hi[1]).then_some((lo, hi))
}

// -- Characters -------------------------------------------------------------

/// standing / sitting / lying / kneeling, with the trunk's angle from
/// upright and the thighs' from hanging straight down (degrees).
pub fn posture(j: &Joints) -> Option<(&'static str, f32, f32)> {
    let hips = j.hips?;
    let top = j.neck.or(j.chest).or(j.head)?;
    let trunk = angle_deg(top - hips, Vec3::Y);
    let mean = |angles: Vec<f32>| if angles.is_empty() { 0.0 } else { angles.iter().sum::<f32>() / angles.len() as f32 };
    let thigh = mean((0..2).filter_map(|s| Some(angle_deg(j.knee[s]? - j.upper_leg[s]?, Vec3::NEG_Y))).collect());
    let shin = mean((0..2).filter_map(|s| Some(angle_deg(j.foot[s]? - j.knee[s]?, Vec3::NEG_Y))).collect());
    let name = if trunk >= LYING_TRUNK_DEG && thigh >= SITTING_THIGH_DEG {
        "lying"
    } else if trunk >= LYING_TRUNK_DEG {
        // A deep bow: the legs still carry it.
        "standing bent over"
    } else if thigh >= SITTING_THIGH_DEG {
        "sitting"
    } else if shin >= KNEELING_SHIN_DEG {
        "kneeling"
    } else {
        "standing"
    };
    Some((name, trunk, thigh))
}

/// The body as capsules (what hides things behind it).
fn capsules(c: &Character) -> Vec<(Vec3, Vec3, f32)> {
    let j = &c.joints;
    let mut out = Vec::new();
    let mut add = |a: Option<Vec3>, b: Option<Vec3>, r: f32| {
        if let (Some(a), Some(b)) = (a, b) {
            out.push((a, b, r));
        }
    };
    let chest = j.chest.or(j.neck);
    add(j.hips, chest, 0.13);
    add(chest, j.head, 0.10);
    add(j.head, j.head.map(|h| h + c.head_up * c.head_top * 0.5), c.head_top * 0.5);
    for s in 0..2 {
        add(j.upper_leg[s], j.knee[s], 0.08);
        add(j.knee[s], j.foot[s], 0.055);
        add(j.upper_arm[s], j.elbow[s], 0.05);
        add(j.elbow[s], j.hand[s], 0.04);
    }
    out
}

/// The named points of a character: where it is looked at from the camera.
fn landmarks(c: &Character) -> Vec<(&'static str, Vec3)> {
    let j = &c.joints;
    let mut out = Vec::new();
    let mut add = |name: &'static str, p: Option<Vec3>| {
        if let Some(p) = p {
            out.push((name, p));
        }
    };
    add("head top", j.head.map(|h| h + c.head_up * c.head_top));
    add("head", j.head);
    add("chest", j.chest.or(j.neck));
    // Halfway between the hip joints and the chest: where a waist-up shot
    // is cut (the hip joints are below the waist).
    add("waist", j.chest.or(j.neck).zip(j.hips).map(|(c, h)| (c + h) * 0.5));
    add("hips", j.hips);
    for s in 0..2 {
        add("knees", j.knee[s]);
        add("feet", j.foot[s]);
        add("hands", j.hand[s]);
        add("elbows", j.elbow[s]);
    }
    if out.is_empty() {
        // No rig: its box from the feet to the top of the head.
        let feet = c.place.w_axis.truncate();
        out.push(("feet", feet));
        out.push(("hips", feet + Vec3::Y * c.height * 0.5));
        out.push(("head top", feet + Vec3::Y * c.height));
    }
    out
}

/// What the camera has of a character, by the parts in frame.
fn shot(parts: &[&str]) -> &'static str {
    let has = |p: &str| parts.contains(&p);
    if !has("head") {
        "head out of frame"
    } else if has("feet") {
        "full body"
    } else if has("knees") {
        "knees up"
    } else if has("hips") {
        // Cut at the thighs: the hip joints are still in the picture.
        "thighs up"
    } else if has("waist") {
        "waist up"
    } else if has("chest") {
        "chest up"
    } else {
        "close-up"
    }
}

/// A direction seen from a character, by its angle about the vertical
/// (degrees, 0 in front, + to its left).
fn side_word(yaw: f32) -> &'static str {
    let (a, left) = (yaw.abs(), yaw > 0.0);
    if a <= 22.5 {
        "front"
    } else if a <= 67.5 {
        if left { "front-left" } else { "front-right" }
    } else if a <= 112.5 {
        if left { "left" } else { "right" }
    } else if a <= 157.5 {
        if left { "back-left" } else { "back-right" }
    } else {
        "back"
    }
}

/// The angle about the vertical and above the horizon (degrees) of a
/// direction in a character's own frame.
fn yaw_pitch(local: Vec3) -> (f32, f32) {
    (local.x.atan2(local.z).to_degrees(), local.y.atan2(local.x.hypot(local.z)).to_degrees())
}

// -- The report ---------------------------------------------------------------

fn r2(x: f32) -> f64 {
    ((x as f64) * 100.0).round() / 100.0
}

fn r3(x: f32) -> f64 {
    ((x as f64) * 1000.0).round() / 1000.0
}

fn pct(x: f32) -> String {
    format!("{:.0}%", x * 100.0)
}

fn arr(v: Vec3) -> [f64; 3] {
    [r2(v.x), r2(v.y), r2(v.z)]
}

struct Solid {
    name: String,
    chunks: Vec<Chunk>,
    lo: Vec3,
    hi: Vec3,
}

/// The name the table uses for a thing: its prop id when no other feature
/// has one of the same name, else `feature/prop`.
fn thing_names(things: &[Thing]) -> Vec<String> {
    things
        .iter()
        .map(|t| {
            let shared = things.iter().filter(|o| o.prop == t.prop).count() > 1;
            if shared { format!("{}/{}", t.feature, t.prop) } else { t.prop.clone() }
        })
        .collect()
}

/// A thing's size in its own frame (width, height, depth).
fn own_size(thing: &Thing, solid: &Solid) -> Vec3 {
    let turn = thing.parts.first().map(|p| p.matrix.to_scale_rotation_translation().1).filter(|q| q.is_finite());
    let Some(back) = turn.map(|q| q.inverse()) else { return solid.hi - solid.lo };
    let (lo, hi) = bounds(solid.chunks.iter().flat_map(|c| c.tris.iter().flatten().map(|p| back * *p)));
    hi - lo
}

type Body = (usize, Vec<(Vec3, Vec3, f32)>);

/// What blocks the view from the eye to `p`: a thing `skip` does not leave
/// out, or a character other than `own_row`.
fn blocker(scene: &Scene, solids: &[Solid], bodies: &[Body], skip: &dyn Fn(usize) -> bool, own_row: Option<usize>, p: Vec3) -> Option<String> {
    // Stop just short of the point itself.
    let d = (p - scene.eye) * 0.995;
    for (i, s) in solids.iter().enumerate() {
        if skip(i) || !segment_box(scene.eye, d, s.lo, s.hi) {
            continue;
        }
        if first_hit(s.chunks.iter(), scene.eye, d, true).is_some() {
            return Some(s.name.clone());
        }
    }
    for (row, caps) in bodies {
        if Some(*row) == own_row {
            continue;
        }
        if caps.iter().any(|&(a, b, r)| segment_distance(scene.eye, scene.eye + d, a, b) < r) {
            return Some(format!("row {row}"));
        }
    }
    None
}

/// The names in the order they first appear, each once.
fn unique(names: impl Iterator<Item = String>) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    for n in names {
        if !out.contains(&n) {
            out.push(n);
        }
    }
    out
}

/// "a, b, c (+2 more)".
fn name_list(names: &[String]) -> String {
    let mut text = names.iter().take(NAMED).cloned().collect::<Vec<_>>().join(", ");
    if names.len() > NAMED {
        text.push_str(&format!(" (+{} more)", names.len() - NAMED));
    }
    text
}

/// The table and its numbers as JSON, and what to compare the asker's next
/// measurement with.
pub fn report(scene: &Scene, before: Option<&Baseline>, focus: Focus) -> (Value, Option<Baseline>) {
    let names = thing_names(&scene.things);
    let solids: Vec<Solid> = scene
        .things
        .iter()
        .zip(&names)
        .map(|(t, name)| {
            let chunks: Vec<Chunk> = if t.parked { Vec::new() } else { t.parts.iter().flat_map(chunks_of).collect() };
            let (lo, hi) = bounds(chunks.iter().flat_map(|c| [c.lo, c.hi]));
            Solid { name: name.clone(), chunks, lo, hi }
        })
        .collect();
    let bodies: Vec<Body> = scene.characters.iter().map(|c| (c.row, capsules(c))).collect();
    let floor = scene.characters.iter().map(|c| c.place.w_axis.y).fold(f32::INFINITY, f32::min);
    let floor = if floor.is_finite() { floor } else { 0.0 };
    // The nearest surface of a thing straight below a point, within `reach`:
    // which thing and how far down. Things in a hand are not stood on.
    let below = |from: Vec3, reach: f32, own: Option<usize>| -> Option<(usize, f32)> {
        let d = Vec3::NEG_Y * reach;
        solids
            .iter()
            .enumerate()
            .filter(|(i, s)| Some(*i) != own && !matches!(scene.things[*i].attach, Attach::Bone(..)) && segment_box(from, d, s.lo, s.hi))
            .filter_map(|(i, s)| first_hit(s.chunks.iter(), from, d, false).map(|t| (i, t * reach)))
            .min_by(|a, b| a.1.total_cmp(&b.1))
    };
    let mut table: Vec<String> = Vec::new();
    let mut flags: Vec<String> = Vec::new();

    // The picture.
    let thumb = scene.picture.as_ref().and_then(Thumb::of);
    let mut picture;
    // The picture as a whole did not change; whether nothing visible did
    // waits for the characters (one of them alone may have).
    let mut still = false;
    let picture_at = table.len();
    if let (Some(t), Some(p)) = (&thumb, &scene.picture) {
        let mut line = format!("picture: brightness {:.2}, warmth {:+.2}", t.brightness, t.warmth);
        let mut value = json!({ "width": p.width, "height": p.height, "brightness": r3(t.brightness), "warmth": r3(t.warmth), "saturation": r3(t.saturation), "contrast": r3(t.contrast) });
        if let Some(b) = before.map(|b| &b.thumb) {
            value["was"] = json!({ "brightness": r3(b.brightness), "warmth": r3(b.warmth), "saturation": r3(b.saturation), "contrast": r3(b.contrast) });
            let mut words: Vec<String> = Vec::new();
            let (db, dw) = (t.brightness - b.brightness, t.warmth - b.warmth);
            if db.abs() > BRIGHTNESS_STEP {
                words.push(if db > 0.0 { "brighter" } else { "darker" }.to_string());
            }
            if dw.abs() > WARMTH_STEP {
                words.push(if dw > 0.0 { "warmer" } else { "cooler" }.to_string());
            }
            // Colour and contrast are said only when they moved: a grade
            // changes them without moving any one cell far.
            words.extend(colour_words(t.saturation, b.saturation));
            let dc = t.contrast - b.contrast;
            if dc.abs() > CONTRAST_STEP {
                words.push(format!("{} (contrast {:.3}, was {:.3})", if dc > 0.0 { "more contrast" } else { "flatter" }, t.contrast, b.contrast));
            }
            line = format!("picture: brightness {:.2} (was {:.2}), warmth {:+.2} (was {:+.2})", t.brightness, b.brightness, t.warmth, b.warmth);
            match t.changed(b) {
                Some(changed) => {
                    value["changed"] = json!(r3(changed));
                    line.push_str(&format!("; {} of it changed since your last measurement", pct(changed)));
                    still = changed < STILL && words.is_empty();
                }
                None => line.push_str("; its size changed since your last measurement"),
            }
            if !words.is_empty() {
                line.push_str(&format!(": {}", words.join(", ")));
                value["says"] = json!(words.join(", "));
            }
        }
        table.push(line);
        picture = value;
    } else {
        let why = scene.picture_error.clone().unwrap_or_else(|| "no pixels".to_string());
        table.push(format!("picture: could not be read ({why})"));
        picture = json!({ "error": why });
    }
    if scene.stale {
        flags.push("the window has not drawn the last change yet: these numbers may be from before it".to_string());
    }

    // The light, as the first character and the camera have it.
    let mut light = json!(null);
    if let Some(towards) = scene.light.and_then(|l| l.try_normalize()) {
        light = json!({ "towards": arr(towards), "elevation_deg": r2(towards.y.clamp(-1.0, 1.0).asin().to_degrees()) });
        if let Some(c) = scene.characters.first() {
            let (yaw, pitch) = yaw_pitch(c.place.inverse().transform_vector3(towards));
            let aim = c.joints.chest.or(c.joints.hips).unwrap_or(c.place.w_axis.truncate() + Vec3::Y * c.height * 0.6);
            let flat = |v: Vec3| Vec3::new(v.x, 0.0, v.z);
            let between = angle_deg(flat(towards), flat(scene.eye - aim));
            let lit = if between <= 60.0 {
                "front-lit"
            } else if between <= 120.0 {
                "side-lit"
            } else {
                "back-lit"
            };
            light["from"] = json!(side_word(yaw));
            light["yaw_deg"] = json!(r2(yaw));
            light["camera"] = json!(lit);
            light["camera_angle_deg"] = json!(r2(between));
            let height = if pitch >= 0.0 { format!("{pitch:.0}° up") } else { format!("{:.0}° below", -pitch) };
            let mut line = format!("light: from row {}'s {}, {height} ({lit} from the camera)", c.row, side_word(yaw));
            // Its warmth and brightness, when they are not the plain ones.
            if let Some((warmth, manual, auto)) = scene.grade {
                light["warmth"] = json!(r2(warmth as f32));
                light["brightness_ev"] = json!(r2(manual as f32));
                if (manual - auto).abs() > 0.005 {
                    light["brightness_metered_ev"] = json!(r2(auto as f32));
                }
                if warmth.abs() > 0.005 {
                    line.push_str(&format!("; warmth {warmth:+.2}"));
                }
                if (manual - auto).abs() > 0.005 {
                    line.push_str(&format!("; brightness {manual:+.1} EV with a character alone, {auto:+.1} EV with a scene or furniture"));
                } else if manual.abs() > 0.005 {
                    line.push_str(&format!("; brightness {manual:+.1} EV"));
                }
            }
            table.push(line);
        }
    }

    // Characters.
    let mut characters = Vec::new();
    let mut tones: Vec<(usize, [f32; 3])> = Vec::new();
    let mut camera = json!({ "fov_deg": r2(scene.fov_y_deg), "eye": arr(scene.eye) });
    for c in &scene.characters {
        let j = &c.joints;
        let marks = landmarks(c);
        let screens: Vec<(&str, Vec3, Option<[f32; 2]>)> = marks.iter().map(|&(n, p)| (n, p, in_picture(scene.view_proj, p))).collect();
        let whole = |name: &str| {
            let mut of = screens.iter().filter(|s| s.0 == name).peekable();
            of.peek().is_some() && of.all(|s| framed(s.2))
        };
        let mut parts: Vec<&str> = Vec::new();
        if whole("head top") && (whole("head") || j.head.is_none()) {
            parts.push("head");
        }
        parts.extend(["chest", "waist", "hips", "knees", "feet"].into_iter().filter(|p| whole(p)));
        let seen: Vec<&(&str, Vec3, Option<[f32; 2]>)> = screens.iter().filter(|s| framed(s.2)).collect();
        let inside = seen.len() as f32 / screens.len().max(1) as f32;
        // What it holds does not hide the arm that holds it.
        let held = |i: usize| matches!(&scene.things[i].attach, Attach::Bone(row, _) if *row == c.row);
        let blocked: Vec<(&str, String)> = seen
            .iter()
            .filter_map(|s| {
                let arm = matches!(s.0, "hands" | "elbows");
                Some((s.0, blocker(scene, &solids, &bodies, &|i| arm && held(i), Some(c.row), s.1)?))
            })
            .collect();
        let hidden = if seen.is_empty() { 0.0 } else { blocked.len() as f32 / seen.len() as f32 };
        let extent = frame_box(scene.view_proj, marks.iter().map(|m| m.1));
        let tall = extent.map_or(0.0, |(lo, hi)| hi[1] - lo[1]);
        let head_at = j.head.and_then(|h| in_picture(scene.view_proj, h));
        // Where the camera is, seen from the character.
        let aim = j.chest.or(j.hips).unwrap_or(c.place.w_axis.truncate() + Vec3::Y * c.height * 0.6);
        let (yaw, pitch) = yaw_pitch(c.place.inverse().transform_vector3(scene.eye - aim));
        let view = shot(&parts);
        let face_off = j.head.map(|h| angle_deg(c.head_forward, scene.eye - h));
        if characters.is_empty() {
            camera["shot"] = json!(view);
            camera["from"] = json!(side_word(yaw));
            camera["yaw_deg"] = json!(r2(yaw));
            camera["pitch_deg"] = json!(r2(pitch));
            camera["distance"] = json!(r2((scene.eye - aim).length()));
        }
        // Its tone in the picture: over the head and the trunk.
        let trunk_box = frame_box(
            scene.view_proj,
            [j.head.map(|h| h + c.head_up * c.head_top), j.hips, j.upper_arm[0], j.upper_arm[1]].into_iter().flatten(),
        );
        let tone = match (&thumb, trunk_box) {
            (Some(t), Some((lo, hi))) if inside > 0.0 => t.tone(lo, hi),
            _ => None,
        };
        let tone_was = before.and_then(|b| b.tones.iter().find(|t| t.0 == c.row)).map(|t| t.1);
        if let Some(t) = tone {
            tones.push((c.row, t));
        }
        // What it rests on.
        let pose = posture(j);
        let hips_height = j.hips.map(|h| h.y - floor);
        let feet: Vec<Vec3> = j.foot.iter().flatten().copied().collect();
        let mut name = pose.map(|p| p.0);
        let mut on: Option<String> = None;
        let mut floats: Option<String> = None;
        if matches!(name, Some("sitting") | Some("lying")) {
            let no_seat = || hips_height.map(|h| format!("nothing is under its hips ({h:.2} m above the floor)"));
            if let Some((i, _)) = j.hips.and_then(|h| below(h, SEAT_REACH, None)) {
                on = Some(solids[i].name.clone());
            } else if hips_height.is_some_and(|h| h <= FLOOR_SEAT) {
                on = Some("the floor".to_string());
            } else if let (Some("sitting"), Some(hips), false) = (name, j.hips, feet.is_empty()) {
                // No seat: a squat keeps the hips over the feet.
                let mid = feet.iter().sum::<Vec3>() / feet.len() as f32;
                if Vec3::new(hips.x - mid.x, 0.0, hips.z - mid.z).length() <= FOOT_LENGTH * c.height {
                    name = Some("squatting");
                } else {
                    floats = no_seat();
                }
            } else {
                floats = no_seat();
            }
        }
        if matches!(name, Some("standing") | Some("standing bent over") | Some("kneeling") | Some("squatting")) {
            let rests: Vec<Vec3> = if name == Some("kneeling") { feet.iter().copied().chain(j.knee.iter().flatten().copied()).collect() } else { feet.clone() };
            let under = rests.iter().filter_map(|&p| below(p, FOOT_REACH, None)).min_by(|a, b| a.1.total_cmp(&b.1));
            let lowest = rests.iter().map(|p| p.y - floor).fold(f32::INFINITY, f32::min);
            if let Some((i, _)) = under {
                on = Some(solids[i].name.clone());
            } else if !lowest.is_finite() || lowest <= FOOT_REACH {
                on = Some("the floor".to_string());
            } else {
                floats = Some(format!("its feet are {lowest:.2} m above the floor with nothing under them"));
            }
        }
        // Hands: what is attached to them, and what they are at.
        let mut hands = json!({});
        let mut hand_words: Vec<String> = Vec::new();
        for (s, side) in ["left", "right"].into_iter().enumerate() {
            let in_hand = |t: &Thing| matches!(&t.attach, Attach::Bone(row, bone) if *row == c.row && bone.starts_with(side) && !["Leg", "Foot", "Toes", "Eye"].iter().any(|w| bone.contains(w)));
            let holds: Vec<String> = scene.things.iter().zip(&names).filter(|(t, _)| in_hand(t)).map(|(_, n)| n.clone()).collect();
            let touches: Vec<String> = match j.hand[s] {
                Some(h) => solids
                    .iter()
                    .zip(&scene.things)
                    .filter(|(sol, t)| !matches!(&t.attach, Attach::Bone(row, _) if *row == c.row) && surface_within(sol.chunks.iter(), h, HAND_REACH * c.height))
                    .map(|(sol, _)| sol.name.clone())
                    .collect(),
                None => Vec::new(),
            };
            if !holds.is_empty() {
                hand_words.push(format!("{side} hand holds {}", holds.join(" and ")));
            }
            if !touches.is_empty() {
                hand_words.push(format!("{side} hand at {}", touches.join(" and ")));
            }
            hands[side] = json!({ "at": j.hand[s].map(arr), "holds": holds, "touches": touches });
        }
        let hidden_parts = unique(blocked.iter().map(|b| b.0.to_string()));
        let hidden_by = unique(blocked.iter().map(|b| b.1.clone()));
        let mut entry = json!({
            "row": c.row, "name": c.title, "height": r2(c.height), "at": arr(c.place.w_axis.truncate()),
            "in_frame": parts, "inside": r2(inside), "tall": r3(tall), "shot": view,
            "hidden": r2(hidden), "hidden_parts": hidden_parts, "hidden_by": hidden_by,
            "camera_from": side_word(yaw), "camera_yaw_deg": r2(yaw), "camera_pitch_deg": r2(pitch),
            "hands": hands, "on": on,
        });
        if let Some(at) = head_at {
            entry["head_at"] = json!([r3(at[0]), r3(at[1])]);
        }
        if let Some(a) = face_off {
            entry["face_off_camera_deg"] = json!(r2(a));
        }
        let mut line = format!("row {} {} ({:.2} m)", c.row, c.title, c.height);
        match (name, pose) {
            (Some(name), Some((_, trunk, thigh))) => {
                entry["posture"] = json!(name);
                entry["trunk_deg"] = json!(r2(trunk));
                entry["thigh_deg"] = json!(r2(thigh));
                entry["hips_height"] = json!(hips_height.map(r2));
                line.push_str(&format!(": {name}"));
            }
            _ => line.push_str(": no skeleton"),
        }
        if let Some(on) = &on {
            line.push_str(&format!(" on {on}"));
        }
        for w in &hand_words {
            line.push_str(&format!("; {w}"));
        }
        table.push(line);
        // How the camera has it.
        let mut line = format!("row {} in the picture: ", c.row);
        if inside == 0.0 {
            line.push_str("not in it");
        } else {
            line.push_str(&format!("seen from the {}", side_word(yaw)));
            if pitch.abs() > 15.0 {
                line.push_str(if pitch > 0.0 { " and above" } else { " and below" });
            }
            line.push_str(&format!(", {view}"));
            if let Some(at) = head_at.filter(|at| framed(Some(*at))) {
                line.push_str(&format!(", head {} across / {} down", pct(at[0]), pct(at[1])));
            }
            line.push_str(&format!(", {} of the height", pct(tall)));
            if !hidden_parts.is_empty() {
                line.push_str(&format!(", {} behind {}", hidden_parts.join(" and "), hidden_by.join(" and ")));
            }
            if let Some(t) = tone {
                entry["brightness"] = json!(r3(t[0]));
                entry["warmth"] = json!(r3(t[1]));
                entry["saturation"] = json!(r3(t[2]));
                line.push_str(&format!("; brightness {:.2}, warmth {:+.2}", t[0], t[1]));
                if let Some(w) = tone_was {
                    entry["was"] = json!({ "brightness": r3(w[0]), "warmth": r3(w[1]), "saturation": r3(w[2]) });
                    line.push_str(&format!(" (was {:.2}, {:+.2}", w[0], w[1]));
                    let mut words: Vec<String> = Vec::new();
                    if (t[0] - w[0]).abs() > BRIGHTNESS_STEP {
                        words.push(if t[0] > w[0] { "brighter" } else { "darker" }.to_string());
                    }
                    if (t[1] - w[1]).abs() > WARMTH_STEP {
                        words.push(if t[1] > w[1] { "warmer" } else { "cooler" }.to_string());
                    }
                    words.extend(colour_words(t[2], w[2]));
                    if !words.is_empty() {
                        still = false;
                        entry["says"] = json!(words.join(", "));
                        line.push_str(&format!(": {}", words.join(", ")));
                    }
                    line.push(')');
                }
            }
        }
        table.push(line);
        if let Some(f) = floats {
            entry["floats"] = json!(f);
            flags.push(format!("row {}: {} but {f}", c.row, name.unwrap_or("posed")));
        }
        if hidden >= BODY_HIDDEN {
            flags.push(format!("row {}: {} of it is hidden behind {}", c.row, pct(hidden), hidden_by.join(" and ")));
        }
        if inside == 0.0 {
            flags.push(format!("row {}: outside the picture", c.row));
        } else if !parts.contains(&"head") {
            flags.push(format!("row {}: its head is cut off by the picture's edge", c.row));
        }
        characters.push(entry);
    }

    // Things.
    let first = scene.characters.first();
    let mut things = Vec::new();
    let mut lines: Vec<(bool, String, String)> = Vec::new();
    let (mut in_names, mut out_names): (Vec<String>, Vec<String>) = (Vec::new(), Vec::new());
    for (i, (t, s)) in scene.things.iter().zip(&solids).enumerate() {
        let listed = focus.on(t);
        if t.parked || s.chunks.is_empty() {
            things.push(json!({ "id": s.name, "feature": t.feature, "prop": t.prop, "shown": false }));
            if listed {
                lines.push((false, s.name.clone(), format!("{}: not shown", s.name)));
            }
            continue;
        }
        let size = own_size(t, s);
        let centre = (s.lo + s.hi) * 0.5;
        // Points on its own surface, spread through its triangles.
        let total: usize = s.chunks.iter().map(|c| c.tris.len()).sum();
        let step = (total / SAMPLES).max(1);
        let samples: Vec<Vec3> = s.chunks.iter().flat_map(|c| c.tris.iter()).step_by(step).take(SAMPLES).map(|t| (t[0] + t[1] + t[2]) / 3.0).collect();
        let seen: Vec<Vec3> = samples.iter().copied().filter(|&p| framed(in_picture(scene.view_proj, p))).collect();
        let inside = seen.len() as f32 / samples.len().max(1) as f32;
        let blockers: Vec<String> = seen.iter().filter_map(|&p| blocker(scene, &solids, &bodies, &|k| k == i, None, p)).collect();
        let hidden = if seen.is_empty() { 0.0 } else { blockers.len() as f32 / seen.len() as f32 };
        let hidden_by = unique(blockers.iter().cloned());
        let area = frame_box(scene.view_proj, corners(s.lo, s.hi).into_iter()).map_or(0.0, |(lo, hi)| (hi[0] - lo[0]) * (hi[1] - lo[1]));
        let mut entry = json!({
            "id": s.name, "feature": t.feature, "prop": t.prop, "shown": true,
            "size": arr(size), "at": [r2(centre.x), r2(s.lo.y), r2(centre.z)],
            "inside": r2(inside), "frame_area": r3(area), "hidden": r2(hidden), "hidden_by": hidden_by,
        });
        if !listed {
            if inside >= IN_FRAME { in_names.push(s.name.clone()) } else { out_names.push(s.name.clone()) }
        }
        let mut line = format!("{} {:.2}×{:.2}×{:.2} m", s.name, size.x, size.y, size.z);
        let mut flagged = false;
        match &t.attach {
            Attach::Bone(row, bone) => {
                entry["held_by"] = json!({ "row": row, "bone": bone });
                line.push_str(&format!(": on row {row}'s {bone}"));
                // Attached to a hand but out of its reach: it floats beside it.
                let holder = scene.characters.iter().find(|c| c.row == *row);
                let wrist = holder.and_then(|c| match bone.as_str() {
                    "leftHand" => c.joints.hand[0],
                    "rightHand" => c.joints.hand[1],
                    _ => None,
                });
                if let (Some(c), Some(wrist)) = (holder, wrist) {
                    let away = surface_distance(s.chunks.iter(), wrist);
                    entry["from_hand"] = json!(r2(away));
                    if away > HAND_LENGTH * c.height {
                        line.push_str(&format!(", {away:.2} m away from the hand"));
                        if listed {
                            flagged = true;
                            flags.push(format!("{}: attached to row {row}'s {bone} but {away:.2} m away from it (beyond the fingertips)", s.name));
                        }
                    }
                }
            }
            attach => {
                // What is under it: straight down from five points of its
                // underside, starting inside it to tell how far it is sunk.
                let span = s.hi - s.lo;
                let lift = (span.y * 0.5).min(0.25);
                let from = |fx: f32, fz: f32| Vec3::new(s.lo.x + span.x * fx, s.lo.y + lift, s.lo.z + span.z * fz);
                let reach = (s.lo.y - floor).max(0.0) + lift + 0.5;
                let under = [from(0.5, 0.5), from(0.25, 0.25), from(0.75, 0.25), from(0.25, 0.75), from(0.75, 0.75)]
                    .into_iter()
                    .filter_map(|p| below(p, reach, Some(i)))
                    .map(|(k, down)| (solids[k].name.clone(), down - lift))
                    .min_by(|a, b| a.1.total_cmp(&b.1));
                let above_floor = s.lo.y - floor;
                let (what, gap) = match under {
                    Some(u) if u.1 <= above_floor.max(0.0) => u,
                    _ => ("the floor".to_string(), above_floor),
                };
                if gap < -REST_GAP {
                    entry["on"] = json!(what);
                    entry["sunk"] = json!(r2(-gap));
                    line.push_str(&format!(": on {what}, sunk {:.2} m into it", -gap));
                } else if gap <= REST_GAP {
                    entry["on"] = json!(what);
                    line.push_str(&format!(": on {what}"));
                } else {
                    entry["above"] = json!({ "what": what, "gap": r2(gap) });
                    line.push_str(&format!(": rests on nothing, {gap:.2} m above {what}"));
                }
                if let Attach::Character(row) = attach {
                    entry["with_row"] = json!(row);
                }
                if let Some(c) = first {
                    let local = c.place.inverse().transform_point3(centre);
                    entry["from_row"] = json!({ "row": c.row, "left": r2(local.x), "front": r2(local.z) });
                    let mut place: Vec<String> = Vec::new();
                    if local.x.abs() >= 0.1 {
                        place.push(format!("{:.2} m to row {}'s {}", local.x.abs(), c.row, if local.x > 0.0 { "left" } else { "right" }));
                    }
                    if local.z.abs() >= 0.1 {
                        place.push(format!("{:.2} m {} it", local.z.abs(), if local.z > 0.0 { "in front of" } else { "behind" }));
                    }
                    if place.is_empty() {
                        place.push(format!("where row {} is", c.row));
                    }
                    line.push_str(&format!(", {}", place.join(", ")));
                }
            }
        }
        line.push_str(&format!("; {} in frame", pct(inside)));
        if hidden > 0.0 {
            line.push_str(&format!(", {} hidden behind {}", pct(hidden), hidden_by.join(" and ")));
        }
        if listed {
            if inside < IN_FRAME {
                flagged = true;
                flags.push(format!("{}: only {} of it is inside the picture", s.name, pct(inside)));
            } else if hidden >= THING_HIDDEN {
                flagged = true;
                flags.push(format!("{}: {} of it is hidden behind {}", s.name, pct(hidden), hidden_by.join(" and ")));
            }
            lines.push((flagged, s.name.clone(), line));
        }
        things.push(entry);
    }
    // Flagged things first; past LISTED the rest go by name.
    lines.sort_by_key(|l| !l.0);
    let rest: Vec<String> = lines.drain(LISTED.min(lines.len())..).map(|l| l.1).collect();
    table.extend(lines.into_iter().map(|l| l.2));
    if !rest.is_empty() {
        table.push(format!("more things (in `things`): {}", name_list(&rest)));
    }
    if !in_names.is_empty() || !out_names.is_empty() {
        let mut parts = Vec::new();
        if !in_names.is_empty() {
            parts.push(format!("in frame: {}", name_list(&in_names)));
        }
        if !out_names.is_empty() {
            parts.push(format!("not in frame: {}", name_list(&out_names)));
        }
        table.push(format!("other things {}", parts.join("; ")));
    }
    if scene.things.is_empty() {
        table.push("no feature props on the stage".to_string());
    }
    if let Some(name) = &scene.scenery {
        table.push(format!("scenery {name} is shown; it is not measured (it can still hide things)"));
    }
    // No cell of the picture moved and no character changed its tone.
    if still {
        if let Some(line) = table.get_mut(picture_at) {
            line.push_str(": nothing visible changed");
        }
        picture["says"] = json!("nothing visible changed");
    }
    table.extend(flags.iter().map(|f| format!("! {f}")));
    let value = json!({
        "ok": true,
        "stage": STAGE,
        "picture": picture, "light": light, "camera": camera, "characters": characters, "things": things,
        "scenery": scene.scenery, "stale": scene.stale, "flags": flags, "table": table,
    });
    (value, thumb.map(|thumb| Baseline { thumb, tones, problems: Vec::new() }))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn standing() -> Joints {
        let v = |x: f32, y: f32, z: f32| Some(Vec3::new(x, y, z));
        Joints {
            hips: v(0.0, 0.85, 0.0),
            chest: v(0.0, 1.15, 0.0),
            neck: v(0.0, 1.3, 0.0),
            head: v(0.0, 1.38, 0.0),
            upper_leg: [v(0.08, 0.82, 0.0), v(-0.08, 0.82, 0.0)],
            knee: [v(0.08, 0.45, 0.0), v(-0.08, 0.45, 0.0)],
            foot: [v(0.08, 0.08, 0.0), v(-0.08, 0.08, 0.0)],
            upper_arm: [v(0.15, 1.25, 0.0), v(-0.15, 1.25, 0.0)],
            elbow: [v(0.2, 1.0, 0.0), v(-0.2, 1.0, 0.0)],
            hand: [v(0.22, 0.78, 0.0), v(-0.22, 0.78, 0.0)],
        }
    }

    fn seated(j: &mut Joints, seat: f32) {
        let v = |x: f32, y: f32, z: f32| Some(Vec3::new(x, y, z));
        j.hips = v(0.0, seat + 0.1, 0.0);
        j.chest = v(0.0, seat + 0.4, 0.0);
        j.neck = v(0.0, seat + 0.55, 0.0);
        j.head = v(0.0, seat + 0.63, 0.0);
        j.upper_leg = [v(0.08, seat + 0.08, 0.0), v(-0.08, seat + 0.08, 0.0)];
        j.knee = [v(0.08, seat + 0.08, 0.4), v(-0.08, seat + 0.08, 0.4)];
        j.foot = [v(0.08, 0.08, 0.4), v(-0.08, 0.08, 0.4)];
        j.upper_arm = [v(0.15, seat + 0.5, 0.0), v(-0.15, seat + 0.5, 0.0)];
        j.elbow = [v(0.2, seat + 0.25, 0.05), v(-0.2, seat + 0.25, 0.05)];
        j.hand = [v(0.2, seat + 0.12, 0.25), v(-0.2, seat + 0.12, 0.25)];
    }

    #[test]
    fn posture_is_read_from_the_trunk_and_the_thighs() {
        let stand = standing();
        assert_eq!(posture(&stand).unwrap().0, "standing");
        // Thighs forward and level, trunk upright: sitting.
        let mut sit = stand;
        seated(&mut sit, 0.45);
        let (name, trunk, thigh) = posture(&sit).unwrap();
        assert_eq!(name, "sitting");
        assert!(trunk < 5.0 && (thigh - 90.0).abs() < 1.0, "{trunk} {thigh}");
        // Reclined 30° from upright with level thighs is still sitting.
        let mut recline = sit;
        recline.neck = Some(Vec3::new(0.0, 0.55 + 0.45 * 30f32.to_radians().cos(), -0.45 * 30f32.to_radians().sin()));
        assert_eq!(posture(&recline).unwrap().0, "sitting");
        // The trunk and the thighs along the floor: lying.
        let mut lie = stand;
        lie.hips = Some(Vec3::new(0.0, 0.5, 0.0));
        lie.neck = Some(Vec3::new(0.45, 0.52, 0.0));
        lie.upper_leg = [Some(Vec3::new(-0.02, 0.5, 0.08)), Some(Vec3::new(-0.02, 0.5, -0.08))];
        lie.knee = [Some(Vec3::new(-0.42, 0.5, 0.08)), Some(Vec3::new(-0.42, 0.5, -0.08))];
        lie.foot = [Some(Vec3::new(-0.82, 0.5, 0.08)), Some(Vec3::new(-0.82, 0.5, -0.08))];
        assert_eq!(posture(&lie).unwrap().0, "lying");
        // The trunk level over legs that still stand: a deep bow, not lying.
        let mut bow = stand;
        let hips = bow.hips.unwrap();
        bow.neck = Some(hips + Vec3::new(0.0, 0.05, 0.5));
        assert_eq!(posture(&bow).unwrap().0, "standing bent over");
        // Upright on the shins.
        let mut kneel = stand;
        kneel.hips = Some(Vec3::new(0.0, 0.45, 0.0));
        kneel.neck = Some(Vec3::new(0.0, 0.9, 0.0));
        kneel.upper_leg = [Some(Vec3::new(0.08, 0.42, 0.0)), Some(Vec3::new(-0.08, 0.42, 0.0))];
        kneel.knee = [Some(Vec3::new(0.08, 0.06, 0.1)), Some(Vec3::new(-0.08, 0.06, 0.1))];
        kneel.foot = [Some(Vec3::new(0.08, 0.05, -0.3)), Some(Vec3::new(-0.08, 0.05, -0.3))];
        assert_eq!(posture(&kneel).unwrap().0, "kneeling");
    }

    #[test]
    fn a_segment_crosses_a_triangle_only_between_its_ends() {
        let tri = [Vec3::new(-1.0, 0.0, -1.0), Vec3::new(1.0, 0.0, -1.0), Vec3::new(0.0, 0.0, 1.0)];
        let hit = segment_tri(Vec3::new(0.0, 1.0, 0.0), Vec3::new(0.0, -2.0, 0.0), &tri).unwrap();
        assert!((hit - 0.5).abs() < 1e-5);
        assert!(segment_tri(Vec3::new(0.0, 1.0, 0.0), Vec3::new(0.0, -0.5, 0.0), &tri).is_none());
        assert!(segment_tri(Vec3::new(5.0, 1.0, 0.0), Vec3::new(0.0, -2.0, 0.0), &tri).is_none());
        assert!(segment_box(Vec3::new(0.0, 1.0, 0.0), Vec3::new(0.0, -2.0, 0.0), Vec3::splat(-0.5), Vec3::splat(0.5)));
        assert!(!segment_box(Vec3::new(2.0, 1.0, 0.0), Vec3::new(0.0, -2.0, 0.0), Vec3::splat(-0.5), Vec3::splat(0.5)));
        assert!((segment_distance(Vec3::ZERO, Vec3::X, Vec3::new(0.5, 1.0, -1.0), Vec3::new(0.5, 1.0, 1.0)) - 1.0).abs() < 1e-5);
        // The nearest point of a triangle: inside it, on an edge, at a corner.
        assert!((nearest_on_tri(Vec3::new(0.0, 0.3, -0.5), &tri) - Vec3::new(0.0, 0.0, -0.5)).length() < 1e-5);
        assert!((nearest_on_tri(Vec3::new(0.0, 0.0, -2.0), &tri) - Vec3::new(0.0, 0.0, -1.0)).length() < 1e-5);
        assert!((nearest_on_tri(Vec3::new(0.0, 0.0, 3.0), &tri) - Vec3::new(0.0, 0.0, 1.0)).length() < 1e-5);
        // A one-sided face hides only from its front: this winding's front
        // is its underside.
        let chunk = Chunk { lo: Vec3::new(-1.0, 0.0, -1.0), hi: Vec3::new(1.0, 0.0, 1.0), tris: vec![tri], opaque: true, two_sided: false };
        let (down, up) = (Vec3::new(0.0, -2.0, 0.0), Vec3::new(0.0, 2.0, 0.0));
        let front_is_below = (tri[1] - tri[0]).cross(tri[2] - tri[0]).y < 0.0;
        assert_eq!(first_hit([&chunk].into_iter(), Vec3::new(0.0, 1.0, 0.0), down, true).is_some(), !front_is_below);
        assert_eq!(first_hit([&chunk].into_iter(), Vec3::new(0.0, -1.0, 0.0), up, true).is_some(), front_is_below);
        assert!(first_hit([&chunk].into_iter(), Vec3::new(0.0, 1.0, 0.0), down, false).is_some());
        assert!(first_hit([&chunk].into_iter(), Vec3::new(0.0, -1.0, 0.0), up, false).is_some());
    }

    fn flat(w: u32, h: u32, rgb: [u8; 3]) -> Picture {
        Picture { width: w, height: h, rgb: (0..w * h).flat_map(|_| rgb).collect() }
    }

    #[test]
    fn colours_are_judged_by_how_many_times_more_saturated() {
        // The same grade on a colourful picture and on one that is mostly
        // a grey wall: the mean moves by 0.019 and by 0.0012, both by 1.2.
        assert_eq!(colour_words(0.118, 0.099).as_deref(), Some("more colourful (colours ×1.19)"));
        assert_eq!(colour_words(0.0072, 0.0060).as_deref(), Some("more colourful (colours ×1.20)"));
        assert_eq!(colour_words(0.027, 0.052).as_deref(), Some("less colourful (colours ×0.52)"));
        assert_eq!(colour_words(0.0, 0.099).as_deref(), Some("less colourful (colours ×0.00)"));
        assert_eq!(colour_words(0.099, 0.0).as_deref(), Some("more colourful (it was black and white)"));
        // Within a step, and where there is no colour to speak of.
        assert_eq!(colour_words(0.108, 0.099), None);
        assert_eq!(colour_words(0.092, 0.099), None);
        assert_eq!(colour_words(0.0030, 0.0010), None);
    }

    #[test]
    fn the_picture_numbers_say_brighter_and_warmer() {
        let grey = Thumb::of(&flat(200, 100, [128, 128, 128])).unwrap();
        assert!((grey.brightness - 128.0 / 255.0).abs() < 1e-3 && grey.warmth.abs() < 1e-4);
        assert_eq!((grey.w, grey.h), (48, 24));
        let warm = Thumb::of(&flat(200, 100, [150, 128, 100])).unwrap();
        assert!(warm.warmth > 0.15 && warm.changed(&grey) == Some(1.0));
        assert_eq!(grey.changed(&grey), Some(0.0));
        // One corner changed: only its cells count, and only a box over
        // that corner has its tone.
        let mut p = flat(200, 100, [128, 128, 128]);
        for y in 0..25 {
            for x in 0..50 {
                p.rgb[(y * 200 + x) * 3] = 255;
            }
        }
        let corner = Thumb::of(&p).unwrap();
        assert!((corner.changed(&grey).unwrap() - 0.0625).abs() < 0.01);
        assert!(corner.tone([0.02, 0.02], [0.2, 0.2]).unwrap()[1] > 0.4);
        assert!(corner.tone([0.5, 0.5], [0.9, 0.9]).unwrap()[1].abs() < 1e-4);
        // And its saturation: red 255 over green and blue 128.
        assert!((corner.tone([0.02, 0.02], [0.2, 0.2]).unwrap()[2] - 127.0 / 255.0).abs() < 0.02);
        assert!(corner.tone([0.5, 0.5], [0.9, 0.9]).unwrap()[2].abs() < 1e-4);
        assert!(corner.tone([1.2, 0.0], [1.5, 0.5]).is_none());
        assert_eq!(Thumb::of(&flat(100, 100, [0, 0, 0])).unwrap().changed(&grey), None);
        // An edge that moves by a pixel or two (idle sway) changes nothing;
        // the same edge moved by half a cell does.
        let edge = |at: u32| {
            let mut p = flat(192, 108, [230, 230, 230]);
            for y in 0..108 {
                for x in 0..at {
                    p.rgb[((y * 192 + x) * 3) as usize..][..3].copy_from_slice(&[20, 20, 20]);
                }
            }
            Thumb::of(&p).unwrap()
        };
        assert_eq!(edge(98).changed(&edge(97)), Some(0.0));
        assert!(edge(99).changed(&edge(97)).unwrap() > 0.0);
    }

    #[test]
    fn a_box_counts_each_cell_by_the_share_of_it_inside() {
        // One pixel per cell: the left half red, the right half grey.
        let mut p = flat(48, 30, [128, 128, 128]);
        for y in 0..30 {
            for x in 0..24 {
                p.rgb[(y * 48 + x) * 3..][..3].copy_from_slice(&[255, 0, 0]);
            }
        }
        let t = Thumb::of(&p).unwrap();
        let saturation = |from: f32| t.tone([from / 48.0, 0.2], [(from + 4.0) / 48.0, 0.8]).unwrap()[2];
        // Four cells wide, two of them red; a quarter of a cell to the
        // right, a quarter of a red cell less (not a whole column at once).
        assert!((saturation(22.0) - 0.5).abs() < 1e-3);
        assert!((saturation(22.25) - 0.4375).abs() < 1e-3);
        assert!((saturation(22.5) - 0.375).abs() < 1e-3);
        // A box thinner than a cell reads the cell it is in.
        assert!((t.tone([0.1, 0.5], [0.1, 0.5]).unwrap()[2] - 1.0).abs() < 1e-3);
    }

    fn camera() -> (Vec3, Mat4) {
        let eye = Vec3::new(0.0, 1.0, 4.0);
        // As the window's camera builds them (src/camera.rs).
        let view = glam::camera::rh::view::look_at_mat4(eye, Vec3::new(0.0, 1.0, 0.0), Vec3::Y);
        (eye, glam::camera::rh::proj::directx::perspective_infinite_reverse(40f32.to_radians(), 16.0 / 9.0, 0.1) * view)
    }

    fn person() -> Character {
        Character { row: 0, title: "Test".into(), place: Mat4::IDENTITY, height: 1.5, head_top: 0.12, head_up: Vec3::Y, head_forward: Vec3::Z, joints: standing() }
    }

    fn block(feature: &str, prop: &str, lo: Vec3, hi: Vec3, attach: Attach) -> Thing {
        Thing { feature: feature.into(), prop: prop.into(), attach, parts: vec![Part { model: None, matrix: Mat4::IDENTITY, lo, hi }], parked: false }
    }

    fn stage(characters: Vec<Character>, things: Vec<Thing>) -> Scene {
        let (eye, view_proj) = camera();
        Scene {
            eye,
            view_proj,
            fov_y_deg: 40.0,
            light: Some(Vec3::new(0.3, 0.5, 1.0)),
            grade: None,
            scenery: None,
            characters,
            things,
            picture: Some(flat(160, 90, [128, 128, 128])),
            picture_error: None,
            stale: false,
        }
    }

    fn lines(v: &Value) -> Vec<String> {
        v["table"].as_array().unwrap().iter().filter_map(|l| l.as_str().map(str::to_string)).collect()
    }

    #[test]
    fn the_report_tells_what_is_in_frame_hidden_resting_and_held() {
        let scene = stage(
            vec![person()],
            vec![
                // A table to its left with a cup on it; a crate behind its
                // legs; a shelf in the air; a phone in the right hand; a
                // lamp far out of the picture; a book sunk into the table
                // (told as far as half its height).
                block("room", "table", Vec3::new(0.5, 0.0, -0.3), Vec3::new(1.1, 0.5, 0.3), Attach::World),
                block("room", "cup", Vec3::new(0.75, 0.5, -0.05), Vec3::new(0.85, 0.62, 0.05), Attach::World),
                block("room", "crate", Vec3::new(-0.1, 0.0, -0.9), Vec3::new(0.1, 0.4, -0.7), Attach::World),
                block("room", "shelf", Vec3::new(-1.4, 1.2, -0.2), Vec3::new(-0.9, 1.25, 0.2), Attach::World),
                block("phone", "phone", Vec3::new(-0.25, 0.7, 0.0), Vec3::new(-0.19, 0.84, 0.01), Attach::Bone(0, "rightHand".into())),
                block("far", "lamp", Vec3::new(8.0, 0.0, 0.0), Vec3::new(8.2, 1.5, 0.2), Attach::World),
                block("room", "book", Vec3::new(0.55, 0.46, 0.1), Vec3::new(0.7, 0.56, 0.25), Attach::World),
            ],
        );
        let (v, base) = report(&scene, None, Focus::All);
        let c = &v["characters"][0];
        assert_eq!(c["posture"], "standing");
        assert_eq!(c["on"], "the floor");
        assert_eq!(c["shot"], "full body");
        assert_eq!(c["camera_from"], "front");
        assert_eq!(c["hands"]["right"]["holds"][0], "phone");
        // The phone in the right hand hides neither that hand nor that
        // elbow; no hand is at the table 0.3 m away.
        assert_eq!(c["hidden_parts"], json!([]));
        assert_eq!(c["hands"]["left"]["touches"], json!([]));
        assert!(c["face_off_camera_deg"].as_f64().unwrap() < 10.0);
        // The head is in the middle across and in the upper part.
        assert!((c["head_at"][0].as_f64().unwrap() - 0.5).abs() < 0.01 && c["head_at"][1].as_f64().unwrap() < 0.5);
        let thing = |id: &str| v["things"].as_array().unwrap().iter().find(|t| t["id"] == id).unwrap().clone();
        assert_eq!(thing("table")["on"], "the floor");
        assert_eq!(thing("cup")["on"], "table");
        assert_eq!(thing("phone")["held_by"]["bone"], "rightHand");
        assert!((thing("shelf")["above"]["gap"].as_f64().unwrap() - 1.2).abs() < 0.01);
        assert_eq!(thing("book")["on"], "table");
        assert!((thing("book")["sunk"].as_f64().unwrap() - 0.04).abs() < 0.011, "{}", thing("book"));
        // The table is to its left (+X).
        assert!((thing("table")["from_row"]["left"].as_f64().unwrap() - 0.8).abs() < 0.01);
        assert_eq!(thing("table")["size"], json!([0.6, 0.5, 0.6]));
        // The crate stands behind the legs: partly hidden by the body.
        assert!(thing("crate")["hidden"].as_f64().unwrap() > 0.0);
        assert_eq!(thing("crate")["hidden_by"][0], "row 0");
        // The lamp is far out of frame: flagged.
        assert!(thing("lamp")["inside"].as_f64().unwrap() < 0.5);
        let table = lines(&v);
        assert!(table.iter().any(|l| l.starts_with("! lamp")), "{table:#?}");
        assert!(table[0].starts_with("picture: brightness 0.50"), "{}", table[0]);
        assert!(table[1].starts_with("light: from row 0's front, 2"), "{}", table[1]);
        // The same picture again: nothing changed.
        let (again, _) = report(&scene, base.as_ref(), Focus::All);
        assert_eq!(again["picture"]["says"], "nothing visible changed");
        // The phone is in the hand; a wand attached to the same hand half a
        // metre away is not.
        assert!(thing("phone")["from_hand"].as_f64().unwrap() < 0.1);
        let mut apart = stage(vec![person()], vec![block("wand", "wand", Vec3::new(-0.8, 0.7, 0.0), Vec3::new(-0.75, 0.9, 0.02), Attach::Bone(0, "rightHand".into()))]);
        apart.picture = None;
        let (far, _) = report(&apart, None, Focus::All);
        assert!(lines(&far).iter().any(|l| l.starts_with("! wand: attached to row 0's rightHand but 0.5")), "{:#?}", lines(&far));
        // By name only: one line for all the things and no flags of theirs.
        let (brief, _) = report(&scene, None, Focus::Names);
        let table = lines(&brief);
        assert!(table.iter().any(|l| l.starts_with("other things in frame: table, cup") && l.contains("not in frame: lamp")), "{table:#?}");
        assert!(!table.iter().any(|l| l.starts_with('!')), "{table:#?}");
        // One feature's things in full, the others by name.
        let (one, _) = report(&scene, None, Focus::Feature("phone"));
        let table = lines(&one);
        assert!(table.iter().any(|l| l.starts_with("phone 0.06×0.14×0.01 m: on row 0's rightHand")), "{table:#?}");
        assert!(table.iter().any(|l| l.starts_with("other things in frame: table")), "{table:#?}");
    }

    #[test]
    fn a_seated_character_names_its_seat_and_a_floating_one_is_flagged() {
        let mut sitter = person();
        seated(&mut sitter.joints, 0.45);
        let seat = block("chair", "chair", Vec3::new(-0.25, 0.0, -0.25), Vec3::new(0.25, 0.45, 0.25), Attach::Character(0));
        let mut scene = stage(vec![sitter], vec![seat]);
        let (v, _) = report(&scene, None, Focus::All);
        assert_eq!(v["characters"][0]["posture"], "sitting");
        assert_eq!(v["characters"][0]["on"], "chair");
        assert!(v["flags"].as_array().unwrap().is_empty(), "{}", v["flags"]);
        assert_eq!(v["table"][2], "row 0 Test (1.50 m): sitting on chair");
        scene.things.clear();
        let (v, _) = report(&scene, None, Focus::All);
        assert!(v["flags"][0].as_str().unwrap().contains("nothing is under its hips"), "{}", v["flags"]);
        // The same legs folded with the feet under the hips: a squat, not
        // a missing seat.
        let j = &mut scene.characters[0].joints;
        j.hips = Some(Vec3::new(0.0, 0.42, 0.0));
        j.neck = Some(Vec3::new(0.0, 0.85, 0.15));
        j.upper_leg = [Some(Vec3::new(0.08, 0.42, 0.0)), Some(Vec3::new(-0.08, 0.42, 0.0))];
        j.knee = [Some(Vec3::new(0.08, 0.5, 0.36)), Some(Vec3::new(-0.08, 0.5, 0.36))];
        j.foot = [Some(Vec3::new(0.08, 0.08, 0.1)), Some(Vec3::new(-0.08, 0.08, 0.1))];
        let (v, _) = report(&scene, None, Focus::All);
        assert_eq!(v["characters"][0]["posture"], "squatting");
        assert_eq!(v["characters"][0]["on"], "the floor");
        assert!(v["flags"].as_array().unwrap().is_empty(), "{}", v["flags"]);
    }

    #[test]
    fn a_tone_is_read_where_the_character_is_and_compared_with_before() {
        let mut scene = stage(vec![person()], Vec::new());
        let (_, base) = report(&scene, None, Focus::Names);
        // The picture turns warm, as bright as before, where the character
        // stands (the middle).
        let p = scene.picture.as_mut().unwrap();
        for y in 0..90 {
            for x in 70..90 {
                p.rgb[(y * 160 + x) * 3] = 150;
                p.rgb[(y * 160 + x) * 3 + 1] = 126;
                p.rgb[(y * 160 + x) * 3 + 2] = 100;
            }
        }
        let (v, _) = report(&scene, base.as_ref(), Focus::Names);
        // (The picture of the test stage is grey to begin with.)
        assert_eq!(v["characters"][0]["says"], "warmer, more colourful (it was black and white)");
        let line = v["table"][3].as_str().unwrap();
        assert!(
            line.starts_with("row 0 in the picture: seen from the front, full body, head 50% across") && line.ends_with(": warmer, more colourful (it was black and white))"),
            "{line}"
        );
    }

    #[test]
    fn a_change_of_the_character_alone_is_not_nothing() {
        let mut scene = stage(vec![person()], Vec::new());
        // A picture with some colour everywhere.
        for px in scene.picture.as_mut().unwrap().rgb.chunks_mut(3) {
            px.copy_from_slice(&[140, 128, 116]);
        }
        let (_, base) = report(&scene, None, Focus::Names);
        let (v, _) = report(&scene, base.as_ref(), Focus::Names);
        assert_eq!(v["picture"]["says"], "nothing visible changed");
        assert!(v["table"][0].as_str().unwrap().ends_with(": nothing visible changed"), "{}", v["table"][0]);
        // Where the character stands the colours grow by a third, each
        // channel by less than a cell's step: no cell of the picture counts
        // as changed and its means hardly move, but the character did change.
        let p = scene.picture.as_mut().unwrap();
        for y in 0..90 {
            for x in 70..90 {
                p.rgb[(y * 160 + x) * 3] = 144;
                p.rgb[(y * 160 + x) * 3 + 2] = 112;
            }
        }
        let (v, _) = report(&scene, base.as_ref(), Focus::Names);
        assert_eq!(v["characters"][0]["says"], "warmer, more colourful (colours ×1.33)");
        assert!(v["picture"]["says"].is_null(), "{}", v["picture"]);
        assert!(v["table"][0].as_str().unwrap().ends_with("0% of it changed since your last measurement"), "{}", v["table"][0]);
    }
}
