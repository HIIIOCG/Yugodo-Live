//! A pet cat for the room: a grey-brown mackerel tabby built in code.
//!
//! * The model is ONE continuous skin: an implicit surface (rounded cones
//!   and ellipsoids along the skeleton, joined with a smooth union so the
//!   haunch runs into the rump and flank, the shoulder into the chest, the
//!   neck into the head) turned into a mesh with surface nets, its normals
//!   taken from the field. Every vertex is skinned by the shapes that made
//!   it (each shape carries weights along its bones), so the thigh and
//!   rump move as one mass. Only the eyeballs and the whiskers are
//!   separate pieces.
//! * The rig: pelvis, spine 4, chest, neck 2, head, jaw, ears, eyelids,
//!   whisker pads, tail 8, front legs of five joints (shoulder blade,
//!   shoulder, elbow, wrist, toes), hind legs of four (hip, stifle, hock,
//!   toes) — the hind leg is the real zig-zag: stifle forward, hock back,
//!   a long metatarsus, standing on its toes.
//! * The coat is a generated texture: every quad of the skin has its own
//!   little block of texels painted from the rest-pose point it covers
//!   (mackerel stripes round the body, rings on legs and tail, the
//!   forehead "M", cheek lines, light belly, chin and paws, pink ears and
//!   nose, amber-green eyes).
//! * Written as a minimal skinned VRM 1.0 GLB so [`crate::model::load_bytes`]
//!   takes it like any character.
//! * Units are metres, +Y up, the cat faces +Z, its paws stand on y = 0;
//!   left is +X (like the characters). About 25 cm at the shoulder, 46 cm
//!   from chest to rump, a 30 cm tail.

use glam::{Mat4, Quat, Vec2, Vec3};
use serde_json::json;
use std::collections::HashMap;
use std::sync::OnceLock;

// ---------------------------------------------------------------------------
// The rig.

pub const ROOT: usize = 0;
pub const PELVIS: usize = 1;
pub const SPINE1: usize = 2;
pub const SPINE2: usize = 3;
pub const SPINE3: usize = 4;
pub const SPINE4: usize = 5;
pub const CHEST: usize = 6;
pub const NECK1: usize = 7;
pub const NECK2: usize = 8;
pub const HEAD: usize = 9;
pub const JAW: usize = 10;
pub const EAR_L: usize = 11;
pub const EAR_R: usize = 12;
/// The upper eyelids (they turn about the eyeball's centre to close).
pub const EYE_L: usize = 13;
pub const EYE_R: usize = 14;
pub const WHISK_L: usize = 15;
pub const WHISK_R: usize = 16;
/// The eyeballs (they sink behind the lids when the eyes shut).
pub const EYEBALL_L: usize = 17;
pub const EYEBALL_R: usize = 18;
pub const TAIL0: usize = 19;
pub const TAIL_SEGMENTS: usize = 8;
/// First leg joint. Leg 0 front left, 1 front right, 2 hind left, 3 hind
/// right. A front leg has five joints (shoulder blade, shoulder, elbow,
/// wrist, toes), a hind leg four (hip, stifle, hock, toes).
pub const LEG0: usize = TAIL0 + TAIL_SEGMENTS;
pub const JOINT_COUNT: usize = LEG0 + 18;
/// Length of one tail segment.
pub const TAIL_STEP: f32 = 0.0375;

/// Side of a leg: +1 left, -1 right.
pub fn leg_side(leg: usize) -> f32 {
    if leg % 2 == 0 { 1.0 } else { -1.0 }
}

pub fn is_front(leg: usize) -> bool {
    leg < 2
}

/// How many joints leg `leg` has.
pub fn leg_len(leg: usize) -> usize {
    if is_front(leg) { 5 } else { 4 }
}

/// Joint `k` of leg `leg` (see [`LEG0`]).
pub fn leg_joint(leg: usize, k: usize) -> usize {
    LEG0 + [0, 5, 10, 14][leg] + k
}

const FRONT: [Vec3; 5] = [
    Vec3::new(0.030, 0.236, 0.046),
    Vec3::new(0.040, 0.180, 0.106),
    Vec3::new(0.044, 0.120, 0.040),
    Vec3::new(0.035, 0.034, 0.058),
    Vec3::new(0.034, 0.013, 0.070),
];
const HIND: [Vec3; 4] = [
    Vec3::new(0.040, 0.200, -0.170),
    Vec3::new(0.050, 0.128, -0.100),
    Vec3::new(0.041, 0.070, -0.198),
    Vec3::new(0.037, 0.015, -0.178),
];
/// The head is modelled round `HEAD_OLD` and then scaled by `HS` about it
/// and moved to `HEAD_C` (a cat's head is big and sits close to the
/// shoulders); [`head_pt`] takes a modelled point to where it really is.
const HEAD_OLD: Vec3 = Vec3::new(0.0, 0.277, 0.224);
const HEAD_C: Vec3 = Vec3::new(0.0, 0.263, 0.199);
const HS: f32 = 1.15;
const EYE: Vec3 = Vec3::new(0.0205, 0.2835, 0.2535);
const EYE_R_BALL: f32 = 0.0108;
const EAR_BASE: Vec3 = Vec3::new(0.0275, 0.300, 0.213);
const EAR_TIP: Vec3 = Vec3::new(0.0415, 0.343, 0.206);

fn head_pt(p: Vec3) -> Vec3 {
    HEAD_C + (p - HEAD_OLD) * HS
}

/// From a real point of the head back to where it was modelled.
fn head_old(p: Vec3) -> Vec3 {
    HEAD_OLD + (p - HEAD_C) / HS
}

fn eye(s: f32) -> Vec3 {
    head_pt(mirror(EYE, s))
}

fn ear_base(s: f32) -> Vec3 {
    head_pt(mirror(EAR_BASE, s))
}

fn ear_tip(s: f32) -> Vec3 {
    head_pt(mirror(EAR_TIP, s))
}

fn mirror(p: Vec3, s: f32) -> Vec3 {
    Vec3::new(p.x * s, p.y, p.z)
}

/// How much shorter the back is than the shapes below were first laid
/// out for (a house cat is cobby): everything behind the chest is drawn
/// forward, the rump and tail by all of it.
const BACK: f32 = 0.03;

fn bk(p: Vec3) -> Vec3 {
    Vec3::new(p.x, p.y, p.z + BACK * ((0.09 - p.z) / 0.255).clamp(0.0, 1.0))
}

/// Rest position of a joint (cat space).
pub fn rest(joint: usize) -> Vec3 {
    bk(rest_laid(joint))
}

fn rest_laid(joint: usize) -> Vec3 {
    match joint {
        ROOT => Vec3::ZERO,
        PELVIS => Vec3::new(0.0, 0.218, -0.165),
        SPINE1 => Vec3::new(0.0, 0.220, -0.110),
        SPINE2 => Vec3::new(0.0, 0.218, -0.058),
        SPINE3 => Vec3::new(0.0, 0.215, -0.008),
        SPINE4 => Vec3::new(0.0, 0.214, 0.042),
        CHEST => Vec3::new(0.0, 0.214, 0.090),
        NECK1 => Vec3::new(0.0, 0.225, 0.117),
        NECK2 => Vec3::new(0.0, 0.238, 0.143),
        HEAD => Vec3::new(0.0, 0.250, 0.168),
        JAW => head_pt(Vec3::new(0.0, 0.256, 0.215)),
        EAR_L => ear_base(1.0),
        EAR_R => ear_base(-1.0),
        EYE_L | EYEBALL_L => eye(1.0),
        EYE_R | EYEBALL_R => eye(-1.0),
        WHISK_L => head_pt(Vec3::new(0.012, 0.257, 0.266)),
        WHISK_R => head_pt(Vec3::new(-0.012, 0.257, 0.266)),
        j if (TAIL0..LEG0).contains(&j) => Vec3::new(0.0, 0.228, -0.225 - TAIL_STEP * (j - TAIL0) as f32),
        j if (LEG0..JOINT_COUNT).contains(&j) => {
            let o = j - LEG0;
            let (leg, k) = if o < 5 {
                (0, o)
            } else if o < 10 {
                (1, o - 5)
            } else if o < 14 {
                (2, o - 10)
            } else {
                (3, o - 14)
            };
            mirror(if is_front(leg) { FRONT[k] } else { HIND[k] }, leg_side(leg))
        }
        _ => Vec3::ZERO,
    }
}

/// Where a paw touches the floor at rest (cat space): under the ball of the paw.
pub fn rest_contact(leg: usize) -> Vec3 {
    let s = leg_side(leg);
    bk(if is_front(leg) { Vec3::new(0.034 * s, 0.0, 0.079) } else { Vec3::new(0.037 * s, 0.0, -0.167) })
}

fn joint_name(j: usize) -> String {
    match j {
        ROOT => "Root".into(),
        PELVIS => "Pelvis".into(),
        SPINE1 | SPINE2 | SPINE3 | SPINE4 => format!("Spine{}", j - SPINE1 + 1),
        CHEST => "Chest".into(),
        NECK1 => "Neck1".into(),
        NECK2 => "Neck2".into(),
        HEAD => "Head".into(),
        JAW => "Jaw".into(),
        EAR_L => "Ear_L".into(),
        EAR_R => "Ear_R".into(),
        EYE_L => "Lid_L".into(),
        EYE_R => "Lid_R".into(),
        WHISK_L => "Whiskers_L".into(),
        WHISK_R => "Whiskers_R".into(),
        EYEBALL_L => "Eye_L".into(),
        EYEBALL_R => "Eye_R".into(),
        j if (TAIL0..LEG0).contains(&j) => format!("Tail{}", j - TAIL0),
        j => {
            for leg in 0..4 {
                for k in 0..leg_len(leg) {
                    if leg_joint(leg, k) == j {
                        let names: &[&str] =
                            if is_front(leg) { &["Scapula", "Shoulder", "Elbow", "Wrist", "Toes"] } else { &["Hip", "Stifle", "Hock", "Toes"] };
                        return format!("{}_{}", names[k], ["FL", "FR", "HL", "HR"][leg]);
                    }
                }
            }
            format!("Joint{j}")
        }
    }
}

// ---------------------------------------------------------------------------
// Skin weights.

/// Skin weights from the rest position: (joint, weight).
type Weights = Box<dyn Fn(Vec3) -> Vec<(usize, f32)>>;

/// Weights along a chain of (point, joint, band): the nearest point on the
/// polyline decides the segment (owned by the joint at its start), blended
/// over `band` metres either side of each inner point.
fn chain_b(points: Vec<(Vec3, usize, f32)>) -> Weights {
    Box::new(move |p: Vec3| {
        let mut best = (f32::MAX, 0usize, 0.0f32);
        for k in 0..points.len() - 1 {
            let (a, b) = (points[k].0, points[k + 1].0);
            let ab = b - a;
            let t = ((p - a).dot(ab) / ab.length_squared().max(1e-9)).clamp(0.0, 1.0);
            let d = p.distance_squared(a + ab * t);
            if d < best.0 {
                best = (d, k, t * ab.length());
            }
        }
        let (_, k, along) = best;
        let seg_len = points[k].0.distance(points[k + 1].0);
        // Near the start of segment k: blend with the previous owner.
        let band = points[k].2.min(seg_len * 0.5);
        if k > 0 && along < band {
            let t = smooth01((along + band) / (2.0 * band));
            return merge(&[(points[k - 1].1, 1.0 - t), (points[k].1, t)]);
        }
        if k + 2 < points.len() {
            let band = points[k + 1].2.min(seg_len * 0.5);
            if seg_len - along < band {
                let t = smooth01((along - (seg_len - band)) / (2.0 * band));
                return merge(&[(points[k].1, 1.0 - t), (points[k + 1].1, t)]);
            }
        }
        vec![(points[k].1, 1.0)]
    })
}

fn chain(points: Vec<(Vec3, usize)>, band: f32) -> Weights {
    chain_b(points.into_iter().map(|(p, j)| (p, j, band)).collect())
}

fn fixed(joint: usize) -> Weights {
    Box::new(move |_| vec![(joint, 1.0)])
}

fn merge(list: &[(usize, f32)]) -> Vec<(usize, f32)> {
    let mut out: Vec<(usize, f32)> = Vec::new();
    for &(j, w) in list {
        if let Some(e) = out.iter_mut().find(|e| e.0 == j) {
            e.1 += w;
        } else {
            out.push((j, w));
        }
    }
    out
}

fn smooth01(x: f32) -> f32 {
    let x = x.clamp(0.0, 1.0);
    x * x * (3.0 - 2.0 * x)
}

fn spine_w() -> Weights {
    let v = Vec3::new;
    chain(
        vec![
            (v(0.0, 0.215, -0.27), PELVIS),
            (rest(PELVIS), PELVIS),
            (rest(SPINE1), SPINE1),
            (rest(SPINE2), SPINE2),
            (rest(SPINE3), SPINE3),
            (rest(SPINE4), SPINE4),
            (rest(CHEST), CHEST),
            (rest(NECK1), NECK1),
            (rest(NECK2), NECK2),
            (rest(HEAD), HEAD),
            (v(0.0, 0.275, 0.28), HEAD),
        ],
        0.026,
    )
}

fn hind_w(leg: usize) -> Weights {
    let j = |k| leg_joint(leg, k);
    let hip = rest(j(0));
    chain_b(vec![
        (hip + Vec3::new(0.0, 0.07, -0.01), PELVIS, 0.0),
        (hip, j(0), 0.042),
        (rest(j(1)), j(1), 0.024),
        (rest(j(2)), j(2), 0.014),
        (rest(j(3)), j(3), 0.007),
        (rest_contact(leg) + Vec3::new(0.0, 0.0, 0.02), j(3), 0.0),
    ])
}

/// The haunch (gluteals, thigh muscles) is part of the trunk: its skin
/// stays with the pelvis and loins. The thigh bone lies inside it; all it
/// does to the skin is carry a soft bump round the stifle fore and aft
/// (the skin within a few centimetres of the stifle goes with the bone,
/// fading out). The free leg begins below the stifle.
fn thigh_w(leg: usize) -> Weights {
    let stifle = rest(leg_joint(leg, 1));
    let bone = leg_joint(leg, 0);
    Box::new(move |p: Vec3| {
        let w = 0.7 * sstep(0.13, 0.0, p.distance(stifle));
        let back = smooth01((rest(SPINE1).z - p.z) / 0.05);
        vec![(PELVIS, (1.0 - w) * (0.45 + 0.55 * back)), (SPINE1, (1.0 - w) * 0.55 * (1.0 - back)), (bone, w)]
    })
}

/// The shoulder the same way: blade and shoulder muscles are trunk (ribs
/// and blade); the upper arm bone only carries a bump round the elbow,
/// which sits against the chest. The free leg begins at the elbow.
fn arm_w(leg: usize) -> Weights {
    let elbow = rest(leg_joint(leg, 2));
    let (blade, bone) = (leg_joint(leg, 0), leg_joint(leg, 1));
    Box::new(move |p: Vec3| {
        let w = sstep(0.06, 0.012, p.distance(elbow));
        vec![(blade, (1.0 - w) * 0.35), (CHEST, (1.0 - w) * 0.65), (bone, w)]
    })
}

fn front_w(leg: usize) -> Weights {
    let j = |k| leg_joint(leg, k);
    let top = rest(j(0));
    chain_b(vec![
        (top + Vec3::new(0.0, 0.05, -0.03), CHEST, 0.0),
        (top, j(0), 0.02),
        (rest(j(1)), j(1), 0.026),
        (rest(j(2)), j(2), 0.02),
        (rest(j(3)), j(3), 0.012),
        (rest(j(4)), j(4), 0.006),
        (rest_contact(leg) + Vec3::new(0.0, 0.0, 0.02), j(4), 0.0),
    ])
}

fn tail_w() -> Weights {
    let mut pts = vec![(bk(Vec3::new(0.0, 0.225, -0.185)), PELVIS, 0.0)];
    for k in 0..TAIL_SEGMENTS {
        pts.push((rest(TAIL0 + k), TAIL0 + k, if k == 0 { 0.02 } else { 0.015 }));
    }
    pts.push((bk(Vec3::new(0.0, 0.228, -0.56)), TAIL0 + TAIL_SEGMENTS - 1, 0.0));
    chain_b(pts)
}

// ---------------------------------------------------------------------------
// The body as an implicit surface.

/// What a patch of skin is, for its colour.
const K_BODY: usize = 0;
const K_FRONT: usize = 1;
const K_HIND: usize = 2;
const K_PAW: usize = 3;
const K_TAIL: usize = 4;
const K_HEAD: usize = 5;
const K_MUZZLE: usize = 6;
const K_NOSE: usize = 7;
const K_EAR: usize = 8;
const NK: usize = 9;

enum Sh {
    /// A round cone from `a` (radius `ra`) to `b` (radius `rb`) in a local
    /// frame: local = `qi` · (p − `o`) / `s` (so `s` flattens it).
    Cone { o: Vec3, qi: Quat, s: Vec3, a: Vec3, b: Vec3, ra: f32, rb: f32 },
    Ell { c: Vec3, qi: Quat, r: Vec3 },
}

impl Sh {
    /// Distance to the surface (first order; negative inside).
    fn dist(&self, p: Vec3) -> f32 {
        match self {
            Sh::Cone { o, qi, s, a, b, ra, rb } => {
                let l = (*qi * (p - *o)) / *s;
                let ab = *b - *a;
                let t = ((l - *a).dot(ab) / ab.length_squared().max(1e-12)).clamp(0.0, 1.0);
                let v = l - (*a + ab * t);
                let len = v.length();
                let d = len - (ra + (rb - ra) * t);
                let g = if len > 1e-6 { (v / len / *s).length() } else { 1.0 / s.min_element() };
                d / g
            }
            Sh::Ell { c, qi, r } => {
                let l = *qi * (p - *c);
                let k0 = (l / *r).length();
                let k1 = (l / (*r * *r)).length();
                if k1 < 1e-9 { -r.min_element() } else { k0 * (k0 - 1.0) / k1 }
            }
        }
    }

    /// A sphere round it.
    fn bound(&self) -> (Vec3, f32) {
        match self {
            Sh::Cone { o, qi, s, a, b, ra, rb } => {
                let q = qi.inverse();
                let (wa, wb) = (*o + q * (*a * *s), *o + q * (*b * *s));
                ((wa + wb) * 0.5, wa.distance(wb) * 0.5 + ra.max(*rb) * s.max_element())
            }
            Sh::Ell { c, r, .. } => (*c, r.max_element()),
        }
    }
}

struct Blob {
    sh: Sh,
    /// Blend radius of the smooth union (or of the cut).
    k: f32,
    /// Cut out of the body instead of added.
    carve: bool,
    kind: usize,
    w: Weights,
    bc: Vec3,
    br: f32,
}

fn smin(a: f32, b: f32, k: f32) -> f32 {
    if k <= 0.0 {
        return a.min(b);
    }
    let h = (k - (a - b).abs()).max(0.0) / k;
    a.min(b) - h * h * k * 0.25
}

/// The body's field: negative inside.
fn field(blobs: &[Blob], p: Vec3) -> f32 {
    let mut d = 1.0e3f32;
    for b in blobs {
        let far = p.distance(b.bc) - b.br;
        if b.carve {
            if far < b.k + 0.002 {
                d = -smin(-d, b.sh.dist(p), b.k);
            }
        } else if far < d + b.k {
            d = smin(d, b.sh.dist(p), b.k);
        }
    }
    d
}

struct Body(Vec<Blob>);

impl Body {
    fn push(&mut self, sh: Sh, k: f32, carve: bool, kind: usize, w: Weights) {
        let (bc, br) = sh.bound();
        self.0.push(Blob { sh, k, carve, kind, w, bc, br });
    }
    /// A round cone, flattened sideways by `sx`.
    fn cone(&mut self, a: Vec3, b: Vec3, ra: f32, rb: f32, sx: f32, k: f32, kind: usize, w: Weights) {
        let (a, b) = (bk(a), bk(b));
        let s = Vec3::new(sx, 1.0, 1.0);
        self.push(Sh::Cone { o: Vec3::ZERO, qi: Quat::IDENTITY, s, a: a / s, b: b / s, ra, rb }, k, false, kind, w);
    }
    fn ell(&mut self, c: Vec3, r: Vec3, q: Quat, k: f32, kind: usize, w: Weights) {
        self.push(Sh::Ell { c: bk(c), qi: q.inverse(), r }, k, false, kind, w);
    }
    fn ball(&mut self, c: Vec3, r: f32, k: f32, kind: usize, w: Weights) {
        self.ell(c, Vec3::splat(r), Quat::IDENTITY, k, kind, w);
    }
}

/// The frame of an ear: turn (local +Y to the tip, +Z out of the hollow).
fn ear_frame(s: f32) -> Quat {
    let up = (ear_tip(s) - ear_base(s)).normalize();
    let fwd = Vec3::new(0.42 * s, 0.0, 1.0);
    let fwd = (fwd - up * fwd.dot(up)).normalize();
    let side = up.cross(fwd);
    Quat::from_mat3(&glam::Mat3::from_cols(side, up, fwd))
}

/// The hollow cut from the front of an ear (centre, turn, half axes).
fn ear_hollow(s: f32) -> (Vec3, Quat, Vec3) {
    let q = ear_frame(s);
    let c = ear_base(s) + q * Vec3::new(0.0, 0.0195, 0.0082);
    (c, q, Vec3::new(0.0150, 0.0215, 0.0056))
}

/// Every shape of the cat at rest, the big ones first.
fn body() -> Body {
    let mut b = Body(Vec::new());
    let v = Vec3::new;
    let id = Quat::IDENTITY;
    // Trunk: a deep, narrow ribcage, a waist with a little tuck, the pelvis.
    b.ell(v(0.0, 0.176, 0.052), v(0.052, 0.073, 0.092), Quat::from_rotation_x(0.06), 0.03, K_BODY, spine_w());
    b.cone(v(0.0, 0.190, 0.02), v(0.0, 0.202, -0.135), 0.056, 0.045, 0.86, 0.03, K_BODY, spine_w());
    b.ell(v(0.0, 0.206, -0.168), v(0.044, 0.043, 0.056), id, 0.032, K_BODY, spine_w());
    // Brisket and the neck: short and thick, running into the shoulders.
    b.ell(v(0.0, 0.172, 0.108), v(0.036, 0.042, 0.034), id, 0.03, K_BODY, spine_w());
    b.cone(v(0.0, 0.204, 0.098), head_pt(v(0.0, 0.268, 0.204)), 0.046, 0.039, 0.9, 0.028, K_BODY, spine_w());
    // Head: skull, cheeks, the bridge of the nose, muzzle, pads, chin.
    let hp = |x: f32, y: f32, z: f32| head_pt(v(x, y, z));
    let hr = |x: f32, y: f32, z: f32| v(x, y, z) * HS;
    b.ell(hp(0.0, 0.277, 0.224), hr(0.040, 0.035, 0.042), id, 0.02, K_HEAD, fixed(HEAD));
    b.cone(hp(0.0, 0.284, 0.243), hp(0.0, 0.270, 0.274), 0.012 * HS, 0.0075 * HS, 1.0, 0.012, K_HEAD, fixed(HEAD));
    b.ell(hp(0.0, 0.2615, 0.2595), hr(0.0205, 0.0145, 0.0195), id, 0.012, K_MUZZLE, fixed(HEAD));
    b.ell(hp(0.0, 0.2465, 0.2545), hr(0.0135, 0.0085, 0.0165), id, 0.007, K_MUZZLE, fixed(JAW));
    b.ell(hp(0.0, 0.2662, 0.2805), hr(0.0062, 0.0046, 0.0042), id, 0.003, K_NOSE, fixed(HEAD));
    for s in [1.0f32, -1.0] {
        let (ear, whisk) = if s > 0.0 { (EAR_L, WHISK_L) } else { (EAR_R, WHISK_R) };
        b.ell(hp(0.0245 * s, 0.262, 0.230), hr(0.0225, 0.0205, 0.027), id, 0.016, K_HEAD, fixed(HEAD));
        // Brow above the eye, cheekbone under it: the eye sits between them.
        b.ell(hp(0.0195 * s, 0.2962, 0.2455), hr(0.0135, 0.0062, 0.0115), id, 0.009, K_HEAD, fixed(HEAD));
        b.ell(hp(0.0235 * s, 0.2715, 0.2500), hr(0.0125, 0.0055, 0.0100), id, 0.009, K_HEAD, fixed(HEAD));
        let pad = Box::new(move |_: Vec3| vec![(HEAD, 0.6), (whisk, 0.4)]);
        b.ell(hp(0.0105 * s, 0.2572, 0.2675), hr(0.0112, 0.009, 0.0102), id, 0.005, K_MUZZLE, pad);
        // Ear: a thick leaf standing on the skull, turned a little outward.
        let q = ear_frame(s);
        let (base, tip) = (ear_base(s), ear_tip(s));
        let len = base.distance(tip);
        let ew = chain_b(vec![
            (base - (tip - base).normalize() * 0.02, HEAD, 0.0),
            (base + (tip - base) * 0.12, ear, 0.01),
            (tip, ear, 0.0),
        ]);
        b.push(
            Sh::Cone {
                o: base,
                qi: q.inverse(),
                s: v(1.0, 1.0, 0.34),
                a: v(0.0, -0.005, 0.0),
                b: v(0.0, len - 0.007, 0.0),
                ra: 0.0245,
                rb: 0.0065,
            },
            0.009,
            false,
            K_EAR,
            ew,
        );
    }
    // Hind legs: haunch, hamstrings, gaskin and calf, hock, metatarsus, paw.
    for leg in [2usize, 3] {
        let s = leg_side(leg);
        let m = |p: Vec3| mirror(p, s);
        let w = || hind_w(leg);
        let [hip, stifle, hock, toe] = [0, 1, 2, 3].map(|k| rest_laid(leg_joint(leg, k)));
        let _ = hip;
        b.ell(m(v(0.028, 0.174, -0.146)), v(0.024, 0.052, 0.050), Quat::from_rotation_x(-0.5), 0.052, K_BODY, thigh_w(leg));
        b.cone(m(v(0.030, 0.190, -0.196)), m(v(0.040, 0.116, -0.166)), 0.023, 0.017, 0.85, 0.042, K_BODY, thigh_w(leg));
        b.ball(stifle + v(-0.004 * s, 0.0, 0.002), 0.0205, 0.045, K_HIND, thigh_w(leg));
        b.cone(stifle, hock, 0.029, 0.012, 0.82, 0.018, K_HIND, w());
        b.cone(m(v(0.047, 0.120, -0.138)), m(v(0.042, 0.080, -0.193)), 0.025, 0.010, 0.8, 0.016, K_HIND, w());
        b.ball(hock + v(0.0, 0.006, -0.007), 0.0095, 0.008, K_HIND, w());
        b.cone(hock, toe + v(0.0, 0.004, 0.0), 0.0118, 0.0118, 1.0, 0.008, K_HIND, w());
        // The fold of skin from the stifle to the flank.
        let fw = {
            let (leg_w, spine) = (thigh_w(leg), spine_w());
            Box::new(move |p: Vec3| {
                let t = smooth01((p.z + 0.10 - 0.022) / 0.06);
                let mut l: Vec<(usize, f32)> = leg_w(p).into_iter().map(|(j, x)| (j, x * (1.0 - t))).collect();
                l.extend(spine(p).into_iter().map(|(j, x)| (j, x * t)));
                l
            })
        };
        b.cone(m(v(0.047, 0.140, -0.094)), m(v(0.036, 0.146, -0.030)), 0.018, 0.013, 0.6, 0.034, K_BODY, fw);
        let c = Vec3::new(rest_contact(leg).x, 0.0, -0.167);
        b.ell(v(c.x, 0.0112, c.z + 0.001), v(0.0155, 0.0115, 0.019), id, 0.008, K_PAW, w());
        for (i, off) in [-0.0108f32, -0.0037, 0.0037, 0.0108].iter().enumerate() {
            let back = if i == 0 || i == 3 { 0.0045 } else { 0.0 };
            b.ell(v(c.x + off * 0.9, 0.0084, c.z + 0.0145 - back), v(0.0048, 0.0082, 0.0090), id, 0.0028, K_PAW, w());
        }
    }
    // Front legs: shoulder, upper arm, elbow, forearm, wrist, paw.
    for leg in [0usize, 1] {
        let s = leg_side(leg);
        let m = |p: Vec3| mirror(p, s);
        let w = || front_w(leg);
        let [scap, sh, elbow, wrist, toe] = [0, 1, 2, 3, 4].map(|k| rest_laid(leg_joint(leg, k)));
        let blade = leg_joint(leg, 0);
        let on_ribs = move || -> Weights { Box::new(move |_: Vec3| vec![(blade, 0.55), (CHEST, 0.45)]) };
        b.cone(scap + v(0.0, -0.022, 0.006), sh + v(-0.006 * s, 0.0, 0.0), 0.024, 0.026, 0.66, 0.06, K_BODY, on_ribs());
        b.ball(sh + v(-0.008 * s, 0.0, 0.0), 0.023, 0.055, K_BODY, arm_w(leg));
        b.cone(sh, elbow, 0.027, 0.0205, 0.8, 0.04, K_BODY, arm_w(leg));
        b.ell(m(v(0.042, 0.153, 0.058)), v(0.020, 0.036, 0.028), Quat::from_rotation_x(0.8), 0.04, K_BODY, arm_w(leg));
        b.ball(elbow + v(0.0, -0.002, -0.006), 0.0155, 0.012, K_FRONT, w());
        b.cone(elbow + v(0.0, 0.0, 0.003), wrist, 0.0235, 0.014, 0.9, 0.012, K_FRONT, w());
        b.cone(wrist, toe + v(0.0, 0.004, 0.0), 0.0132, 0.0128, 1.0, 0.008, K_FRONT, w());
        let c = Vec3::new(rest_contact(leg).x, 0.0, 0.079);
        b.ell(v(c.x, 0.0112, c.z - 0.003), v(0.0163, 0.0115, 0.019), id, 0.008, K_PAW, w());
        for (i, off) in [-0.0112f32, -0.0038, 0.0038, 0.0112].iter().enumerate() {
            let back = if i == 0 || i == 3 { 0.0045 } else { 0.0 };
            b.ell(v(c.x + off * 0.9, 0.0084, c.z + 0.0115 - back), v(0.0050, 0.0082, 0.0090), id, 0.0028, K_PAW, w());
        }
    }
    // Tail: thick where it leaves the rump, tapering to a blunt tip.
    b.ell(v(0.0, 0.221, -0.214), v(0.027, 0.024, 0.032), id, 0.026, K_BODY, tail_w());
    b.cone(v(0.0, 0.227, -0.205), v(0.0, 0.228, -0.522), 0.0195, 0.0105, 1.0, 0.02, K_TAIL, tail_w());
    // Cuts: the hollows of the ears, the eye sockets.
    for s in [1.0f32, -1.0] {
        let (c, q, r) = ear_hollow(s);
        b.push(Sh::Ell { c, qi: q.inverse(), r }, 0.004, true, K_EAR, fixed(HEAD));
        let c = eye(s);
        b.push(Sh::Ell { c, qi: Quat::IDENTITY, r: Vec3::splat(EYE_R_BALL - 0.0008) }, 0.003, true, K_HEAD, fixed(HEAD));
    }
    b
}

// ---------------------------------------------------------------------------
// The field as a mesh: surface nets.

/// Size of a cell of the grid the skin is cut on.
const CELL: f32 = 0.003;
const COARSE: usize = 4;

struct Net {
    pos: Vec<Vec3>,
    nrm: Vec<Vec3>,
    /// Corners of each quad (round it), in runs that share their edges:
    /// in a run, corners 3 and 2 of a quad are corners 0 and 1 of the next.
    quads: Vec<[u32; 4]>,
    /// Length of every run, in the order of `quads`.
    runs: Vec<usize>,
}

fn surface_net(blobs: &[Blob]) -> Net {
    let lo = Vec3::new(-0.105, -0.0112, -0.56);
    let hi = Vec3::new(0.105, 0.372, 0.31);
    let cells = |a: f32, b: f32| (((b - a) / CELL).ceil() as usize).div_ceil(COARSE) * COARSE;
    let (cx, cy, cz) = (cells(lo.x, hi.x), cells(lo.y, hi.y), cells(lo.z, hi.z));
    let (nx, ny, nz) = (cx + 1, cy + 1, cz + 1);
    let idx = |i: usize, j: usize, k: usize| (k * ny + j) * nx + i;
    let at = |i: usize, j: usize, k: usize| lo + Vec3::new(i as f32, j as f32, k as f32) * CELL;
    let mut val = vec![f32::NAN; nx * ny * nz];
    for k in (0..nz).step_by(COARSE) {
        for j in (0..ny).step_by(COARSE) {
            for i in (0..nx).step_by(COARSE) {
                val[idx(i, j, k)] = field(blobs, at(i, j, k));
            }
        }
    }
    let near = COARSE as f32 * CELL * 1.75 + 0.006;
    let key = |i: usize, j: usize, k: usize| (i as u64) | ((j as u64) << 20) | ((k as u64) << 40);
    let mut cell_vertex: HashMap<u64, u32> = HashMap::new();
    let mut surface: Vec<(usize, usize, usize)> = Vec::new();
    let mut pos: Vec<Vec3> = Vec::new();
    const CORNERS: [(usize, usize, usize); 8] =
        [(0, 0, 0), (1, 0, 0), (0, 1, 0), (1, 1, 0), (0, 0, 1), (1, 0, 1), (0, 1, 1), (1, 1, 1)];
    const EDGES: [(usize, usize); 12] =
        [(0, 1), (2, 3), (4, 5), (6, 7), (0, 2), (1, 3), (4, 6), (5, 7), (0, 4), (1, 5), (2, 6), (3, 7)];
    for ck in (0..cz).step_by(COARSE) {
        for cj in (0..cy).step_by(COARSE) {
            for ci in (0..cx).step_by(COARSE) {
                let m = CORNERS
                    .iter()
                    .map(|&(a, b, c)| val[idx(ci + a * COARSE, cj + b * COARSE, ck + c * COARSE)].abs())
                    .fold(f32::MAX, f32::min);
                if m > near {
                    continue;
                }
                for k in ck..=ck + COARSE {
                    for j in cj..=cj + COARSE {
                        for i in ci..=ci + COARSE {
                            let n = idx(i, j, k);
                            if val[n].is_nan() {
                                val[n] = field(blobs, at(i, j, k));
                            }
                        }
                    }
                }
                for k in ck..ck + COARSE {
                    for j in cj..cj + COARSE {
                        for i in ci..ci + COARSE {
                            let d = CORNERS.map(|(a, b, c)| val[idx(i + a, j + b, k + c)]);
                            let inside = d.iter().filter(|x| **x < 0.0).count();
                            if inside == 0 || inside == 8 {
                                continue;
                            }
                            let (mut sum, mut n) = (Vec3::ZERO, 0.0);
                            for (a, b) in EDGES {
                                if (d[a] < 0.0) != (d[b] < 0.0) {
                                    let t = d[a] / (d[a] - d[b]);
                                    let (pa, pb) = (CORNERS[a], CORNERS[b]);
                                    let pa = at(i + pa.0, j + pa.1, k + pa.2);
                                    let pb = at(i + pb.0, j + pb.1, k + pb.2);
                                    sum += pa + (pb - pa) * t;
                                    n += 1.0;
                                }
                            }
                            cell_vertex.insert(key(i, j, k), pos.len() as u32);
                            surface.push((i, j, k));
                            pos.push(sum / n);
                        }
                    }
                }
            }
        }
    }
    // One quad per grid edge that crosses the surface (each edge belongs to
    // the cell at its lower end), keyed so quads in a row come out in runs.
    let mut keyed: Vec<((u8, usize, usize, usize), [u32; 4])> = Vec::new();
    for &(i, j, k) in &surface {
        let v0 = val[idx(i, j, k)] < 0.0;
        for axis in 0..3u8 {
            let (n1, round, order) = match axis {
                0 => ((i + 1, j, k), [(i, j.wrapping_sub(1), k.wrapping_sub(1)), (i, j, k.wrapping_sub(1)), (i, j, k), (i, j.wrapping_sub(1), k)], (i, j, k)),
                1 => ((i, j + 1, k), [(i.wrapping_sub(1), j, k.wrapping_sub(1)), (i, j, k.wrapping_sub(1)), (i, j, k), (i.wrapping_sub(1), j, k)], (i, j, k)),
                _ => ((i, j, k + 1), [(i.wrapping_sub(1), j.wrapping_sub(1), k), (i, j.wrapping_sub(1), k), (i, j, k), (i.wrapping_sub(1), j, k)], (i, k, j)),
            };
            if v0 == (val[idx(n1.0, n1.1, n1.2)] < 0.0) {
                continue;
            }
            let mut q = [0u32; 4];
            let mut ok = true;
            for (slot, c) in round.iter().enumerate() {
                match cell_vertex.get(&key(c.0, c.1, c.2)) {
                    Some(v) if c.0 < nx && c.1 < ny && c.2 < nz => q[slot] = *v,
                    _ => ok = false,
                }
            }
            if ok {
                keyed.push(((axis, order.0, order.1, order.2), q));
            }
        }
    }
    keyed.sort_by_key(|e| e.0);
    let mut runs: Vec<usize> = Vec::new();
    for n in 0..keyed.len() {
        let (a, b) = (keyed[n].0, if n > 0 { keyed[n - 1].0 } else { (9, 0, 0, 0) });
        if n > 0 && a.0 == b.0 && a.1 == b.1 && a.2 == b.2 && a.3 == b.3 + 1 {
            *runs.last_mut().unwrap() += 1;
        } else {
            runs.push(1);
        }
    }
    let quads: Vec<[u32; 4]> = keyed.into_iter().map(|e| e.1).collect();
    // Pull the vertices onto the surface; normals from the field.
    let grad = |p: Vec3| {
        let e = 0.0007;
        Vec3::new(
            field(blobs, p + Vec3::X * e) - field(blobs, p - Vec3::X * e),
            field(blobs, p + Vec3::Y * e) - field(blobs, p - Vec3::Y * e),
            field(blobs, p + Vec3::Z * e) - field(blobs, p - Vec3::Z * e),
        ) / (2.0 * e)
    };
    let mut nrm = Vec::with_capacity(pos.len());
    for p in &mut pos {
        for _ in 0..2 {
            let g = grad(*p);
            let step = g * (field(blobs, *p) / g.length_squared().max(0.05));
            *p -= step.clamp_length_max(CELL);
        }
        nrm.push(grad(*p).normalize_or(Vec3::Y));
    }
    Net { pos, nrm, quads, runs }
}

/// Which shapes made the skin at `p` (shape, share), for its weights and colour.
fn makers(blobs: &[Blob], p: Vec3) -> Vec<(usize, f32)> {
    let mut out = Vec::new();
    for (i, b) in blobs.iter().enumerate() {
        if b.carve {
            continue;
        }
        let sigma = 0.25 * b.k + 0.001;
        if p.distance(b.bc) - b.br > 5.0 * sigma {
            continue;
        }
        let e = (-b.sh.dist(p).max(0.0) / sigma).exp();
        if e > 0.02 {
            out.push((i, e));
        }
    }
    out
}

// ---------------------------------------------------------------------------
// The eyeballs and whiskers: small separate parts.

/// A smooth surface over (u, v) ∈ [0,1]², v going round (it wraps).
enum Shape {
    /// Swept through Catmull-Rom points with round sections.
    Tube { pts: Vec<(Vec3, f32)>, up: Vec3 },
    /// Centre, radius, turn; u runs from the local −Z pole to +Z.
    Ball { c: Vec3, r: f32, q: Quat },
}

impl Shape {
    fn eval(&self, u: f32, v: f32) -> Vec3 {
        match self {
            Shape::Tube { pts, up } => {
                let (c, r, tan) = tube_at(pts, u);
                let side = up.cross(tan).normalize_or(Vec3::X);
                let upv = tan.cross(side).normalize_or(Vec3::Y);
                let (s, co) = (v * std::f32::consts::TAU).sin_cos();
                c + (side * co + upv * s) * r
            }
            Shape::Ball { c, r, q } => {
                let phi = u * std::f32::consts::PI;
                let th = v * std::f32::consts::TAU;
                *c + *q * (Vec3::new(phi.sin() * th.cos(), phi.sin() * th.sin(), -phi.cos()) * *r)
            }
        }
    }
}

fn catmull(p0: Vec3, p1: Vec3, p2: Vec3, p3: Vec3, t: f32) -> Vec3 {
    let t2 = t * t;
    let t3 = t2 * t;
    0.5 * ((2.0 * p1) + (-p0 + p2) * t + (2.0 * p0 - 5.0 * p1 + 4.0 * p2 - p3) * t2 + (-p0 + 3.0 * p1 - 3.0 * p2 + p3) * t3)
}

/// Centre, radius and tangent of a tube at u.
fn tube_at(pts: &[(Vec3, f32)], u: f32) -> (Vec3, f32, Vec3) {
    let n = pts.len();
    let s = u.clamp(0.0, 1.0) * (n - 1) as f32;
    let i = (s.floor() as usize).min(n - 2);
    let t = s - i as f32;
    let get = |k: isize| -> Vec3 {
        if k < 0 {
            2.0 * pts[0].0 - pts[1].0
        } else if k as usize >= n {
            2.0 * pts[n - 1].0 - pts[n - 2].0
        } else {
            pts[k as usize].0
        }
    };
    let i_ = i as isize;
    let at = |t: f32| catmull(get(i_ - 1), get(i_), get(i_ + 1), get(i_ + 2), t);
    let e = 1e-3;
    let tan = (at((t + e).min(1.0)) - at((t - e).max(0.0))).normalize_or(pts[i + 1].0 - pts[i].0);
    (at(t), pts[i].1 + (pts[i + 1].1 - pts[i].1) * t, tan)
}

struct Part {
    /// An eyeball (glossy, painted with iris and pupil); otherwise a whisker.
    eye: bool,
    shape: Shape,
    nu: usize,
    nv: usize,
    /// Texels for this part in the atlas (u across, v down).
    tex: (u32, u32),
    joint: usize,
}

fn parts() -> Vec<Part> {
    let mut out = Vec::new();
    let v = Vec3::new;
    for s in [1.0f32, -1.0] {
        let whisk = if s > 0.0 { WHISK_L } else { WHISK_R };
        out.push(Part {
            eye: true,
            shape: Shape::Ball { c: eye(s), r: EYE_R_BALL, q: Quat::from_rotation_y(0.24 * s) * Quat::from_rotation_x(-0.05) },
            nu: 20,
            nv: 28,
            tex: (96, 96),
            joint: if s > 0.0 { EYEBALL_L } else { EYEBALL_R },
        });
        // Whiskers from the pads (three rows, four deep) and above the eyes.
        for k in 0..12 {
            let row = (k % 3) as f32;
            let fan = (k / 3) as f32;
            let base = head_pt(v((0.0165 + 0.0015 * fan) * s, 0.2605 - 0.0034 * row, 0.2725 - 0.0028 * fan));
            let out_dir = v(1.0 * s, 0.10 - 0.16 * row + 0.05 * fan, 0.42 - 0.2 * fan).normalize();
            let len = 0.074 - 0.007 * row - 0.004 * (fan - 1.5).abs();
            let droop = v(0.0, -0.011, -0.006);
            let pts = vec![
                (base - out_dir * 0.003, 0.00042),
                (base + out_dir * len * 0.35 + droop * 0.1, 0.00036),
                (base + out_dir * len * 0.7 + droop * 0.45, 0.00026),
                (base + out_dir * len + droop, 0.00008),
            ];
            out.push(Part { eye: false, shape: Shape::Tube { pts, up: Vec3::Y }, nu: 8, nv: 3, tex: (4, 4), joint: whisk });
        }
        for k in 0..3 {
            let k = k as f32;
            let base = head_pt(v((0.016 + 0.005 * k) * s, 0.3015, 0.2485 - 0.002 * k));
            let dir = v((0.35 + 0.15 * k) * s, 0.8, 0.45).normalize();
            let pts = vec![
                (base - dir * 0.002, 0.00036),
                (base + dir * 0.016, 0.00028),
                (base + dir * 0.032 + v(0.004 * s, -0.004, 0.0), 0.00008),
            ];
            out.push(Part { eye: false, shape: Shape::Tube { pts, up: Vec3::Y }, nu: 6, nv: 3, tex: (4, 4), joint: HEAD });
        }
    }
    out
}

// ---------------------------------------------------------------------------
// Fur colour.

fn hash3(x: i32, y: i32, z: i32) -> f32 {
    let mut h = (x as u32).wrapping_mul(0x8da6b343) ^ (y as u32).wrapping_mul(0xd8163841) ^ (z as u32).wrapping_mul(0xcb1ab31f);
    h ^= h >> 13;
    h = h.wrapping_mul(0x5bd1e995);
    h ^= h >> 15;
    (h & 0xffffff) as f32 / 16777215.0
}

/// Smooth value noise in 0..1.
fn noise(p: Vec3) -> f32 {
    let i = p.floor();
    let f = p - i;
    let f = f * f * (Vec3::splat(3.0) - 2.0 * f);
    let (x, y, z) = (i.x as i32, i.y as i32, i.z as i32);
    let l = |a: f32, b: f32, t: f32| a + (b - a) * t;
    let c = |dx, dy, dz| hash3(x + dx, y + dy, z + dz);
    l(
        l(l(c(0, 0, 0), c(1, 0, 0), f.x), l(c(0, 1, 0), c(1, 1, 0), f.x), f.y),
        l(l(c(0, 0, 1), c(1, 0, 1), f.x), l(c(0, 1, 1), c(1, 1, 1), f.x), f.y),
        f.z,
    )
}

fn mix(a: Vec3, b: Vec3, t: f32) -> Vec3 {
    a + (b - a) * t.clamp(0.0, 1.0)
}

fn sstep(e0: f32, e1: f32, x: f32) -> f32 {
    smooth01((x - e0) / (e1 - e0))
}

const BASE: Vec3 = Vec3::new(0.52, 0.47, 0.405);
const DARK: Vec3 = Vec3::new(0.15, 0.135, 0.12);
const LIGHT: Vec3 = Vec3::new(0.72, 0.68, 0.61);
const CREAM: Vec3 = Vec3::new(0.80, 0.78, 0.73);
const PINK: Vec3 = Vec3::new(0.84, 0.60, 0.57);

/// Fine fur grain: brightness wobble and short streaks along the body.
fn grain(p: Vec3) -> f32 {
    0.88 + 0.10 * noise(p * 300.0) + 0.10 * noise(Vec3::new(p.x * 700.0, p.y * 700.0, p.z * 110.0)) + 0.06 * noise(p * 45.0)
}

/// A dark band every `period` along `x`, `width` of it dark (0..1), soft edged.
fn bands(x: f32, period: f32, width: f32) -> f32 {
    let w = 0.5 + 0.5 * (x / period * std::f32::consts::TAU).cos();
    let e = (std::f32::consts::PI * width).cos() * 0.5 + 0.5;
    sstep(e - 0.1, e + 0.1, w)
}

/// The mackerel stripes of the body at a rest-pose point: narrow dark
/// bars down the flanks, leaning back a little, wandering and broken
/// here and there (0 none, 1 dark).
fn mackerel(p: Vec3) -> f32 {
    // Over the haunch and the shoulder the bars lean back along the limb
    // and break up into short bars and spots.
    let side = if p.x >= 0.0 { 1.0 } else { -1.0 };
    let haunch = bk(Vec3::new(0.045 * side, 0.160, -0.143));
    let shoulder = Vec3::new(0.040 * side, 0.165, 0.085);
    let limb = sstep(0.085, 0.03, p.distance(haunch)).max(sstep(0.07, 0.025, p.distance(shoulder)));
    let wander = 0.040 * (noise(p * 11.0) - 0.5) + 0.016 * (noise(p * 31.0) - 0.5) + 0.05 * (noise(p * 4.3 + 1.7) - 0.5);
    let x = p.z + wander + (0.07 + 0.24 * limb) * (0.245 - p.y).max(0.0);
    let broken = sstep(0.28, 0.42, noise(Vec3::new(p.x * 7.0, p.y * 34.0, p.z * 26.0) + 3.7));
    let spots = sstep(0.40, 0.56, noise(Vec3::new(p.x * 20.0, p.y * 62.0, p.z * 38.0) + 5.3));
    let thin = 0.22 + 0.14 * noise(p * 19.0 + 9.1);
    let period = 0.027 * (0.85 + 0.3 * noise(p * 3.1 + 4.4));
    bands(x, period, thin) * (0.25 + 0.75 * broken) * (1.0 - limb * 0.85 * (1.0 - spots))
}

/// Colour (sRGB 0..1) of a rest-pose point of the skin of kind `kind`.
fn fur(kind: usize, p: Vec3, n: Vec3) -> Vec3 {
    let under = sstep(-0.2, -0.8, n.y);
    let warp = noise(p * 16.0) - 0.5;
    // The agouti ground: a little lighter and warmer low on the flanks.
    let ground = mix(BASE, mix(BASE, LIGHT, 0.45), sstep(0.21, 0.13, p.y)) * (0.94 + 0.12 * noise(p * 9.0));
    match kind {
        K_BODY => {
            let stripe = mackerel(p) * (1.0 - under) * sstep(0.118, 0.16, p.y);
            // A dark line along the spine.
            let spine = sstep(0.015, 0.006, p.x.abs()) * sstep(0.5, 0.9, n.y) * sstep(0.135, 0.10, p.z);
            let mut c = mix(ground, DARK, (stripe * 0.82).max(spine * 0.8));
            // Lighter belly, cream chest and throat.
            // Lighter belly with soft dark spots.
            let spot = sstep(0.66, 0.78, noise(p * Vec3::new(55.0, 40.0, 48.0) + 2.2)) * sstep(0.06, -0.10, p.z - 0.06);
            c = mix(c, mix(LIGHT, DARK * 1.8, spot * 0.55), under * 0.9);
            let throat = sstep(0.06, 0.12, p.z) * sstep(0.25, -0.35, n.y) * sstep(0.2, 0.75, n.z) * sstep(0.03, 0.015, p.x.abs() - 0.01);
            c = mix(c, CREAM, throat * 0.85);
            c * grain(p)
        }
        K_FRONT | K_HIND => {
            let hind = kind == K_HIND;
            let inner = sstep(0.1, -0.7, n.x * p.x.signum());
            // The body's stripes run down over the shoulder and haunch;
            // below the elbow / stifle the leg has rings (by height: the
            // lower leg stands nearly upright).
            let low = if hind { sstep(0.150, 0.112, p.y) } else { sstep(0.140, 0.108, p.y) };
            let ring = bands(p.y + 0.008 * warp + 0.15 * p.z, if hind { 0.024 } else { 0.022 }, 0.36) * (0.45 + 0.55 * sstep(0.03, 0.07, p.y));
            let stripe = (mackerel(p) * (1.0 - low) + ring * low) * (1.0 - inner) * (1.0 - under);
            let mut c = mix(ground, DARK, stripe * 0.82);
            c = mix(c, LIGHT, inner * 0.75 + under * 0.4);
            // Towards the paw the leg gets lighter; the back of the hind
            // foot is dark from the hock down.
            c = mix(c, mix(BASE, LIGHT, 0.6), sstep(0.07, 0.02, p.y) * 0.8);
            if hind {
                c = mix(c, DARK * 1.2, sstep(0.085, 0.07, p.y) * sstep(-0.3, -0.75, n.z) * 0.85);
            }
            c * grain(p)
        }
        K_PAW => {
            let c = mix(mix(BASE, CREAM, 0.62), Vec3::new(0.30, 0.2, 0.2), sstep(-0.55, -0.9, n.y));
            c * grain(p)
        }
        K_TAIL => {
            // Rings, wider towards the tip, which is dark.
            let u = ((-0.205 + BACK - p.z) / 0.32).clamp(0.0, 1.0);
            let ring = bands(p.z + 0.008 * warp, 0.034, 0.36 + 0.2 * u);
            let mut c = mix(ground, DARK, ring * 0.85);
            c = mix(c, DARK, sstep(0.86, 0.92, u));
            c = mix(c, LIGHT, under * 0.3 * (1.0 - u));
            c = mix(c, DARK, sstep(0.75, 0.95, n.y) * sstep(0.012, 0.005, p.x.abs()) * 0.6);
            c * grain(p)
        }
        K_HEAD => {
            let o = head_old(p);
            let mut c = ground;
            // Forehead "M": lines from the brows back over the crown.
            let crown = sstep(0.285, 0.295, o.y) * sstep(-0.1, 0.25, n.y);
            let lines = bands(o.x.abs() - 0.0045 + 0.004 * warp, 0.0105, 0.40) * sstep(0.034, 0.026, o.x.abs());
            c = mix(c, DARK, lines * crown * 0.85);
            // Two lines from the outer corner of the eye back over the cheek.
            let side = sstep(0.026, 0.033, o.x.abs());
            for (y0, slope) in [(0.2795f32, 0.42f32), (0.266, 0.75)] {
                let line = (o.y - (y0 - (0.245 - o.z) * slope) + 0.003 * warp).abs();
                c = mix(c, DARK, sstep(0.0030, 0.0012, line) * side * sstep(0.250, 0.241, o.z) * 0.8);
            }
            // Lighter cheeks low down and under the jaw.
            c = mix(c, LIGHT, sstep(0.262, 0.25, o.y) * 0.55 + under * 0.4);
            // Round the eye: a pale ring, then the dark rim of the lids.
            let d = p.distance(eye(p.x.signum())) - EYE_R_BALL;
            c = mix(c, CREAM, sstep(0.0075, 0.0025, d) * 0.6);
            c = c * grain(p);
            mix(c, DARK * 0.5, sstep(0.0020, 0.0006, d))
        }
        K_MUZZLE => {
            let o = head_old(p);
            let mut c = mix(CREAM, LIGHT, 0.15);
            // Rows of whisker spots on the pads.
            if o.x.abs() > 0.0075 && n.z > -0.2 && o.y > 0.2505 {
                let g = Vec2::new(o.z * 360.0 + o.x.abs() * 110.0, o.y * 294.0 + 0.35);
                let f = g - g.round();
                c = mix(c, DARK * 1.6, sstep(0.3, 0.16, f.length()) * sstep(0.2495, 0.2525, o.y) * sstep(0.2655, 0.2625, o.y) * 0.6);
            }
            // The line from the nose down to the mouth, and the mouth.
            let lip = sstep(0.0011, 0.0004, o.x.abs()) * sstep(0.264, 0.262, o.y) * sstep(0.2535, 0.2545, o.y) * sstep(0.2, 0.6, n.z);
            let mouth = sstep(0.0013, 0.0004, (o.y - (0.2535 - 0.10 * o.x.abs())).abs()) * sstep(0.016, 0.012, o.x.abs()) * sstep(0.248, 0.256, o.z);
            c = mix(c, DARK * 1.2, (lip + mouth).min(1.0) * 0.6);
            c * grain(p)
        }
        K_NOSE => {
            let o = head_old(p);
            let mut c = Vec3::new(0.66, 0.40, 0.39);
            let nos = (Vec2::new(o.x.abs() - 0.0031, o.y - 0.2647) * Vec2::new(1.0, 1.5)).length();
            c = mix(c, Vec3::new(0.2, 0.1, 0.1), sstep(0.0022, 0.0012, nos) * sstep(0.0, 0.5, n.z));
            c
        }
        _ => {
            // Ear: pink skin with pale hairs in the hollow, fur outside,
            // darker towards the tip and the rim.
            let s = p.x.signum();
            let (c0, q, r) = ear_hollow(s);
            let l = q.inverse() * (p - c0);
            let k0 = (l / r).length();
            let hollow = sstep(1.5, 1.05, k0) * sstep(-0.2, 0.3, (q.inverse() * n).z);
            let up = (p - ear_base(s)).dot((ear_tip(s) - ear_base(s)).normalize()) / 0.045;
            let outer = mix(ground * 0.85, DARK, sstep(0.45, 1.0, up) * 0.75) * grain(p);
            let hairs = 0.8 + 0.3 * noise(Vec3::new(l.x * 900.0, l.y * 90.0, 0.0));
            let inner = mix(PINK * hairs.min(1.08), CREAM, sstep(0.55, 0.9, noise(Vec3::new(l.x * 500.0, l.y * 60.0, 1.0))) * 0.6);
            mix(outer, inner, hollow)
        }
    }
}

/// Colour of an eyeball: u runs from the back (0) to the front pole (1).
fn eye_colour(u: f32, v: f32) -> Vec3 {
    let phi = (1.0 - u) * std::f32::consts::PI;
    let th = v * std::f32::consts::TAU;
    let (x, y) = (phi.sin() * th.cos(), phi.sin() * th.sin());
    if u < 0.5 {
        return Vec3::new(0.10, 0.09, 0.07);
    }
    let r = phi / (0.46 * std::f32::consts::PI);
    let mut c = mix(Vec3::new(0.66, 0.56, 0.20), Vec3::new(0.40, 0.50, 0.22), sstep(0.3, 0.9, r));
    c *= 0.80 + 0.30 * noise(Vec3::new(th * 9.0, r * 5.0, 0.0));
    c = mix(c, Vec3::new(0.07, 0.07, 0.04), sstep(0.80, 1.0, r));
    // An oval pupil (indoor light).
    let pupil = (x / 0.36).powi(2) + (y / 0.55).powi(2);
    mix(Vec3::new(0.02, 0.02, 0.018), c, sstep(0.85, 1.15, pupil))
}

// ---------------------------------------------------------------------------
// Building the mesh and the atlas.

const PAD: u32 = 2;
/// Rounds of spreading the skin weights (about 3 mm each).
const SMOOTH_WEIGHTS: usize = 48;

struct Vertex {
    p: Vec3,
    n: Vec3,
    uv: Vec2,
    joints: [u16; 4],
    weights: [f32; 4],
}

#[derive(Default)]
struct Prim {
    vertices: Vec<Vertex>,
    indices: Vec<u32>,
}

fn top4(mut w: Vec<(usize, f32)>) -> ([u16; 4], [f32; 4]) {
    w.sort_by(|a, b| b.1.total_cmp(&a.1));
    w.truncate(4);
    let total: f32 = w.iter().map(|e| e.1).sum::<f32>().max(1e-6);
    let mut joints = [0u16; 4];
    let mut weights = [0f32; 4];
    for (slot, (jt, wt)) in w.iter().enumerate() {
        joints[slot] = *jt as u16;
        weights[slot] = wt / total;
    }
    (joints, weights)
}

/// Grid positions and outward normals of a part (rows u 0..=nu, columns v 0..nv).
fn grid(part: &Part) -> (Vec<Vec3>, Vec<Vec3>) {
    let (nu, nv) = (part.nu, part.nv);
    let mut pos = Vec::with_capacity((nu + 1) * nv);
    for i in 0..=nu {
        for j in 0..nv {
            pos.push(part.shape.eval(i as f32 / nu as f32, j as f32 / nv as f32));
        }
    }
    let at = |i: usize, j: usize| pos[i * nv + (j % nv)];
    let mut nrm = vec![Vec3::ZERO; pos.len()];
    for i in 0..=nu {
        let centre: Vec3 = (0..nv).map(|j| at(i, j)).sum::<Vec3>() / nv as f32;
        for j in 0..nv {
            let du = at((i + 1).min(nu), j) - at(i.saturating_sub(1), j);
            let dv = at(i, j + 1) - at(i, j + nv - 1);
            let mut n = du.cross(dv).normalize_or_zero();
            let out = (at(i, j) - centre).normalize_or_zero();
            if n.dot(out) < 0.0 {
                n = -n;
            }
            if n == Vec3::ZERO {
                n = match &part.shape {
                    Shape::Ball { c, .. } => (at(i, j) - *c).normalize_or(Vec3::Z),
                    Shape::Tube { .. } => out,
                };
            }
            nrm[i * nv + j] = n.normalize_or(Vec3::Y);
        }
    }
    if let Shape::Ball { c, .. } = &part.shape {
        for (n, p) in nrm.iter_mut().zip(&pos) {
            *n = (*p - *c).normalize_or(Vec3::Z);
        }
    }
    (pos, nrm)
}

struct Built {
    /// Fur, eyeballs, nose leather.
    prims: [Prim; 3],
    atlas: Vec<u8>,
    /// Width and height of the atlas.
    side: u32,
    high: u32,
}

/// Width of the atlas (texels).
const ATLAS_W: u32 = 2048;

/// Where each run of quads goes in the atlas: (first quad, quads, x, y) of
/// its texels. A run of n quads takes 3 n + 1 texels by 4 (long runs are
/// split), with a texel of margin at each end and two above and below, in
/// rows 8 texels apart: the smaller copies of the texture (mip levels)
/// then average each run with itself, not with the run above or below.
fn place_runs(runs: &[usize], width: u32) -> (Vec<(usize, usize, u32, u32)>, u32) {
    let mut out = Vec::new();
    let (mut x, mut y, mut first) = (0u32, 0u32, 0usize);
    for &len in runs {
        let mut left = len;
        while left > 0 {
            if x + 6 > width {
                x = 0;
                y += 8;
            }
            let fit = (((width - x - 3) / 3) as usize).min(left);
            out.push((first, fit, x + 1, y + 2));
            x += 3 * fit as u32 + 3;
            first += fit;
            left -= fit;
        }
    }
    (out, y + 8)
}

fn build() -> Built {
    let body = body();
    let blobs = &body.0;
    let net = surface_net(blobs);
    // Skin weights and what kind of fur, per vertex of the net.
    let (mut dense, kinds) = net_weights(blobs, &net);
    stifle_web(&net, &mut dense);
    smooth_weights(&net, &mut dense);
    let skin = eyelid_skin(&net, &dense);
    let extra = parts();
    // The atlas: the runs of quads from the top, then the parts' rectangles.
    let side = ATLAS_W;
    let (placed, rects, high) = place_atlas(&net.runs, &extra, side);
    let mut prims: [Prim; 3] = Default::default();
    let mut atlas = vec![0u8; (side * high * 4) as usize];
    for &run in &placed {
        paint_run(&net, &kinds, &skin, run, &mut prims, &mut atlas, (side, high));
    }
    for (part, &(rx, ry)) in extra.iter().zip(&rects) {
        part_mesh(part, (rx, ry), &mut prims[if part.eye { 1 } else { 0 }], (side, high));
        paint_part(part, (rx, ry), &mut atlas, side);
    }
    Built { prims, atlas, side, high }
}

/// Skin weights and what kind of fur, per vertex of the net.
fn net_weights(blobs: &[Blob], net: &Net) -> (Vec<[f32; JOINT_COUNT]>, Vec<[f32; NK]>) {
    let mut dense: Vec<[f32; JOINT_COUNT]> = Vec::with_capacity(net.pos.len());
    let mut kinds: Vec<[f32; NK]> = Vec::with_capacity(net.pos.len());
    for &p in &net.pos {
        let made = makers(blobs, p);
        let total: f32 = made.iter().map(|e| e.1).sum::<f32>().max(1e-6);
        let mut w = [0f32; JOINT_COUNT];
        let mut kind = [0f32; NK];
        for &(i, e) in &made {
            kind[blobs[i].kind] += e / total;
            for (j, x) in (blobs[i].w)(p) {
                w[j] += x * e / total;
            }
        }
        if made.is_empty() {
            w[PELVIS] = 1.0;
            kind[K_BODY] = 1.0;
        }
        dense.push(w);
        kinds.push(kind);
    }
    (dense, kinds)
}

/// The stifle travels forward under the flank when the leg swings: the
/// skin of the belly and flank round it goes with the thigh bone (a web
/// of skin, not a knee poking through the side).
fn stifle_web(net: &Net, dense: &mut [[f32; JOINT_COUNT]]) {
    for (p, w) in net.pos.iter().zip(dense.iter_mut()) {
        for leg in [2usize, 3] {
            let stifle = rest(leg_joint(leg, 1));
            if p.x * leg_side(leg) < 0.004 {
                continue;
            }
            let lower: f32 = (1..4).map(|k| w[leg_joint(leg, k)]).sum();
            let pull = 0.68 * sstep(0.135, 0.0, p.distance(stifle)) * (1.0 - lower).max(0.0);
            if pull > 0.0 {
                let bone = leg_joint(leg, 0);
                let kept = w[bone];
                for x in w.iter_mut() {
                    *x *= 1.0 - pull;
                }
                w[bone] = kept * (1.0 - pull) + pull;
            }
        }
    }
}

/// Spread the weights over the skin (each vertex towards the mean of
/// its neighbours, many times): where the haunch meets the flank, the
/// shoulder the ribs, a leg its next bone, the skin then stretches over
/// a few centimetres instead of tearing along a line.
fn smooth_weights(net: &Net, dense: &mut [[f32; JOINT_COUNT]]) {
    let mut near: Vec<Vec<u32>> = vec![Vec::new(); net.pos.len()];
    for q in &net.quads {
        for k in 0..4 {
            let (a, b) = (q[k], q[(k + 1) % 4]);
            if !near[a as usize].contains(&b) {
                near[a as usize].push(b);
            }
            if !near[b as usize].contains(&a) {
                near[b as usize].push(a);
            }
        }
    }
    for _ in 0..SMOOTH_WEIGHTS {
        let before = dense.to_vec();
        for (v, list) in near.iter().enumerate() {
            if list.is_empty() {
                continue;
            }
            let mut mean = [0f32; JOINT_COUNT];
            for &o in list {
                for j in 0..JOINT_COUNT {
                    mean[j] += before[o as usize][j];
                }
            }
            for j in 0..JOINT_COUNT {
                dense[v][j] = 0.5 * before[v][j] + 0.5 * mean[j] / list.len() as f32;
            }
        }
    }
}

/// The four strongest weights per vertex, once the upper eyelids are in:
/// skin above an eye follows its lid joint.
fn eyelid_skin(net: &Net, dense: &[[f32; JOINT_COUNT]]) -> Vec<([u16; 4], [f32; 4])> {
    let mut skin = Vec::with_capacity(net.pos.len());
    for (&p, w) in net.pos.iter().zip(dense) {
        let mut w: Vec<(usize, f32)> = w.iter().enumerate().filter(|e| *e.1 > 0.004).map(|e| (e.0, *e.1)).collect();
        // The upper eyelids: skin above an eye follows its lid joint.
        for (s, lid) in [(1.0f32, EYE_L), (-1.0, EYE_R)] {
            let c = eye(s);
            let d = p - c;
            let near = sstep(EYE_R_BALL * 2.0, EYE_R_BALL * 1.38, d.length());
            let above = sstep(-0.0015, 0.003, d.y + 0.25 * d.z.min(0.0));
            let t = near * above * if d.z > -0.002 { 1.0 } else { 0.0 };
            if t > 0.0 {
                for e in &mut w {
                    e.1 *= 1.0 - t;
                }
                w.push((lid, t));
            }
        }
        skin.push(top4(w));
    }
    skin
}

/// The atlas: the runs of quads from the top, then the parts' rectangles.
/// Returns the runs' places, the parts' corners and the atlas height.
fn place_atlas(runs: &[usize], extra: &[Part], side: u32) -> (Vec<(usize, usize, u32, u32)>, Vec<(u32, u32)>, u32) {
    let (placed, mut y) = place_runs(runs, side);
    let mut rects = Vec::new();
    let (mut x, mut shelf) = (0u32, 0u32);
    for part in extra {
        let (w, h) = (part.tex.0 + 2 * PAD, part.tex.1 + 2 * PAD);
        if x + w > side {
            x = 0;
            y += shelf;
            shelf = 0;
        }
        rects.push((x + PAD, y + PAD));
        x += w;
        shelf = shelf.max(h);
    }
    (placed, rects, (y + shelf).next_power_of_two().max(256))
}

/// One texel of the atlas (`side` texels wide), opaque.
fn put_texel(atlas: &mut [u8], side: u32, x: u32, y: u32, c: Vec3) {
    let c = c.clamp(Vec3::ZERO, Vec3::ONE);
    let o = ((y * side + x) * 4) as usize;
    atlas[o] = (c.x * 255.0).round() as u8;
    atlas[o + 1] = (c.y * 255.0).round() as u8;
    atlas[o + 2] = (c.z * 255.0).round() as u8;
    atlas[o + 3] = 255;
}

/// One run of quads of the net: its strip of vertices and triangles (in
/// the nose's primitive when it is mostly nose) and its texels.
fn paint_run(net: &Net, kinds: &[[f32; NK]], skin: &[([u16; 4], [f32; 4])], run: (usize, usize, u32, u32), prims: &mut [Prim; 3], atlas: &mut [u8], (side, high): (u32, u32)) {
    let (first, len, x0, y0) = run;
    let nose: f32 = (first..first + len).flat_map(|q| net.quads[q]).map(|v| kinds[v as usize][K_NOSE]).sum::<f32>() / (4 * len) as f32;
    let prim = &mut prims[if nose > 0.5 { 2 } else { 0 }];
    let base = prim.vertices.len() as u32;
    let uv = |col: u32, bottom: bool| Vec2::new((x0 as f32 + 3.0 * col as f32 + 0.5) / side as f32, (y0 as f32 + if bottom { 3.5 } else { 0.5 }) / high as f32);
    let mut push = |v: u32, col: u32, bottom: bool| {
        let (joints, weights) = skin[v as usize];
        prim.vertices.push(Vertex { p: net.pos[v as usize], n: net.nrm[v as usize], uv: uv(col, bottom), joints, weights });
    };
    let q0 = net.quads[first];
    push(q0[0], 0, false);
    push(q0[1], 0, true);
    for m in 0..len {
        let q = net.quads[first + m];
        push(q[3], m as u32 + 1, false);
        push(q[2], m as u32 + 1, true);
    }
    for m in 0..len as u32 {
        let q = net.quads[first + m as usize];
        let c = [base + 2 * m, base + 2 * m + 1, base + 2 * m + 3, base + 2 * m + 2];
        let [p0, p1, p2, p3] = q.map(|v| net.pos[v as usize]);
        let face = (p1 - p0).cross(p2 - p0) + (p2 - p0).cross(p3 - p0);
        let n: Vec3 = q.iter().map(|&v| net.nrm[v as usize]).sum();
        let tris = if face.dot(n) >= 0.0 { [[c[0], c[1], c[2]], [c[0], c[2], c[3]]] } else { [[c[0], c[2], c[1]], [c[0], c[3], c[2]]] };
        for t in tris {
            prim.indices.extend_from_slice(&t);
        }
        // This quad's texels (the column it shares with the next
        // quad is painted by both, the same).
        for ty in 0..4u32 {
            for tx in 0..4u32 {
                let (fu, fv) = (tx as f32 / 3.0, ty as f32 / 3.0);
                put_texel(atlas, side, x0 + 3 * m + tx, y0 + ty, fur_texel(net, kinds, q, fu, fv));
            }
        }
    }
    pad_run(atlas, side, (x0, y0), len);
}

/// The fur colour at (fu, fv) across quad `q` of the net, blended from the
/// kinds of fur at its corners.
fn fur_texel(net: &Net, kinds: &[[f32; NK]], q: [u32; 4], fu: f32, fv: f32) -> Vec3 {
    let [p0, p1, p2, p3] = q.map(|v| net.pos[v as usize]);
    let l = |a: Vec3, b: Vec3, c: Vec3, d: Vec3| (a + (d - a) * fu) * (1.0 - fv) + (b + (c - b) * fu) * fv;
    let p = l(p0, p1, p2, p3);
    let [n0, n1, n2, n3] = q.map(|v| net.nrm[v as usize]);
    let nn = l(n0, n1, n2, n3).normalize_or(Vec3::Y);
    let mut kind = [0f32; NK];
    for (corner, wt) in q.iter().zip([(1.0 - fu) * (1.0 - fv), (1.0 - fu) * fv, fu * fv, fu * (1.0 - fv)]) {
        for k in 0..NK {
            kind[k] += kinds[*corner as usize][k] * wt;
        }
    }
    let mut c = Vec3::ZERO;
    let mut total = 0.0;
    for (k, wt) in kind.iter().enumerate() {
        if *wt > 0.03 {
            c += fur(k, p, nn) * *wt;
            total += wt;
        }
    }
    c / total.max(1e-6)
}

/// The margins of a run of `len` quads at (x0, y0) repeat the edge texels.
fn pad_run(atlas: &mut [u8], side: u32, (x0, y0): (u32, u32), len: usize) {
    let wide = 3 * len as u32 + 1;
    let mut copy = |from: (u32, u32), to: (u32, u32)| {
        let (a, b) = (((from.1 * side + from.0) * 4) as usize, ((to.1 * side + to.0) * 4) as usize);
        atlas.copy_within(a..a + 4, b);
    };
    for x in x0..x0 + wide {
        copy((x, y0), (x, y0 - 1));
        copy((x, y0), (x, y0 - 2));
        copy((x, y0 + 3), (x, y0 + 4));
        copy((x, y0 + 3), (x, y0 + 5));
    }
    for y in y0 - 2..y0 + 6 {
        copy((x0, y), (x0 - 1, y));
        copy((x0 + wide - 1, y), (x0 + wide, y));
    }
}

/// A part's grid of vertices and triangles, its texels at (rx, ry).
fn part_mesh(part: &Part, (rx, ry): (u32, u32), prim: &mut Prim, (side, high): (u32, u32)) {
    let (tw, th) = part.tex;
    let uv_of = |u: f32, v: f32| Vec2::new((rx as f32 + 0.5 + u * (tw - 1) as f32) / side as f32, (ry as f32 + 0.5 + v * (th - 1) as f32) / high as f32);
    let (pos, nrm) = grid(part);
    let first = prim.vertices.len() as u32;
    let (nu, nv) = (part.nu, part.nv);
    for i in 0..=nu {
        for j in 0..=nv {
            let k = i * nv + (j % nv);
            let mut joints = [0u16; 4];
            joints[0] = part.joint as u16;
            prim.vertices.push(Vertex {
                p: pos[k],
                n: nrm[k],
                uv: uv_of(i as f32 / nu as f32, j as f32 / nv as f32),
                joints,
                weights: [1.0, 0.0, 0.0, 0.0],
            });
        }
    }
    let row = (nv + 1) as u32;
    for i in 0..nu as u32 {
        for j in 0..nv as u32 {
            let a = first + i * row + j;
            let (b, c, d) = (a + row, a + row + 1, a + 1);
            for tri in [[a, b, c], [a, c, d]] {
                let [p0, p1, p2] = tri.map(|t| prim.vertices[t as usize].p);
                let face = (p1 - p0).cross(p2 - p0);
                if face.length_squared() < 1e-18 {
                    continue;
                }
                let n: Vec3 = tri.iter().map(|&t| prim.vertices[t as usize].n).sum();
                if face.dot(n) >= 0.0 {
                    prim.indices.extend_from_slice(&tri);
                } else {
                    prim.indices.extend_from_slice(&[tri[0], tri[2], tri[1]]);
                }
            }
        }
    }
}

/// A part's texels (eye or plain), with their margin, at (rx, ry).
fn paint_part(part: &Part, (rx, ry): (u32, u32), atlas: &mut [u8], side: u32) {
    let (tw, th) = part.tex;
    for ty in 0..th + 2 * PAD {
        let v = ((ty as f32 - PAD as f32) / (th - 1) as f32).clamp(0.0, 1.0);
        for tx in 0..tw + 2 * PAD {
            let u = ((tx as f32 - PAD as f32) / (tw - 1) as f32).clamp(0.0, 1.0);
            let c = if part.eye { eye_colour(u, v) } else { Vec3::new(0.95, 0.94, 0.91) };
            put_texel(atlas, side, rx - PAD + tx, ry - PAD + ty, c);
        }
    }
}

fn png(rgba: &[u8], side: u32, high: u32) -> Vec<u8> {
    use image::ImageEncoder;
    let mut out = Vec::new();
    let encoder = image::codecs::png::PngEncoder::new_with_quality(
        &mut out,
        image::codecs::png::CompressionType::Fast,
        image::codecs::png::FilterType::Sub,
    );
    let _ = encoder.write_image(rgba, side, high, image::ExtendedColorType::Rgba8);
    out
}

/// The cat as a skinned VRM 1.0 GLB (built once, then shared).
pub fn cat_glb() -> &'static [u8] {
    static GLB: OnceLock<Vec<u8>> = OnceLock::new();
    GLB.get_or_init(|| {
        let built = build();
        write_glb(&built)
    })
}

/// The cat as a model, ready for upload.
pub fn cat_model() -> crate::Res<crate::model::Model> {
    crate::model::load_bytes(cat_glb().to_vec(), "pet-cat.glb")
}

fn write_glb(built: &Built) -> Vec<u8> {
    let mut bin: Vec<u8> = Vec::new();
    let mut views = Vec::new();
    let mut accessors = Vec::new();
    let mut view = |bin: &mut Vec<u8>, bytes: &[u8], target: Option<u32>| -> usize {
        while bin.len() % 4 != 0 {
            bin.push(0);
        }
        let mut v = json!({"buffer": 0, "byteOffset": bin.len(), "byteLength": bytes.len()});
        if let Some(t) = target {
            v["target"] = json!(t);
        }
        bin.extend_from_slice(bytes);
        views.push(v);
        views.len() - 1
    };
    let mut primitives = Vec::new();
    for (m, prim) in built.prims.iter().enumerate() {
        if prim.indices.is_empty() {
            continue;
        }
        let f32s = |f: &dyn Fn(&Vertex) -> Vec<f32>| -> Vec<u8> {
            prim.vertices.iter().flat_map(|v| f(v)).flat_map(f32::to_le_bytes).collect()
        };
        let (mut lo, mut hi) = (Vec3::splat(f32::MAX), Vec3::splat(f32::MIN));
        for v in &prim.vertices {
            lo = lo.min(v.p);
            hi = hi.max(v.p);
        }
        let n = prim.vertices.len();
        let pv = view(&mut bin, &f32s(&|v| v.p.to_array().to_vec()), Some(34962));
        accessors.push(json!({"bufferView": pv, "componentType": 5126, "count": n, "type": "VEC3",
            "min": lo.to_array(), "max": hi.to_array()}));
        let pos = accessors.len() - 1;
        let nv = view(&mut bin, &f32s(&|v| v.n.to_array().to_vec()), Some(34962));
        accessors.push(json!({"bufferView": nv, "componentType": 5126, "count": n, "type": "VEC3"}));
        let nrm = accessors.len() - 1;
        let tv = view(&mut bin, &f32s(&|v| v.uv.to_array().to_vec()), Some(34962));
        accessors.push(json!({"bufferView": tv, "componentType": 5126, "count": n, "type": "VEC2"}));
        let uv = accessors.len() - 1;
        let jb: Vec<u8> = prim.vertices.iter().flat_map(|v| v.joints).flat_map(u16::to_le_bytes).collect();
        let jv = view(&mut bin, &jb, Some(34962));
        accessors.push(json!({"bufferView": jv, "componentType": 5123, "count": n, "type": "VEC4"}));
        let jo = accessors.len() - 1;
        let wv = view(&mut bin, &f32s(&|v| v.weights.to_vec()), Some(34962));
        accessors.push(json!({"bufferView": wv, "componentType": 5126, "count": n, "type": "VEC4"}));
        let we = accessors.len() - 1;
        let ib: Vec<u8> = prim.indices.iter().flat_map(|i| i.to_le_bytes()).collect();
        let iv = view(&mut bin, &ib, Some(34963));
        accessors.push(json!({"bufferView": iv, "componentType": 5125, "count": prim.indices.len(), "type": "SCALAR"}));
        let ix = accessors.len() - 1;
        primitives.push(json!({"attributes": {"POSITION": pos, "NORMAL": nrm, "TEXCOORD_0": uv, "JOINTS_0": jo, "WEIGHTS_0": we},
            "indices": ix, "material": m}));
    }
    let ibm: Vec<u8> = (0..JOINT_COUNT)
        .flat_map(|j| Mat4::from_translation(-rest(j)).to_cols_array())
        .flat_map(f32::to_le_bytes)
        .collect();
    let ibv = view(&mut bin, &ibm, None);
    accessors.push(json!({"bufferView": ibv, "componentType": 5126, "count": JOINT_COUNT, "type": "MAT4"}));
    let ibm_acc = accessors.len() - 1;
    let image_view = view(&mut bin, &png(&built.atlas, built.side, built.high), None);

    let mut nodes: Vec<serde_json::Value> =
        (0..JOINT_COUNT).map(|j| json!({"name": joint_name(j), "translation": rest(j).to_array()})).collect();
    nodes.push(json!({"name": "Cat", "mesh": 0, "skin": 0}));
    let material = |name: &str, rough: f32| {
        json!({"name": name, "pbrMetallicRoughness": {"baseColorTexture": {"index": 0},
            "baseColorFactor": [1.0, 1.0, 1.0, 1.0], "metallicFactor": 0.0, "roughnessFactor": rough}})
    };
    let doc = json!({
        "asset": {"version": "2.0", "generator": "Yugodo"},
        "extensionsUsed": ["VRMC_vrm"],
        "extensions": {"VRMC_vrm": {
            "specVersion": "1.0",
            "meta": {"name": "Cat (mackerel tabby)", "version": "2", "authors": ["Yugodo (procedural)"],
                     "licenseUrl": "https://vrm.dev/licenses/1.0/"},
            "humanoid": {"humanBones": {
                "hips": {"node": PELVIS}, "spine": {"node": SPINE1}, "chest": {"node": CHEST},
                "neck": {"node": NECK1}, "head": {"node": HEAD}}}
        }},
        "scene": 0,
        "scenes": [{"nodes": (0..nodes.len()).collect::<Vec<_>>()}],
        "nodes": nodes,
        "meshes": [{"name": "Cat", "primitives": primitives}],
        "skins": [{"joints": (0..JOINT_COUNT).collect::<Vec<_>>(), "inverseBindMatrices": ibm_acc}],
        "materials": [material("cat_fur", 0.86), material("cat_eye", 0.06), material("cat_nose", 0.28)],
        "samplers": [{"magFilter": 9729, "minFilter": 9987, "wrapS": 33071, "wrapT": 33071}],
        "images": [{"bufferView": image_view, "mimeType": "image/png"}],
        "textures": [{"sampler": 0, "source": 0}],
        "accessors": accessors,
        "bufferViews": views,
        "buffers": [{"byteLength": bin.len()}],
    });
    let mut json_bytes = serde_json::to_vec(&doc).unwrap_or_default();
    while json_bytes.len() % 4 != 0 {
        json_bytes.push(b' ');
    }
    while bin.len() % 4 != 0 {
        bin.push(0);
    }
    let total = 12 + 8 + json_bytes.len() + 8 + bin.len();
    let mut out = Vec::with_capacity(total);
    out.extend_from_slice(b"glTF");
    out.extend_from_slice(&2u32.to_le_bytes());
    out.extend_from_slice(&(total as u32).to_le_bytes());
    out.extend_from_slice(&(json_bytes.len() as u32).to_le_bytes());
    out.extend_from_slice(b"JSON");
    out.extend_from_slice(&json_bytes);
    out.extend_from_slice(&(bin.len() as u32).to_le_bytes());
    out.extend_from_slice(b"BIN\0");
    out.extend_from_slice(&bin);
    out
}

// ---------------------------------------------------------------------------
// Posing: a few numbers per pose, blended, then the skeleton (legs by IK).

/// A body pose in cat space. Angles in radians: pitch + is nose down, yaw +
/// turns left, roll + lifts the left side, tail lift + raises it.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Pose {
    pub pelvis: Vec3,
    pub pelvis_pitch: f32,
    pub pelvis_roll: f32,
    pub pelvis_yaw: f32,
    /// Bend of the whole spine from the pelvis to the chest.
    pub spine_pitch: f32,
    pub spine_yaw: f32,
    pub spine_roll: f32,
    pub neck_pitch: f32,
    pub neck_yaw: f32,
    pub head_pitch: f32,
    pub head_yaw: f32,
    pub head_roll: f32,
    /// Mouth open 0..1.
    pub jaw: f32,
    /// The tail: lift at its root, bend per segment after it, extra bend
    /// per segment of the last three, sideways sweep per segment, how far
    /// it waves, and a sideways turn per segment on top (follow-through).
    pub tail_lift: f32,
    pub tail_bend: f32,
    pub tail_tip: f32,
    pub tail_side: f32,
    pub tail_wave: f32,
    pub tail_sway: [f32; TAIL_SEGMENTS],
    /// Ear swivel back (0 forward, 1 flat), left and right.
    pub ears: [f32; 2],
    /// Eyes open 0..1, left and right.
    pub eyes: [f32; 2],
    /// Whiskers forward (+) or back (−).
    pub whiskers: f32,
    /// Shoulder blades pushed up past the back (0..1), left and right.
    pub scapula: [f32; 2],
    /// Where the ball of each paw is (cat space) and how far the wrist /
    /// hock is rolled forward over the toes (+: heel up, as in a step; −:
    /// the hind foot flat on the floor, as in sitting).
    pub feet: [Vec3; 4],
    pub paw_pitch: [f32; 4],
    /// 0: paws level with the floor; 1: they turn with the body (lying on
    /// its side).
    pub limp: f32,
}

impl Pose {
    pub fn stand() -> Pose {
        Pose {
            pelvis: Vec3::ZERO,
            pelvis_pitch: 0.0,
            pelvis_roll: 0.0,
            pelvis_yaw: 0.0,
            spine_pitch: 0.0,
            spine_yaw: 0.0,
            spine_roll: 0.0,
            neck_pitch: 0.0,
            neck_yaw: 0.0,
            head_pitch: 0.0,
            head_yaw: 0.0,
            head_roll: 0.0,
            jaw: 0.0,
            tail_lift: -0.38,
            tail_bend: -0.05,
            tail_tip: 0.2,
            tail_side: 0.0,
            tail_wave: 0.03,
            tail_sway: [0.0; TAIL_SEGMENTS],
            ears: [0.0; 2],
            // Relaxed: the upper lids rest a little over the eyes.
            eyes: [0.72; 2],
            whiskers: 0.0,
            scapula: [0.0; 2],
            feet: [0, 1, 2, 3].map(rest_contact),
            paw_pitch: [0.0; 4],
            limp: 0.0,
        }
    }

    /// Walking: the tail carried level with a lifted tip (higher at a trot),
    /// the head a little forward and low.
    pub fn walk(trot: f32) -> Pose {
        Pose {
            tail_lift: 0.62 + 0.2 * trot,
            tail_bend: -0.11 + 0.02 * trot,
            tail_tip: 0.30,
            tail_wave: 0.07,
            neck_pitch: 0.10 + 0.08 * trot,
            head_pitch: -0.02 - 0.06 * trot,
            ..Pose::stand()
        }
    }

    /// Sitting on the haunches, front legs straight, tail round the paws.
    pub fn sit() -> Pose {
        let s = Pose::stand();
        Pose {
            pelvis: Vec3::new(0.0, -0.150, 0.040),
            pelvis_pitch: -0.88,
            spine_pitch: 0.58,
            neck_pitch: 0.10,
            head_pitch: 0.20,
            tail_lift: 0.5,
            tail_bend: 0.0,
            tail_tip: 0.0,
            tail_side: 0.36,
            tail_wave: 0.015,
            feet: [
                Vec3::new(0.030, 0.0, 0.082),
                Vec3::new(-0.030, 0.0, 0.082),
                Vec3::new(0.066, 0.0, -0.004),
                Vec3::new(-0.066, 0.0, -0.004),
            ],
            paw_pitch: [0.0, 0.0, -1.22, -1.22],
            ..s
        }
    }

    /// Lying belly down like a sphinx: forearms flat ahead, hind feet
    /// folded under the haunches.
    pub fn loaf() -> Pose {
        let s = Pose::stand();
        Pose {
            pelvis: Vec3::new(0.0, -0.136, 0.0),
            pelvis_pitch: -0.10,
            spine_pitch: 0.06,
            neck_pitch: -0.38,
            head_pitch: 0.40,
            tail_lift: -0.05,
            tail_bend: 0.0,
            tail_tip: 0.0,
            tail_side: 0.3,
            tail_wave: 0.012,
            eyes: [0.65; 2],
            feet: [
                Vec3::new(0.036, 0.0, 0.150),
                Vec3::new(-0.036, 0.0, 0.150),
                Vec3::new(0.068, 0.0, -0.050),
                Vec3::new(-0.068, 0.0, -0.050),
            ],
            paw_pitch: [-0.25, -0.25, -1.22, -1.22],
            ..s
        }
    }

    /// Curled up asleep: body bent round, head down by the tail.
    pub fn sleep() -> Pose {
        Pose {
            pelvis_yaw: -0.35,
            pelvis_roll: 0.2,
            spine_yaw: 1.05,
            neck_pitch: 0.35,
            neck_yaw: 0.7,
            head_pitch: 0.2,
            head_roll: 0.3,
            tail_side: 0.36,
            tail_wave: 0.0,
            ears: [0.2; 2],
            eyes: [0.0; 2],
            ..Pose::loaf()
        }
    }

    /// Flopped on its right side, legs out, head up.
    pub fn side() -> Pose {
        let s = Pose::stand();
        Pose {
            pelvis: Vec3::new(-0.01, -0.158, 0.0),
            pelvis_roll: 1.38,
            spine_roll: -0.25,
            spine_yaw: 0.0,
            spine_pitch: 0.12,
            neck_pitch: -0.25,
            neck_yaw: -0.1,
            head_roll: -0.75,
            head_pitch: 0.1,
            tail_lift: 0.1,
            tail_bend: 0.06,
            tail_tip: 0.0,
            tail_side: 0.0,
            tail_wave: 0.02,
            eyes: [0.75; 2],
            feet: [
                Vec3::new(0.150, 0.085, 0.130),
                Vec3::new(0.175, 0.022, 0.160),
                Vec3::new(0.165, 0.090, -0.120),
                Vec3::new(0.185, 0.022, -0.085),
            ],
            paw_pitch: [0.5, 0.35, 0.25, 0.2],
            limp: 1.0,
            ..s
        }
    }

    /// Front legs far forward, chest down, rear up.
    pub fn stretch() -> Pose {
        let s = Pose::stand();
        Pose {
            pelvis: Vec3::new(0.0, 0.012, -0.012),
            pelvis_pitch: 0.52,
            spine_pitch: -0.25,
            neck_pitch: -0.5,
            head_pitch: 0.12,
            jaw: 0.0,
            tail_lift: 1.1,
            tail_bend: 0.02,
            tail_tip: -0.15,
            ears: [0.4; 2],
            eyes: [0.25; 2],
            feet: [Vec3::new(0.036, 0.0, 0.215), Vec3::new(-0.036, 0.0, 0.215), s.feet[2], s.feet[3]],
            ..s
        }
    }

    pub fn lerp(&self, o: &Pose, t: f32) -> Pose {
        let l = |a: f32, b: f32| a + (b - a) * t;
        let mut feet = self.feet;
        let mut paw = self.paw_pitch;
        for i in 0..4 {
            feet[i] = self.feet[i].lerp(o.feet[i], t);
            paw[i] = l(self.paw_pitch[i], o.paw_pitch[i]);
        }
        let mut sway = self.tail_sway;
        for i in 0..TAIL_SEGMENTS {
            sway[i] = l(self.tail_sway[i], o.tail_sway[i]);
        }
        Pose {
            pelvis: self.pelvis.lerp(o.pelvis, t),
            pelvis_pitch: l(self.pelvis_pitch, o.pelvis_pitch),
            pelvis_roll: l(self.pelvis_roll, o.pelvis_roll),
            pelvis_yaw: l(self.pelvis_yaw, o.pelvis_yaw),
            spine_pitch: l(self.spine_pitch, o.spine_pitch),
            spine_yaw: l(self.spine_yaw, o.spine_yaw),
            spine_roll: l(self.spine_roll, o.spine_roll),
            neck_pitch: l(self.neck_pitch, o.neck_pitch),
            neck_yaw: l(self.neck_yaw, o.neck_yaw),
            head_pitch: l(self.head_pitch, o.head_pitch),
            head_yaw: l(self.head_yaw, o.head_yaw),
            head_roll: l(self.head_roll, o.head_roll),
            jaw: l(self.jaw, o.jaw),
            tail_lift: l(self.tail_lift, o.tail_lift),
            tail_bend: l(self.tail_bend, o.tail_bend),
            tail_tip: l(self.tail_tip, o.tail_tip),
            tail_side: l(self.tail_side, o.tail_side),
            tail_wave: l(self.tail_wave, o.tail_wave),
            tail_sway: sway,
            ears: [l(self.ears[0], o.ears[0]), l(self.ears[1], o.ears[1])],
            eyes: [l(self.eyes[0], o.eyes[0]), l(self.eyes[1], o.eyes[1])],
            whiskers: l(self.whiskers, o.whiskers),
            scapula: [l(self.scapula[0], o.scapula[0]), l(self.scapula[1], o.scapula[1])],
            feet,
            paw_pitch: paw,
            limp: l(self.limp, o.limp),
        }
    }
}

fn rx(a: f32) -> Quat {
    Quat::from_rotation_x(a)
}
fn ry(a: f32) -> Quat {
    Quat::from_rotation_y(a)
}
fn rz(a: f32) -> Quat {
    Quat::from_rotation_z(a)
}

/// Knee / elbow by the law of cosines, bending towards `pole`.
fn two_bone(a: Vec3, t: Vec3, l1: f32, l2: f32, pole: Vec3) -> (Vec3, Vec3) {
    let to = t - a;
    let d = to.length().clamp((l1 - l2).abs() + 1e-4, l1 + l2 - 1e-4);
    let dir = to.normalize_or(-Vec3::Y);
    let x = (l1 * l1 - l2 * l2 + d * d) / (2.0 * d);
    let h = (l1 * l1 - x * x).max(0.0).sqrt();
    let n = (pole - dir * pole.dot(dir)).normalize_or(Vec3::Z);
    (a + dir * x + n * h, a + dir * d)
}

/// The turn that takes `from` (already turned by `base`) onto `to`, after `base`.
fn aim(base: Quat, rest_dir: Vec3, to: Vec3) -> Quat {
    (Quat::from_rotation_arc((base * rest_dir).normalize_or(Vec3::NEG_Y), to.normalize_or(Vec3::NEG_Y)) * base).normalize()
}

/// Joint matrices in cat space (joint frame → cat space; the rest frame of
/// every joint is unturned at its rest position) and where the ball of
/// each paw really ended up.
pub fn skeleton(p: &Pose, tail_phase: f32) -> ([Mat4; JOINT_COUNT], [Vec3; 4]) {
    let mut m = [Mat4::IDENTITY; JOINT_COUNT];
    let child = |m: &[Mat4; JOINT_COUNT], parent: usize, j: usize, q: Quat| {
        m[parent] * Mat4::from_rotation_translation(q, rest(j) - rest(parent))
    };
    m[PELVIS] = Mat4::from_rotation_translation(
        ry(p.pelvis_yaw) * rx(p.pelvis_pitch) * rz(p.pelvis_roll),
        rest(PELVIS) + p.pelvis,
    );
    let s = ry(p.spine_yaw / 5.0) * rx(p.spine_pitch / 5.0) * rz(p.spine_roll / 5.0);
    for j in SPINE1..=CHEST {
        m[j] = child(&m, j - 1, j, s);
    }
    let n = ry(p.neck_yaw / 2.0) * rx(p.neck_pitch / 2.0);
    m[NECK1] = child(&m, CHEST, NECK1, n);
    m[NECK2] = child(&m, NECK1, NECK2, n);
    m[HEAD] = child(&m, NECK2, HEAD, ry(p.head_yaw) * rx(p.head_pitch) * rz(p.head_roll));
    m[JAW] = child(&m, HEAD, JAW, rx(p.jaw.clamp(0.0, 1.0) * 0.55));
    for (i, (ear, eye, whisk, ball)) in [(EAR_L, EYE_L, WHISK_L, EYEBALL_L), (EAR_R, EYE_R, WHISK_R, EYEBALL_R)].into_iter().enumerate() {
        let side = if i == 0 { 1.0 } else { -1.0 };
        let e = p.ears[i];
        m[ear] = child(&m, HEAD, ear, ry(side * e * 0.9) * rz(side * e * 0.5) * rx(-e * 0.3));
        // The lid slides down over the eyeball (and stands a little off it).
        let shut = 1.0 - p.eyes[i].clamp(0.0, 1.0);
        m[eye] = m[HEAD]
            * Mat4::from_translation(rest(eye) - rest(HEAD))
            * Mat4::from_quat(rx(shut * 1.62))
            * Mat4::from_scale(Vec3::splat(1.0 + 0.06 * shut));
        // ...and the eyeball draws back behind it.
        m[ball] = m[HEAD]
            * Mat4::from_translation(rest(ball) - rest(HEAD) - Vec3::Z * 0.0075 * smooth01((shut - 0.45) * 2.0))
            * Mat4::from_scale(Vec3::splat(1.0 - 0.3 * smooth01((shut - 0.45) * 2.0)));
        m[whisk] = child(&m, HEAD, whisk, ry(-side * p.whiskers * 0.35));
    }
    // Tail: a chain of turns from the pelvis, kept above the floor.
    let floor = 0.014;
    let (_, mut q, _) = m[PELVIS].to_scale_rotation_translation();
    let mut at = m[PELVIS].transform_point3(rest(TAIL0) - rest(PELVIS));
    for k in 0..TAIL_SEGMENTS {
        let f = k as f32 / (TAIL_SEGMENTS - 1) as f32;
        let wave = p.tail_wave * (tail_phase - k as f32 * 0.7).sin() * (0.25 + 0.75 * f);
        let lift = if k == 0 { p.tail_lift } else { p.tail_bend + if k + 3 >= TAIL_SEGMENTS { p.tail_tip } else { 0.0 } };
        let want = q * ry(p.tail_side + wave + p.tail_sway[k]) * rx(lift);
        let d0 = want * Vec3::NEG_Z;
        let mut d = d0;
        if at.y + d.y * TAIL_STEP < floor {
            d.y = ((floor - at.y) / TAIL_STEP).clamp(-1.0, 1.0);
            let h = (1.0 - d.y * d.y).max(0.0).sqrt();
            let xz = Vec2::new(d0.x, d0.z).normalize_or(Vec2::new(0.0, -1.0)) * h;
            d = Vec3::new(xz.x, d.y, xz.y);
        }
        q = (Quat::from_rotation_arc(d0, d) * want).normalize();
        m[TAIL0 + k] = Mat4::from_rotation_translation(q, at);
        at += d * TAIL_STEP;
    }
    // Legs. The toes stand on the paw's place; the wrist / hock is rolled
    // over them by the paw's pitch (and further, by itself, when the leg
    // would otherwise not reach); the two long bones are solved between
    // the shoulder / hip and the wrist / hock.
    let mut contacts = [Vec3::ZERO; 4];
    for leg in 0..4 {
        let front = is_front(leg);
        let n = leg_len(leg);
        let j = |k: usize| leg_joint(leg, k);
        let (top, mid, low, toe) = (j(n - 4), j(n - 3), j(n - 2), j(n - 1));
        let parent = if front { CHEST } else { PELVIS };
        let (_, parent_q, _) = m[parent].to_scale_rotation_translation();
        let foot_q = Quat::IDENTITY.slerp(parent_q, p.limp.clamp(0.0, 1.0));
        // Where the leg hangs from: the hip, or the shoulder on its blade.
        let mut base_q = parent_q;
        let a = if front {
            let rise = p.scapula[leg].clamp(0.0, 1.0) * 0.011;
            let blade = m[parent].transform_point3(rest(j(0)) - rest(parent)) + parent_q * Vec3::Y * rise;
            // The blade swings with the leg: forward when the paw is ahead.
            let wrist0 = p.feet[leg] + foot_q * (rest(low) - rest_contact(leg));
            let d = parent_q.inverse() * (wrist0 - blade);
            let r0 = rest(low) - rest(j(0));
            let swing = ((d.z.atan2(-d.y) - r0.z.atan2(-r0.y)) * 0.5).clamp(-0.5, 0.5);
            base_q = parent_q * rx(-swing);
            m[j(0)] = Mat4::from_rotation_translation(base_q, blade);
            blade + base_q * (rest(top) - rest(j(0)))
        } else {
            m[parent].transform_point3(rest(top) - rest(parent))
        };
        let (l1, l2) = (rest(mid).distance(rest(top)), rest(low).distance(rest(mid)));
        let reach = (l1 + l2) * 0.992;
        // The wrist / hock for a pitch of the foot.
        let foot = |pitch: f32| {
            // The toes curl down once the foot is well off its heel.
            let toe_q = foot_q * rx((pitch - 0.55).max(0.0) * 0.9);
            let toe_at = p.feet[leg] - toe_q * (rest_contact(leg) - rest(toe));
            let low_q = foot_q * rx(pitch);
            (toe_q, low_q, toe_at + low_q * (rest(low) - rest(toe)))
        };
        // Out of reach: roll the heel up (a paw left behind), or let the
        // wrist give a little (a front paw far ahead).
        let mut pitch = p.paw_pitch[leg];
        let (lo, hi) = (pitch.min(if front { -0.3 } else { 0.0 }), pitch.max(1.3));
        let mut tries = 0;
        let (toe_q, low_q, low_at) = loop {
            let now = foot(pitch);
            if now.2.distance(a) <= reach || tries >= 16 {
                break now;
            }
            let (up, down) = ((pitch + 0.06).min(hi), (pitch - 0.06).max(lo));
            pitch = if foot(up).2.distance(a) <= foot(down).2.distance(a) { up } else { down };
            tries += 1;
        };
        let rest_pole = {
            let axis = (rest(low) - rest(top)).normalize();
            let k = rest(mid) - rest(top);
            (k - axis * k.dot(axis)).normalize()
        };
        let (b, c) = two_bone(a, low_at, l1, l2, base_q * rest_pole);
        let r0 = aim(base_q, rest(mid) - rest(top), b - a);
        let r1 = aim(r0, rest(low) - rest(mid), c - b);
        m[top] = Mat4::from_rotation_translation(r0, a);
        m[mid] = Mat4::from_rotation_translation(r1, b);
        // If the leg is still too short the foot comes off its place.
        let toe_at = c + low_q * (rest(toe) - rest(low));
        m[low] = Mat4::from_rotation_translation(low_q, c);
        m[toe] = Mat4::from_rotation_translation(toe_q, toe_at);
        contacts[leg] = toe_at + toe_q * (rest_contact(leg) - rest(toe));
    }
    (m, contacts)
}

// ---------------------------------------------------------------------------
// Behaviour: wander the room on the roam grid, rest, groom, sleep.

use crate::roam::{Grid, Rect, forward, rand, range};

/// Walking and trotting speeds (m/s).
pub const WALK: f32 = 0.42;
pub const TROT: f32 = 1.0;
/// How far the cat keeps from props (its half width plus a little).
const PAD_PROPS: f32 = 0.13;
const PAD_PEOPLE: f32 = 0.3;
const PAD_MAIN: f32 = 0.45;

/// What the window gives the cat each frame (world metres; x, z on the floor).
pub struct Input<'a> {
    pub dt: f32,
    /// Floor footprints of the props (see [`crate::roam::footprints`]),
    /// without the cat bed.
    pub obstacles: &'a [Rect],
    /// Characters' feet and yaw (radians), the main character first if shown.
    pub people: &'a [(Vec2, f32)],
    /// The main character's feet and head.
    pub main: Option<(Vec2, Vec3)>,
    /// The camera's place on the floor (kept out of its line to the main character).
    pub camera: Option<Vec2>,
    /// The cat bed: centre on the floor and the height of its cushion.
    pub bed: Option<Vec3>,
    /// Rugs and mats to walk on: their footprint and the height of their
    /// top (see [`floor_patches`]).
    pub floors: &'a [(Rect, f32)],
    pub area: [f32; 4],
}

/// Floor coverings among a prop group's parts (placed by `matrix`): thin,
/// wide things lying on the floor (rugs, mats — top at most 6 cm up, at
/// least 30 cm each way), as footprint and top height. The cat's paws
/// stand on them.
pub fn floor_patches(parts: &[&crate::feature::Part], matrix: Mat4, out: &mut Vec<(Rect, f32)>) {
    for part in parts {
        let half = Vec3::from_array(part.size) * 0.5;
        let local = Mat4::from_rotation_translation(crate::feature::euler_quat(Vec3::from_array(part.rot)), Vec3::from_array(part.pos));
        let m = matrix * local;
        let (mut lo, mut hi) = (Vec3::splat(f32::MAX), Vec3::splat(f32::MIN));
        for i in 0..8 {
            let c = Vec3::new(if i & 1 == 0 { -half.x } else { half.x }, if i & 2 == 0 { -half.y } else { half.y }, if i & 4 == 0 { -half.z } else { half.z });
            let p = m.transform_point3(c);
            lo = lo.min(p);
            hi = hi.max(p);
        }
        if lo.is_finite() && hi.is_finite() && hi.y > 0.002 && hi.y <= 0.06 && lo.y > -0.05 && hi.x - lo.x > 0.3 && hi.z - lo.z > 0.3 {
            out.push(([lo.x, hi.x, lo.z, hi.z], hi.y));
        }
    }
}

/// Height of the floor at (x, z): the top of the highest covering there,
/// ramping up over the last 3 cm inside its edge.
fn ground_at(floors: &[(Rect, f32)], x: f32, z: f32) -> f32 {
    let mut y = 0.0f32;
    for (r, top) in floors {
        let inside = (x - r[0]).min(r[1] - x).min(z - r[2]).min(r[3] - z);
        if inside > 0.0 {
            y = y.max(top * smooth01(inside / 0.03));
        }
    }
    y
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Act {
    Stand,
    Sit,
    Groom,
    Stretch,
    Loaf,
    Sleep,
    /// Flopped on its side.
    Side,
    Rub,
}

impl Act {
    pub fn name(self) -> &'static str {
        match self {
            Act::Stand => "stand",
            Act::Sit => "sit",
            Act::Groom => "groom",
            Act::Stretch => "stretch",
            Act::Loaf => "loaf",
            Act::Sleep => "sleep",
            Act::Side => "side",
            Act::Rub => "rub",
        }
    }
    /// Standing on four legs (the gait places the paws).
    fn on_feet(self) -> bool {
        matches!(self, Act::Stand | Act::Rub)
    }
}

#[derive(Debug, Clone)]
enum Mode {
    /// Doing `act` here for `left` more seconds.
    Rest { left: f32 },
    /// Getting up, then walking the path; on arrival do `then` for `dur`.
    Travel { path: Vec<Vec2>, then: Act, dur: f32, hurry: bool, face: Option<Vec2>, rise: f32, stuck: f32, rub: Option<usize> },
    /// Walking round a character's legs, rubbing.
    Rub { centre: Vec2, angle: f32, dir: f32, left: f32, approach: bool },
}

#[derive(Debug, Clone, Copy)]
struct Foot {
    planted: Vec3,
    from: Vec3,
    target: Vec3,
    /// Where the paw is now (world) and how far its heel is rolled up.
    cur: Vec3,
    flex: f32,
    swinging: bool,
    swing: f32,
}

#[derive(Debug, Clone)]
pub struct Pet {
    rng: u64,
    pub seed: u64,
    time: f32,
    pub pos: Vec2,
    pub y: f32,
    pub yaw: f32,
    pub speed: f32,
    act: Act,
    act_time: f32,
    mode: Mode,
    pose: Pose,
    gait_w: f32,
    trot_w: f32,
    phase: f32,
    tail_phase: f32,
    /// Sideways turn of each tail segment (it lags behind the hips).
    tail: [f32; TAIL_SEGMENTS],
    /// Turning speed (rad/s), the bend of the spine into the turn, velocity.
    yaw_rate: f32,
    bend: f32,
    vel: Vec2,
    /// How much of the walk's sway is on (0 standing, 1 walking).
    stride_w: f32,
    feet: [Foot; 4],
    look: Option<Vec3>,
    look_left: f32,
    blink: (f32, f32, f32),
    ear: [(f32, f32); 2],
    since_sleep: f32,
    grid: Option<Grid>,
    props_grid: Option<Grid>,
    grid_key: Vec<Rect>,
    grid_clock: f32,
    /// Rugs and mats under the paws (from the last [`Input`]).
    floors: Vec<(Rect, f32)>,
    /// World joint palette (joint world × inverse bind), and paw bottoms.
    palette: Vec<Mat4>,
    pub contacts: [Vec3; 4],
    pub stance: [bool; 4],
}

/// Ground covered in one stride at speed `v`: about 0.33 m at an easy walk
/// (the hind paw then lands on the front paw's print), longer when faster.
pub fn stride_length(v: f32) -> f32 {
    // Faster than a walk the steps mostly get quicker, not longer.
    let walk = 0.155 + 0.33 * v.min(WALK);
    (walk + 0.19 * (v - WALK).max(0.0)).clamp(0.2, 0.42)
}

fn yaw_to(d: Vec2) -> f32 {
    d.x.atan2(d.y)
}

fn wrap(a: f32) -> f32 {
    (a + std::f32::consts::PI).rem_euclid(std::f32::consts::TAU) - std::f32::consts::PI
}

fn seg_dist(p: Vec2, a: Vec2, b: Vec2) -> f32 {
    let ab = b - a;
    let t = ((p - a).dot(ab) / ab.length_squared().max(1e-9)).clamp(0.0, 1.0);
    p.distance(a + ab * t)
}

impl Pet {
    /// A cat sitting at `pos`, facing `yaw`; everything it does follows from `seed`.
    pub fn new(seed: u64, pos: Vec2, yaw: f32) -> Pet {
        let mut rng = seed.wrapping_mul(0x9e3779b97f4a7c15) | 1;
        for _ in 0..4 {
            rand(&mut rng);
        }
        let root = Mat4::from_rotation_translation(ry(yaw), Vec3::new(pos.x, 0.0, pos.y));
        let feet = [0, 1, 2, 3].map(|l| {
            let w = root.transform_point3(rest_contact(l));
            Foot { planted: w, from: w, target: w, cur: w, flex: 0.0, swinging: false, swing: 0.0 }
        });
        let mut pet = Pet {
            rng,
            seed,
            time: 0.0,
            pos,
            y: 0.0,
            yaw,
            speed: 0.0,
            act: Act::Sit,
            act_time: 0.0,
            mode: Mode::Rest { left: 2.0 },
            pose: Pose::sit(),
            gait_w: 0.0,
            trot_w: 0.0,
            phase: 0.0,
            tail_phase: 0.0,
            tail: [0.0; TAIL_SEGMENTS],
            yaw_rate: 0.0,
            bend: 0.0,
            vel: Vec2::ZERO,
            stride_w: 0.0,
            feet,
            look: None,
            look_left: 1.0,
            blink: (3.0, 0.0, 0.16),
            ear: [(4.0, 0.0), (6.5, 0.0)],
            since_sleep: 60.0,
            grid: None,
            props_grid: None,
            grid_key: Vec::new(),
            grid_clock: 0.0,
            floors: Vec::new(),
            palette: vec![Mat4::IDENTITY; JOINT_COUNT],
            contacts: [Vec3::ZERO; 4],
            stance: [true; 4],
        };
        pet.pose_now(0.0, None);
        pet
    }

    pub fn act(&self) -> Act {
        self.act
    }

    /// For tests and renders: walk (or trot) straight to `goal`, then stand.
    pub fn walk_to(&mut self, goal: Vec2, hurry: bool) {
        self.mode = Mode::Travel { path: vec![goal], then: Act::Stand, dur: 5.0, hurry, face: None, rise: 0.0, stuck: 0.0, rub: None };
    }

    pub fn moving(&self) -> bool {
        matches!(self.mode, Mode::Travel { .. } | Mode::Rub { .. })
    }

    /// The joint palette for [`crate::render::Gpu::set_pose`].
    pub fn palette(&self) -> &[Mat4] {
        &self.palette
    }

    /// Where the cat stands: its place on the floor (or bed) and its facing.
    pub fn root_matrix(&self) -> Mat4 {
        self.root()
    }

    fn root(&self) -> Mat4 {
        Mat4::from_rotation_translation(ry(self.yaw), Vec3::new(self.pos.x, self.y, self.pos.y))
    }

    /// The room grid for the cat (props and people), rebuilt when they move.
    fn update_grid(&mut self, f: &Input) {
        self.grid_clock -= f.dt;
        let mut key: Vec<Rect> = f.obstacles.to_vec();
        key.push(f.area);
        if self.props_grid.is_none() || key != self.grid_key {
            let mut g = Grid::new(f.area);
            for r in f.obstacles {
                g.block_rect(*r, PAD_PROPS);
            }
            self.props_grid = Some(g);
            self.grid_key = key;
            self.grid_clock = 0.0;
        }
        if self.grid.is_none() || self.grid_clock <= 0.0 {
            self.grid_clock = 0.5;
            let mut g = self.props_grid.clone().unwrap_or_else(|| Grid::new(f.area));
            for (i, (at, _)) in f.people.iter().enumerate() {
                let main = i == 0 && f.main.is_some();
                g.block_disc(*at, if main { PAD_MAIN } else { PAD_PEOPLE });
            }
            self.grid = Some(g);
        }
    }

    /// Advance one frame.
    pub fn step(&mut self, f: &Input) {
        let dt = f.dt.clamp(0.0, 0.1);
        self.time += dt;
        self.act_time += dt;
        self.since_sleep += dt;
        self.update_grid(f);
        if self.floors != f.floors {
            self.floors = f.floors.to_vec();
        }
        let before = self.pos;
        let yaw_before = self.yaw;
        self.behave(f, dt);
        // Keep inside the room, whatever happened.
        let m = 0.1;
        self.pos.x = self.pos.x.clamp(f.area[0] + m, f.area[1] - m);
        self.pos.y = self.pos.y.clamp(f.area[2] + m, f.area[3] - m);
        let moved = self.pos.distance(before);
        // Lie on the bed cushion when sleeping there.
        let on_bed = f.bed.filter(|b| self.act == Act::Sleep && Vec2::new(b.x, b.z).distance(self.pos) < 0.2);
        // Otherwise the body rides at the height of the floor under it.
        let under = 0.5 * (self.floor_under(0) + self.floor_under(2));
        let y_want = on_bed.map_or(under, |b| b.y);
        self.y += (y_want - self.y) * (1.0 - (-dt * 6.0).exp());
        let turned = wrap(self.yaw - yaw_before);
        if dt > 0.0 {
            self.yaw_rate += (turned / dt - self.yaw_rate) * (1.0 - (-dt * 8.0).exp());
            self.vel += ((self.pos - before) / dt - self.vel) * (1.0 - (-dt * 12.0).exp());
            // The spine bends into a turn (the chest leads, the hips follow).
            let want = if self.act.on_feet() { (self.yaw_rate * 0.2).clamp(-0.42, 0.42) } else { 0.0 };
            self.bend += (want - self.bend) * (1.0 - (-dt * 5.0).exp());
        }
        self.gait(dt, moved, turned.abs());
        self.micro(f, dt);
        let look = self.look;
        self.pose_now(dt, look);
    }

    fn pick_point(&mut self, near: Option<Vec2>, f: &Input) -> Option<Vec2> {
        let grid = self.grid.as_ref()?;
        for _ in 0..16 {
            let p = match near {
                Some(c) => c + Vec2::new(range(&mut self.rng, -0.6, 0.6), range(&mut self.rng, -0.6, 0.6)),
                None => Vec2::new(range(&mut self.rng, f.area[0], f.area[1]), range(&mut self.rng, f.area[2], f.area[3])),
            };
            if grid.free(p) && (near.is_some() || p.distance(self.pos) > 0.6) {
                return Some(p);
            }
        }
        None
    }

    /// Cost of walking through the strip between the main character and the camera.
    fn path_to(&self, goal: Vec2, f: &Input) -> Option<Vec<Vec2>> {
        let grid = self.grid.as_ref()?;
        let line = f.main.map(|(m, _)| (m, f.camera.unwrap_or(m + Vec2::new(0.0, 2.5))));
        let extra = move |p: Vec2| match line {
            Some((a, b)) if seg_dist(p, a, b) < 0.4 => 3.0,
            _ => 0.0,
        };
        grid.path(self.pos, goal, &extra)
    }

    fn choose(&mut self, f: &Input) {
        let r = rand(&mut self.rng);
        let resting = matches!(self.act, Act::Sleep | Act::Loaf | Act::Side);
        let mut w = [
            3.0,                                                   // wander and stand
            2.0,                                                   // wander and sit
            if f.main.is_some() { 1.5 } else { 0.0 },              // sit by the main character
            if matches!(self.act, Act::Sit | Act::Stand) { 1.2 } else { 0.0 }, // groom here
            1.0,                                                   // loaf somewhere
            0.4 + (self.since_sleep / 120.0).min(2.0),             // sleep in the bed
            if f.people.is_empty() { 0.0 } else { 1.2 },           // rub a leg
            if resting { 3.0 } else { 0.3 },                       // stretch here
            0.8,                                                   // flop on its side somewhere
        ];
        if self.act == Act::Sleep {
            w[5] = 0.0;
        }
        let total: f32 = w.iter().sum();
        let mut x = r * total;
        let mut pick = 0;
        for (i, v) in w.iter().enumerate() {
            if x < *v {
                pick = i;
                break;
            }
            x -= v;
        }
        let go = |pet: &mut Pet, goal: Option<Vec2>, then: Act, dur: f32, face: Option<Vec2>, rub: Option<usize>| -> bool {
            let Some(goal) = goal else { return false };
            let Some(path) = pet.path_to(goal, f) else { return false };
            let dist: f32 = path.windows(2).map(|w| w[0].distance(w[1])).sum();
            let hurry = (dist > 2.0 && rand(&mut pet.rng) < 0.5) || rand(&mut pet.rng) < 0.1;
            let rise = if pet.act.on_feet() { 0.0 } else if pet.act == Act::Side { 1.3 } else { 0.9 };
            pet.mode = Mode::Travel { path, then, dur, hurry, face, rise, stuck: 0.0, rub };
            true
        };
        let done = match pick {
            0 => {
                let g = self.pick_point(None, f);
                let d = range(&mut self.rng, 4.0, 9.0);
                go(self, g, Act::Stand, d, None, None)
            }
            1 => {
                let g = self.pick_point(None, f);
                let d = range(&mut self.rng, 8.0, 20.0);
                go(self, g, Act::Sit, d, None, None)
            }
            2 => {
                let (m, _) = f.main.unwrap_or_default();
                let side = if rand(&mut self.rng) < 0.5 { 1.0 } else { -1.0 };
                let g = self.grid.as_ref().and_then(|g| g.nearest_free(m + Vec2::new(0.6 * side, 0.3)));
                let d = range(&mut self.rng, 12.0, 30.0);
                go(self, g, Act::Sit, d, Some(m), None)
            }
            3 => {
                let d = range(&mut self.rng, 6.0, 14.0);
                self.start(Act::Groom, d);
                true
            }
            4 => {
                let g = self.pick_point(None, f);
                let d = range(&mut self.rng, 15.0, 35.0);
                go(self, g, Act::Loaf, d, None, None)
            }
            5 => {
                let spot = f.bed.map(|b| Vec2::new(b.x, b.z)).unwrap_or(Vec2::new(2.6, 0.1));
                let g = match f.bed {
                    Some(_) => Some(spot),
                    None => self.grid.as_ref().and_then(|g| g.nearest_free(spot)),
                };
                let d = range(&mut self.rng, 40.0, 90.0);
                go(self, g, Act::Sleep, d, None, None)
            }
            6 => {
                let i = (rand(&mut self.rng) * f.people.len() as f32) as usize % f.people.len().max(1);
                let (at, yaw) = f.people[i];
                let centre = at + forward(yaw) * 0.1;
                let g = self.grid.as_ref().and_then(|g| g.nearest_free(centre));
                let d = range(&mut self.rng, 4.0, 7.0);
                go(self, g, Act::Rub, d, Some(centre), Some(i))
            }
            7 => {
                self.start(Act::Stretch, 3.6);
                true
            }
            _ => {
                let g = self.pick_point(None, f);
                let d = range(&mut self.rng, 15.0, 30.0);
                go(self, g, Act::Side, d, None, None)
            }
        };
        if !done {
            let d = range(&mut self.rng, 2.0, 4.0);
            self.start(Act::Stand, d);
        }
    }

    fn start(&mut self, act: Act, dur: f32) {
        if act != self.act {
            self.act_time = 0.0;
        }
        if act == Act::Sleep {
            self.since_sleep = 0.0;
        }
        self.act = act;
        self.mode = Mode::Rest { left: dur };
    }

    fn behave(&mut self, f: &Input, dt: f32) {
        match self.mode.clone() {
            Mode::Rest { left } => {
                self.speed = (self.speed - 2.5 * dt).max(0.0);
                if left - dt <= 0.0 {
                    self.choose(f);
                } else {
                    self.mode = Mode::Rest { left: left - dt };
                }
            }
            Mode::Travel { mut path, then, dur, hurry, face, rise, mut stuck, rub } => {
                if rise > 0.0 {
                    self.act = Act::Stand;
                    self.mode = Mode::Travel { path, then, dur, hurry, face, rise: rise - dt, stuck, rub };
                    return;
                }
                self.act = Act::Stand;
                let grid = self.grid.clone();
                let Some(grid) = grid else { return };
                while path.len() > 1 && (self.pos.distance(path[0]) < 0.08 || grid.line_free(self.pos, path[1])) {
                    path.remove(0);
                }
                let target = path[0];
                let rest_len: f32 = path.windows(2).map(|w| w[0].distance(w[1])).sum();
                let dist = self.pos.distance(target) + rest_len;
                if dist < 0.04 {
                    // Arrived: face, then do the thing.
                    self.speed = 0.0;
                    if let (Act::Rub, Some(c)) = (then, face) {
                        let angle = yaw_to(self.pos - c);
                        let dir = if rand(&mut self.rng) < 0.5 { 1.0 } else { -1.0 };
                        self.act = Act::Rub;
                        self.act_time = 0.0;
                        self.mode = Mode::Rub { centre: c, angle, dir, left: dur, approach: true };
                        let _ = rub;
                        return;
                    }
                    if let Some(c) = face {
                        self.yaw = yaw_to(c - self.pos);
                    }
                    self.start(then, dur);
                    return;
                }
                let want = yaw_to(target - self.pos);
                let err = wrap(want - self.yaw);
                let vmax = if hurry { TROT } else { WALK };
                let turn = if hurry { 1.7 } else { 1.9 };
                self.yaw = wrap(self.yaw + err.clamp(-turn * dt, turn * dt));
                let mut v = vmax * (1.0 - 0.55 * err.abs().min(1.0));
                if err.abs() > 1.0 {
                    v = vmax * 0.12;
                }
                v = v.min((2.0 * 1.2 * dist).sqrt() + 0.03);
                let accel = if v > self.speed { 1.5 } else { 3.0 };
                self.speed += (v - self.speed).clamp(-accel * dt, accel * dt);
                let next = self.pos + forward(self.yaw) * self.speed * dt;
                if grid.free(next) || !grid.free(self.pos) {
                    self.pos = next;
                    stuck = 0.0;
                } else {
                    let slide_x = Vec2::new(next.x, self.pos.y);
                    let slide_z = Vec2::new(self.pos.x, next.y);
                    if grid.free(slide_x) {
                        self.pos = slide_x;
                    } else if grid.free(slide_z) {
                        self.pos = slide_z;
                    } else {
                        self.speed *= 0.5;
                    }
                    stuck += dt;
                }
                if stuck > 1.5 {
                    // Find another way (or give up and stand).
                    let goal = *path.last().unwrap_or(&self.pos);
                    match self.path_to(goal, f) {
                        Some(p) => {
                            path = p;
                            stuck = 0.0;
                        }
                        None => {
                            self.start(Act::Stand, 2.0);
                            return;
                        }
                    }
                }
                self.mode = Mode::Travel { path, then, dur, hurry, face, rise: 0.0, stuck, rub };
            }
            Mode::Rub { centre, mut angle, dir, left, approach } => {
                self.act = Act::Rub;
                let r = 0.2;
                let free = |p: Vec2| self.props_grid.as_ref().is_none_or(|g| g.free(p));
                if approach {
                    let entry = centre + forward(angle) * r;
                    let to = entry - self.pos;
                    if to.length() < 0.03 || !free(entry) {
                        self.mode = Mode::Rub { centre, angle, dir, left, approach: false };
                        return;
                    }
                    let want = yaw_to(to);
                    self.yaw = wrap(self.yaw + wrap(want - self.yaw).clamp(-3.0 * dt, 3.0 * dt));
                    self.speed += (0.2 - self.speed).clamp(-1.5 * dt, 1.5 * dt);
                    self.pos += forward(self.yaw) * self.speed * dt;
                    self.mode = Mode::Rub { centre, angle, dir, left, approach };
                    return;
                }
                let v = 0.17;
                let next_angle = angle + dir * v / r * dt;
                let next = centre + forward(next_angle) * r;
                if left <= 0.0 || !free(next) {
                    let d = range(&mut self.rng, 2.0, 4.0);
                    self.start(Act::Stand, d);
                    return;
                }
                angle = next_angle;
                let tangent = forward(angle + dir * std::f32::consts::FRAC_PI_2);
                let want = yaw_to(tangent);
                self.yaw = wrap(self.yaw + wrap(want - self.yaw).clamp(-3.0 * dt, 3.0 * dt));
                self.speed += (v - self.speed).clamp(-1.5 * dt, 1.5 * dt);
                let goal = next;
                let step = (goal - self.pos).clamp_length_max(self.speed * dt * 1.3);
                self.pos += step;
                self.mode = Mode::Rub { centre, angle, dir, left: left - dt, approach };
            }
        }
    }

    /// Where a paw stands when the cat stands still here (world). The
    /// spine bends into a turn: the front paws go with the chest, the hind
    /// paws with the hips.
    fn home(&self, leg: usize) -> Vec3 {
        let half = self.bend * if is_front(leg) { 0.5 } else { -0.5 };
        let pivot = Vec3::new(0.0, 0.0, -0.03);
        let mut h = self.root().transform_point3(pivot + ry(half) * (rest_contact(leg) - pivot));
        h.y = ground_at(&self.floors, h.x, h.z);
        h
    }

    /// The floor under a pair of paws (`first` 0 front, 2 hind): the lower
    /// of where its two paws stand or are about to land, so both can reach.
    fn floor_under(&self, first: usize) -> f32 {
        let at = |leg: usize| {
            let f = &self.feet[leg];
            if f.swinging { ground_at(&self.floors, f.target.x, f.target.z) } else { f.planted.y }
        };
        at(first).min(at(first + 1))
    }

    /// Share of a stride each paw is on the ground: 0.63 at a walk (three
    /// and two paws down in turn), 0.45 at a trot (a moment in the air).
    fn duty(&self) -> f32 {
        0.63 + (0.45 - 0.63) * self.trot_w
    }

    /// When each paw lands, as a share of the stride after the left hind.
    /// Walk: left hind, left front, right hind, right front, a quarter
    /// apart (lateral sequence). Trot: the diagonal pairs together.
    fn lags(&self) -> [f32; 4] {
        [0.25 + 0.25 * self.trot_w, 0.75 + 0.25 * self.trot_w, 0.0, 0.5]
    }

    /// Paws: the stride's phase moves with the ground covered (so planted
    /// paws stay put); a paw in the air travels to where its home will be
    /// when it lands, plus half the ground the body covers while it stands.
    /// Standing still, a paw left out of place steps back under the body.
    fn gait(&mut self, dt: f32, moved: f32, turned: f32) {
        let on_feet = self.act.on_feet();
        let target_w = if on_feet { 1.0 } else { 0.0 };
        self.gait_w += (target_w - self.gait_w).clamp(-2.0 * dt, 2.0 * dt);
        let trot = ((self.speed - WALK) / (TROT - WALK)).clamp(0.0, 1.0);
        self.trot_w += (trot - self.trot_w) * (1.0 - (-dt * 4.0).exp());
        let going = if on_feet { (self.speed / 0.15).min(1.0) } else { 0.0 };
        self.stride_w += (going - self.stride_w) * (1.0 - (-dt * 5.0).exp());
        let homes = [0, 1, 2, 3].map(|l| self.home(l));
        if !on_feet && self.gait_w < 0.02 {
            for (l, foot) in self.feet.iter_mut().enumerate() {
                *foot = Foot { planted: homes[l], from: homes[l], target: homes[l], cur: homes[l], flex: 0.0, swinging: false, swing: 0.0 };
            }
            self.stance = [true; 4];
            return;
        }
        let stride = stride_length(self.speed);
        let duty = self.duty();
        let lags = self.lags();
        let travel = duty * stride * (self.speed / 0.08).min(1.0);
        let err = self
            .feet
            .iter()
            .zip(&homes)
            .filter(|(f, _)| !f.swinging)
            .map(|(f, h)| Vec2::new(f.planted.x - h.x, f.planted.z - h.z).length())
            .fold(0.0f32, f32::max);
        let swinging = self.feet.iter().any(|f| f.swinging);
        let mut rate = moved / stride;
        if self.speed < 0.03 && (err > 0.03 || swinging) {
            rate = rate.max(1.4 * dt);
        }
        // Turning: quicker, shorter steps (a paw left planted while the
        // body turns would end up far off to the side).
        rate = rate.max(turned / 0.5).min(0.2);
        self.phase = (self.phase + rate).rem_euclid(1.0);
        let per_s = (rate / dt.max(1e-4)).max(0.3);
        let fwd = forward(self.yaw);
        let fwd = Vec3::new(fwd.x, 0.0, fwd.y);
        for leg in 0..4 {
            let front = is_front(leg);
            let p = (self.phase - lags[leg]).rem_euclid(1.0);
            let foot = &mut self.feet[leg];
            let push = if front { 0.42 } else { 0.38 };
            // A front paw lands well ahead of the shoulder and leaves under the elbow.
            let step = travel * if front { 0.55 } else { 0.5 };
            if p < duty {
                if foot.swinging {
                    foot.swinging = false;
                    foot.planted = Vec3::new(foot.cur.x, ground_at(&self.floors, foot.cur.x, foot.cur.z), foot.cur.z);
                }
                foot.swing = 0.0;
                foot.cur = foot.planted;
                // The heel rolls up over the toes as the paw is left behind.
                foot.flex = push * sstep(0.72, 1.0, p / duty) * self.stride_w;
                self.stance[leg] = true;
            } else {
                let s = (p - duty) / (1.0 - duty);
                if !foot.swinging {
                    foot.swinging = true;
                    foot.from = foot.planted;
                }
                let left = (1.0 - s) * (1.0 - duty) / per_s;
                let ahead = (self.vel * left).clamp_length_max(0.3);
                foot.target = homes[leg] + fwd * step + Vec3::new(ahead.x, 0.0, ahead.y);
                foot.swing = s;
                let high = if front { 0.027 } else { 0.022 } + 0.012 * self.trot_w;
                let arc = (s.powf(0.85) * std::f32::consts::PI).sin();
                foot.cur = foot.from.lerp(foot.target, smooth01(s));
                foot.cur.y += high * arc * (0.45 + 0.55 * self.stride_w);
                let fold = if front { 0.95 } else { 0.62 };
                foot.flex = push * self.stride_w * (1.0 - s) * (1.0 - s) + fold * (s * std::f32::consts::PI).sin() * (0.5 + 0.5 * self.stride_w);
                self.stance[leg] = false;
            }
        }
    }

    /// Blinks, ear twitches and where to look.
    fn micro(&mut self, f: &Input, dt: f32) {
        let (mut next, mut t, mut len) = self.blink;
        if t > 0.0 {
            t -= dt;
        } else {
            next -= dt;
            if next <= 0.0 {
                let slow = matches!(self.act, Act::Sit | Act::Loaf | Act::Side) && rand(&mut self.rng) < 0.25;
                len = if slow { 1.4 } else { 0.16 };
                t = len;
                next = range(&mut self.rng, 2.5, 6.5);
            }
        }
        self.blink = (next, t, len);
        for i in 0..2 {
            let (mut n, mut t) = self.ear[i];
            if t > 0.0 {
                t -= dt;
            } else {
                n -= dt;
                if n <= 0.0 {
                    t = 0.3;
                    n = range(&mut self.rng, 3.0, 10.0);
                }
            }
            self.ear[i] = (n, t);
        }
        self.look_left -= dt;
        if self.look_left <= 0.0 {
            self.look_left = range(&mut self.rng, 1.5, 4.5);
            let r = rand(&mut self.rng);
            self.look = if let (true, Some((_, head))) = (r < 0.3, f.main) {
                Some(head)
            } else if r < 0.75 {
                let a = self.yaw + range(&mut self.rng, -1.3, 1.3);
                let d = range(&mut self.rng, 0.8, 2.5);
                let p = self.pos + forward(a) * d;
                Some(Vec3::new(p.x, range(&mut self.rng, 0.1, 1.2), p.y))
            } else {
                None
            };
        }
        // Walking: eyes on the way.
        if let Mode::Travel { rise, .. } = self.mode
            && rise <= 0.0
        {
            self.look = None;
        }
    }

    /// The pose this frame: the act's pose (eased), the walk's sway on
    /// top, the paws from the gait; then the skeleton.
    fn pose_now(&mut self, dt: f32, look: Option<Vec3>) {
        use std::f32::consts::{PI, TAU};
        let t = self.act_time;
        let moving = self.moving() && self.speed > 0.02;
        let mut target = match self.act {
            Act::Stand if moving => Pose::walk(self.trot_w),
            Act::Stand => Pose::stand(),
            Act::Rub => {
                let side = match self.mode {
                    Mode::Rub { dir, .. } => -dir,
                    _ => 1.0,
                };
                Pose {
                    head_roll: 0.45 * side,
                    neck_yaw: 0.3 * side,
                    eyes: [0.55; 2],
                    tail_lift: 1.25,
                    tail_bend: 0.03,
                    tail_tip: -0.2,
                    ..Pose::walk(0.0)
                }
            }
            Act::Sit => {
                let mut p = Pose::sit();
                // Now and then the tip of the tail flicks, slowly.
                p.tail_wave = 0.02 + 0.07 * sstep(0.55, 0.9, (t * 0.35).sin());
                p
            }
            Act::Groom => {
                let mut p = Pose::sit();
                let cycle = t % 7.0;
                if cycle < 4.0 {
                    // Lick the raised paw.
                    let lick = (t * 8.0).sin();
                    p.feet[0] = Vec3::new(0.008, 0.185, 0.155);
                    p.paw_pitch[0] = 1.0;
                    p.neck_pitch += 0.35;
                    p.head_pitch += 0.45 + 0.08 * lick;
                    p.neck_yaw = 0.12;
                    p.head_roll = -0.12;
                    p.jaw = 0.35 + 0.2 * lick;
                    p.eyes = [0.35; 2];
                } else {
                    // Wipe the face with it.
                    let w = ((cycle - 4.0) * 2.6).sin();
                    p.feet[0] = Vec3::new(0.026, 0.215 + 0.022 * w, 0.165);
                    p.paw_pitch[0] = 1.2;
                    p.neck_pitch += 0.3;
                    p.head_pitch += 0.4;
                    p.head_yaw = 0.4;
                    p.head_roll = 0.4 + 0.1 * w;
                    p.eyes = [0.1; 2];
                    p.ears = [0.35, 0.1];
                }
                p
            }
            Act::Stretch => {
                let mut p = Pose::stretch();
                // A yawn at the bottom of it.
                p.jaw = sstep(0.8, 1.5, t) * sstep(3.0, 2.3, t);
                p
            }
            Act::Loaf => Pose::loaf(),
            Act::Side => {
                let mut p = Pose::side();
                p.tail_wave = 0.02 + 0.08 * sstep(0.5, 0.9, (t * 0.3).sin());
                p.spine_pitch += 0.012 * (self.time * 1.9).sin();
                p
            }
            Act::Sleep => {
                let mut p = Pose::sleep();
                p.pelvis.y += 0.002 * (self.time * 1.6).sin();
                p.spine_pitch += 0.015 * (self.time * 1.6).sin();
                p
            }
        };
        // Looking: neck and head share the turn.
        if let Some(at) = look.filter(|_| !matches!(self.act, Act::Sleep | Act::Groom | Act::Stretch)) {
            let inv = self.root().inverse();
            let local = inv.transform_point3(at) - (rest(HEAD) + target.pelvis + Vec3::new(0.0, 0.0, 0.03));
            let yaw = local.x.atan2(local.z).clamp(-1.2, 1.2);
            let pitch = (-local.y.atan2(Vec2::new(local.x, local.z).length())).clamp(-0.6, 0.5);
            target.neck_yaw += yaw * 0.45;
            target.head_yaw += yaw * 0.55;
            target.neck_pitch += pitch * 0.35;
            target.head_pitch += pitch * 0.5;
            // Ears turn a little towards it.
            target.ears[0] += (-yaw * 0.2).max(0.0);
            target.ears[1] += (yaw * 0.2).max(0.0);
            target.whiskers = 0.4;
        }
        if moving {
            target.whiskers = 0.5;
        }
        // Blinks and twitches.
        let (_, bt, blen) = self.blink;
        if bt > 0.0 {
            let x = 1.0 - bt / blen;
            let closed = if blen > 1.0 { 0.85 * (x * PI).sin() } else { (x * PI).sin() };
            for e in &mut target.eyes {
                *e = (*e - closed).max(0.0);
            }
        }
        for i in 0..2 {
            let t = self.ear[i].1;
            if t > 0.0 {
                target.ears[i] += 0.55 * (t / 0.3 * PI).sin();
                target.whiskers += 0.5 * (t / 0.3 * TAU).sin();
            }
        }
        let k = if dt == 0.0 { 1.0 } else { 1.0 - (-dt * 3.2).exp() };
        let mut pose = self.pose.lerp(&target, k);
        // Eyes and ears snap faster than the body.
        let fast = if dt == 0.0 { 1.0 } else { 1.0 - (-dt * 30.0).exp() };
        for i in 0..2 {
            pose.eyes[i] = self.pose.eyes[i] + (target.eyes[i] - self.pose.eyes[i]) * fast;
            pose.ears[i] = self.pose.ears[i] + (target.ears[i] - self.pose.ears[i]) * fast;
        }
        // The hindquarters lead: sitting or lying down the rump goes down
        // first and the front follows; getting up the rump comes up first.
        let lead = if dt == 0.0 { 1.0 } else { 1.0 - (-dt * 7.0).exp() };
        pose.pelvis = self.pose.pelvis.lerp(target.pelvis, lead);
        pose.pelvis_pitch = self.pose.pelvis_pitch + (target.pelvis_pitch - self.pose.pelvis_pitch) * lead;
        for leg in 2..4 {
            pose.feet[leg] = self.pose.feet[leg].lerp(target.feet[leg], lead);
            pose.paw_pitch[leg] = self.pose.paw_pitch[leg] + (target.paw_pitch[leg] - self.pose.paw_pitch[leg]) * lead;
        }
        pose.whiskers = self.pose.whiskers + (target.whiskers - self.pose.whiskers) * fast;
        pose.jaw = self.pose.jaw + (target.jaw - self.pose.jaw) * (if dt == 0.0 { 1.0 } else { 1.0 - (-dt * 18.0).exp() });
        self.pose = pose;

        // The walk on top of it, all from the stride's phase.
        let mut posed = self.pose;
        let w = self.stride_w * self.gait_w;
        let ph = self.phase;
        let (duty, lags, trot) = (self.duty(), self.lags(), self.trot_w);
        // Each end of the body rides over its legs: highest when a leg is
        // upright under it (twice a stride); at a trot it sinks onto them.
        let amp = 0.0045 * (1.0 - trot) - 0.007 * trot;
        let hips = amp * (2.0 * TAU * (ph - duty * 0.5)).cos();
        let chest = amp * (2.0 * TAU * (ph - lags[0] - duty * 0.5)).cos();
        // The hips turn to carry the swinging hind leg forward, the
        // shoulders do the same for the front legs a quarter stride later.
        let hip_yaw = -0.075 * (TAU * (ph + 0.5 * (1.0 - duty))).cos();
        let chest_yaw = -0.05 * (TAU * (ph - lags[0] + 0.5 * (1.0 - duty))).cos();
        if w > 0.0 {
            posed.pelvis.y += hips * w;
            posed.pelvis_pitch -= (chest - hips) / 0.255 * w;
            posed.pelvis_yaw += hip_yaw * w;
            posed.spine_yaw += (chest_yaw - hip_yaw) * w;
            // Weight over the side that carries; the hip of the swinging leg drops.
            posed.pelvis.x += 0.005 * (TAU * (ph - 0.15)).sin() * (1.0 - trot) * w;
            posed.pelvis_roll += 0.04 * (TAU * (ph - 0.065)).sin() * w;
            posed.spine_roll -= 0.05 * (TAU * (ph - 0.065)).sin() * w;
            // The head stays level and pointed where the cat is going.
            posed.neck_yaw -= 0.5 * chest_yaw * w;
            posed.head_yaw -= 0.5 * chest_yaw * w;
            posed.head_pitch += (chest - hips) / 0.255 * w + 0.012 * (2.0 * TAU * (ph - lags[0])).cos() * w;
            for side in 0..2 {
                let p = (ph - lags[side]).rem_euclid(1.0);
                posed.scapula[side] += if p < duty { (p / duty * PI).sin() } else { 0.0 } * w;
            }
        }
        // Half on a rug: each end of the body stands at the height of its own paws.
        if self.gait_w > 0.0 && !self.floors.is_empty() {
            let (front, hind) = (self.floor_under(0), self.floor_under(2));
            posed.pelvis.y += (hind - self.y) * self.gait_w;
            posed.pelvis_pitch -= (front - hind) / 0.225 * self.gait_w;
        }
        // Turning: the spine bends, the head looks into the turn.
        posed.spine_yaw += self.bend * self.gait_w;
        posed.pelvis_yaw -= 0.5 * self.bend * self.gait_w;
        posed.neck_yaw += 0.35 * self.bend * self.gait_w;
        // The tail trails the hips: each segment follows the one before, late.
        if dt > 0.0 {
            let drive = -1.3 * hip_yaw * w - 0.10 * self.yaw_rate.clamp(-3.0, 3.0);
            self.tail[0] += (drive - self.tail[0]) * (1.0 - (-dt * 9.0).exp());
            for k in 1..TAIL_SEGMENTS {
                let rate = 8.0 - 0.45 * k as f32;
                self.tail[k] += (0.94 * self.tail[k - 1] - self.tail[k]) * (1.0 - (-dt * rate).exp());
            }
        }
        for k in 0..TAIL_SEGMENTS {
            posed.tail_sway[k] += (0.95 * self.tail[k]).clamp(-0.35, 0.35);
        }
        self.tail_phase += dt * if moving { 2.2 } else { 1.5 };
        // The gait places the paws (blended in by `gait_w`).
        let root = self.root();
        let inv = root.inverse();
        if self.gait_w > 0.0 {
            for leg in 0..4 {
                let foot = &self.feet[leg];
                let local = inv.transform_point3(foot.cur);
                posed.feet[leg] = posed.feet[leg].lerp(local, self.gait_w);
                posed.paw_pitch[leg] += (foot.flex - posed.paw_pitch[leg]) * self.gait_w;
            }
        }
        let (m, contacts) = skeleton(&posed, self.tail_phase);
        for j in 0..JOINT_COUNT {
            self.palette[j] = root * m[j] * Mat4::from_translation(-rest(j));
        }
        self.contacts = contacts.map(|c| root.transform_point3(c));
    }

    /// For `GET /api/window`.
    pub fn status(&self) -> serde_json::Value {
        let round = |v: f32| (v * 1000.0).round() / 1000.0;
        let mode = match &self.mode {
            Mode::Rest { .. } => "resting",
            Mode::Travel { rise, .. } if *rise > 0.0 => "getting_up",
            Mode::Travel { hurry: true, .. } => "trotting",
            Mode::Travel { .. } => "walking",
            Mode::Rub { .. } => "rubbing",
        };
        let left = match &self.mode {
            Mode::Rest { left } | Mode::Rub { left, .. } => Some(round(*left)),
            _ => None,
        };
        let goal = match &self.mode {
            Mode::Travel { path, then, .. } => path.last().map(|g| json!({"at": [round(g.x), round(g.y)], "then": then.name()})),
            _ => None,
        };
        json!({
            "kind": "cat", "seed": self.seed, "act": self.act.name(), "mode": mode,
            "pos": [round(self.pos.x), round(self.y), round(self.pos.y)],
            "yaw_deg": round(self.yaw.to_degrees()), "speed": round(self.speed),
            "trot": round(self.trot_w), "left_s": left, "goal": goal,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cat_model_loads_with_its_rig_and_fur() {
        let model = cat_model().expect("cat loads");
        assert_eq!(model.palette.len(), JOINT_COUNT, "one palette slot per joint");
        for m in &model.palette {
            assert!(m.abs_diff_eq(Mat4::IDENTITY, 1e-5), "rest palette is identity");
        }
        assert!(!model.textures.is_empty() && !model.images.is_empty());
        let (lo, hi) = (model.bounds_min, model.bounds_max);
        assert!(lo.is_finite() && hi.is_finite());
        // About 0.34 m to the ear tips, nose to tail tip about 0.8 m, paws on the floor.
        assert!((0.32..0.37).contains(&hi.y), "{hi:?}");
        assert!(lo.y > -0.005 && lo.y < 0.002, "{lo:?}");
        assert!(hi.z > 0.26 && lo.z < -0.47, "{lo:?} {hi:?}");
        let mut verts = 0;
        for s in &model.streams {
            for v in &s.vertices {
                assert!(v.position.iter().chain(&v.normal).all(|x| x.is_finite()));
                let n = Vec3::from_array(v.normal);
                assert!((n.length() - 1.0).abs() < 0.02);
                verts += 1;
            }
        }
        assert!(verts > 8000, "detailed enough: {verts} vertices");
        let tris: usize = model.draws.iter().map(|s| s.indices.len() / 3).sum();
        eprintln!("cat: {verts} vertices, {tris} triangles, {JOINT_COUNT} joints, glb {} KB", cat_glb().len() / 1024);
    }

    const AREA: [f32; 4] = crate::roam::ROOM;

    struct Sim {
        pet: Pet,
        rects: Vec<Rect>,
        people: Vec<(Vec2, f32)>,
        bed: Option<Vec3>,
        floors: Vec<(Rect, f32)>,
    }

    impl Sim {
        fn new(seed: u64) -> Sim {
            Sim {
                pet: Pet::new(seed, Vec2::new(1.0, 1.2), 0.0),
                // A desk, a sofa and a shelf.
                rects: vec![[-0.8, 0.6, 0.95, 1.6], [-2.6, -1.4, -1.3, -0.6], [2.2, 2.9, -1.3, -0.9]],
                people: vec![(Vec2::new(-0.09, 0.6), 0.0), (Vec2::new(1.4, -0.9), -0.4)],
                bed: Some(Vec3::new(2.6, 0.04, 0.1)),
                floors: Vec::new(),
            }
        }
        fn step(&mut self, dt: f32) {
            let main = Some((self.people[0].0, Vec3::new(-0.09, 1.4, 0.6)));
            self.pet.step(&Input {
                dt,
                obstacles: &self.rects,
                people: &self.people,
                main,
                camera: Some(Vec2::new(0.0, 2.3)),
                bed: self.bed,
                floors: &self.floors,
                area: AREA,
            });
        }
    }

    #[test]
    fn every_pose_gives_a_finite_skeleton() {
        for p in [Pose::stand(), Pose::walk(0.0), Pose::walk(1.0), Pose::sit(), Pose::loaf(), Pose::sleep(), Pose::side(), Pose::stretch()] {
            let (m, c) = skeleton(&p, 0.7);
            assert!(m.iter().all(|m| m.is_finite()) && c.iter().all(|c| c.is_finite()));
        }
        // Standing: the paws are exactly where they rest.
        let (_, c) = skeleton(&Pose::stand(), 0.0);
        for leg in 0..4 {
            assert!(c[leg].distance(rest_contact(leg)) < 1e-3, "leg {leg}: {:?}", c[leg]);
        }
        // Sitting: the front paws reach the floor.
        let (_, c) = skeleton(&Pose::sit(), 0.0);
        assert!(c[0].y.abs() < 0.01 && c[1].y.abs() < 0.01, "{c:?}");
    }

    /// Ten minutes of cat: finite, in the room, out of the furniture, paws
    /// on the floor (within 1 cm) and not sliding while they carry weight;
    /// it walks, trots and does most of its things.
    #[test]
    fn cat_wanders_with_planted_paws_and_stays_in_the_room() {
        let mut sim = Sim::new(7);
        let dt = 1.0 / 60.0;
        let mut acts = std::collections::BTreeSet::new();
        let (mut walked, mut trotted, mut checked) = (0.0f32, false, 0usize);
        let mut last_planted: [Option<Vec3>; 4] = [None; 4];
        let mut worst = 0.0f32;
        for frame in 0..60 * 600 {
            sim.step(dt);
            let pet = &sim.pet;
            assert!(pet.palette().iter().all(|m| m.is_finite()), "frame {frame}");
            assert!(pet.pos.x > AREA[0] && pet.pos.x < AREA[1] && pet.pos.y > AREA[2] && pet.pos.y < AREA[3]);
            if pet.moving() {
                for r in &sim.rects {
                    let inside = pet.pos.x > r[0] + 0.05 && pet.pos.x < r[1] - 0.05 && pet.pos.y > r[2] + 0.05 && pet.pos.y < r[3] - 0.05;
                    assert!(!inside, "walked into {r:?} at {:?}", pet.pos);
                }
            }
            acts.insert(pet.act().name());
            walked += pet.speed * dt;
            trotted |= pet.trot_w > 0.8;
            let walking = pet.moving() && pet.gait_w > 0.999 && pet.speed > 0.05;
            for leg in 0..4 {
                if walking && pet.stance[leg] && pet.y.abs() < 1e-4 {
                    let c = pet.contacts[leg];
                    worst = worst.max(c.y.abs());
                    assert!(c.y.abs() < 0.01, "frame {frame} leg {leg} paw at {c:?} status {} feet {:?}", pet.status(), pet.feet[leg]);
                    if let Some(prev) = last_planted[leg] {
                        let slide = Vec2::new(c.x - prev.x, c.z - prev.z).length();
                        assert!(slide < 0.01, "frame {frame} leg {leg} slid {slide}");
                    }
                    last_planted[leg] = Some(c);
                    checked += 1;
                } else {
                    last_planted[leg] = None;
                }
            }
        }
        eprintln!("acts {acts:?}, walked {walked:.1} m, trotted {trotted}, paw checks {checked}, worst {worst:.4}");
        assert!(walked > 15.0 && trotted && checked > 10_000);
        for a in ["stand", "sit", "sleep"] {
            assert!(acts.contains(a), "{a} missing: {acts:?}");
        }
        assert!(acts.len() >= 5, "{acts:?}");
    }

    #[test]
    fn same_seed_same_cat_and_cheap() {
        let (mut a, mut b) = (Sim::new(3), Sim::new(3));
        let start = std::time::Instant::now();
        for _ in 0..60 * 60 {
            a.step(1.0 / 60.0);
        }
        let per = start.elapsed().as_secs_f64() * 1000.0 / 3600.0;
        for _ in 0..60 * 60 {
            b.step(1.0 / 60.0);
        }
        assert_eq!(a.pet.status(), b.pet.status());
        eprintln!("cat step {per:.4} ms");
        if !cfg!(debug_assertions) {
            assert!(per < 0.3, "{per} ms per step");
        }
    }

    #[test]
    fn weights_follow_the_chain() {
        let w = chain(vec![(Vec3::ZERO, 1), (Vec3::Z, 2), (Vec3::Z * 2.0, 3)], 0.1);
        assert_eq!(w(Vec3::new(0.0, 0.1, 0.5)), vec![(1, 1.0)]);
        let mid = w(Vec3::new(0.0, 0.0, 1.0));
        assert!(mid.iter().all(|e| (e.1 - 0.5).abs() < 0.01), "{mid:?}");
    }

    // ---- Offscreen sheets to look at (`-- --ignored`, under the GPU lock).

    fn blit(dst: &mut crate::render::Frame, src: &crate::render::Frame, x0: u32, y0: u32) {
        for y in 0..src.height {
            let d = ((y0 + y) * dst.width + x0) as usize * 3;
            let s = (y * src.width) as usize * 3;
            dst.rgb[d..d + src.width as usize * 3].copy_from_slice(&src.rgb[s..s + src.width as usize * 3]);
        }
    }

    fn save_sheet(name: &str, frames: &[crate::render::Frame], cols: u32) {
        let (w, h) = (frames[0].width, frames[0].height);
        let rows = (frames.len() as u32).div_ceil(cols);
        let mut sheet = crate::render::Frame {
            width: w * cols,
            height: h * rows,
            rgb: vec![40; (w * cols * h * rows * 3) as usize],
            alpha: vec![255; (w * cols * h * rows) as usize],
            transparent: false,
        };
        for (i, f) in frames.iter().enumerate() {
            blit(&mut sheet, f, (i as u32 % cols) * w, (i as u32 / cols) * h);
        }
        std::fs::create_dir_all("target/out").unwrap();
        std::fs::write(format!("target/out/{name}.png"), crate::render::encode_png(&sheet).unwrap()).unwrap();
    }

    /// A cat walking straight along +Z in an empty room; palettes in cat
    /// space at `n` evenly spaced phases of one stride, once up to speed.
    fn walk_palettes(n: usize, hurry: bool) -> Vec<Vec<Mat4>> {
        let mut pet = Pet::new(1, Vec2::new(0.0, -1.0), 0.0);
        pet.act = Act::Stand;
        let area = [-5.0, 5.0, -3.0, 40.0];
        let dt = 1.0 / 120.0;
        let mut out = Vec::new();
        let mut last = 0.0f32;
        let mut started = None;
        for frame in 0..120 * 20 {
            pet.walk_to(Vec2::new(0.0, 35.0), hurry);
            pet.step(&Input { dt, obstacles: &[], people: &[], main: None, camera: None, bed: None, floors: &[], area });
            if frame < 120 * 4 {
                last = pet.phase;
                continue;
            }
            // Start at a phase wrap, then every 1/n of a stride.
            if started.is_none() {
                if pet.phase < last {
                    started = Some(0usize);
                }
                last = pet.phase;
                if started.is_none() {
                    continue;
                }
            }
            let k = started.unwrap();
            if pet.phase >= k as f32 / n as f32 || (pet.phase < last && k > 0) {
                let inv = pet.root().inverse();
                out.push(pet.palette().iter().map(|m| inv * *m).collect());
                started = Some(k + 1);
                if out.len() == n {
                    break;
                }
            }
            last = pet.phase;
        }
        out
    }

    /// `cargo test --release --lib pet::tests::render_sheets -- --ignored`
    /// writes target/out/cat-<tag>-*.png (tag from CAT_TAG, default "after").
    #[test]
    #[ignore]
    fn render_sheets() {
        // A GPU job: only under the shared GPU lock, and only when asked
        // for by name (CAT_GPU=1), so a broad `--ignored` run cannot start it.
        if std::env::var("CAT_GPU").is_err() {
            eprintln!("render_sheets: set CAT_GPU=1 (and hold the GPU lock) to run");
            return;
        }
        let tag = std::env::var("CAT_TAG").unwrap_or_else(|_| "after".into());
        let model = cat_model().unwrap();
        let mut gpu = crate::render::Gpu::new().unwrap();
        let gpu_model = gpu.upload(&model).unwrap();
        let bg = crate::render::DEFAULT_BACKGROUND;
        let view = |yaw: f32, pitch: f32, distance: f32, pan: Vec3| crate::camera::View {
            yaw_degrees: yaw,
            pitch_degrees: pitch,
            distance,
            pan,
            ..Default::default()
        };
        // Turntable, standing.
        let (m, _) = skeleton(&Pose::stand(), 0.5);
        let stand: Vec<Mat4> = (0..JOINT_COUNT).map(|j| m[j] * Mat4::from_translation(-rest(j))).collect();
        gpu.set_pose(&gpu_model, Some(&stand), None);
        let frames: Vec<_> = (0..8)
            .map(|k| gpu.render(&gpu_model, &view(k as f32 * 45.0, 10.0, 0.8, Vec3::ZERO), 640, 480, bg).unwrap())
            .collect();
        save_sheet(&format!("cat-{tag}-turntable"), &frames, 4);
        // The face: front, three quarters, eyes shut and mouth open.
        let mut blink = Pose::stand();
        blink.eyes = [0.0, 0.5];
        blink.jaw = 1.0;
        let mut frames = Vec::new();
        for (pose, yaw) in [(Pose::stand(), 0.0), (Pose::stand(), 40.0), (blink, 25.0)] {
            let (m, _) = skeleton(&pose, 0.8);
            let palette: Vec<Mat4> = (0..JOINT_COUNT).map(|j| m[j] * Mat4::from_translation(-rest(j))).collect();
            gpu.set_pose(&gpu_model, Some(&palette), None);
            frames.push(gpu.render(&gpu_model, &view(yaw, 5.0, 0.22, Vec3::new(0.0, 0.09, 0.22)), 640, 560, bg).unwrap());
        }
        save_sheet(&format!("cat-{tag}-face"), &frames, 3);
        // Side-view walk cycle, 8 phases; top view of the same.
        let walk = walk_palettes(8, false);
        let mut side = Vec::new();
        let mut top = Vec::new();
        for p in &walk {
            gpu.set_pose(&gpu_model, Some(p), None);
            side.push(gpu.render(&gpu_model, &view(90.0, 4.0, 0.75, Vec3::ZERO), 640, 400, bg).unwrap());
            top.push(gpu.render(&gpu_model, &view(90.0, 88.0, 0.8, Vec3::ZERO), 640, 320, bg).unwrap());
        }
        save_sheet(&format!("cat-{tag}-walk-side"), &side, 4);
        save_sheet(&format!("cat-{tag}-walk-top"), &top, 4);
        // The hind quarter, close, in the phases where the haunch is furthest
        // forward and back, from the side and from behind three quarters.
        let pan = Vec3::new(0.0, -0.02, -0.02);
        let mut frames = Vec::new();
        for k in [0usize, 1, 7, 4] {
            let Some(p) = walk.get(k) else { continue };
            gpu.set_pose(&gpu_model, Some(p), None);
            frames.push(gpu.render(&gpu_model, &view(90.0, 5.0, 0.3, pan), 900, 760, bg).unwrap());
            frames.push(gpu.render(&gpu_model, &view(140.0, 15.0, 0.3, pan), 900, 760, bg).unwrap());
        }
        if !frames.is_empty() {
            save_sheet(&format!("cat-{tag}-hind"), &frames, 4);
        }
        if std::env::var("CAT_ONLY").is_ok_and(|v| v == "shape") {
            return;
        }
        // The resting poses.
        let mut groom = Pose::sit();
        groom.feet[0] = Vec3::new(0.008, 0.185, 0.155);
        groom.paw_pitch[0] = 1.0;
        groom.neck_pitch += 0.35;
        groom.head_pitch += 0.45;
        groom.jaw = 0.4;
        let poses = [Pose::sit(), Pose::loaf(), Pose::side(), Pose::stretch(), groom, Pose::sleep()];
        let mut frames = Vec::new();
        for (pose, yaw) in poses.iter().flat_map(|p| [(p, 60.0), (p, 135.0)]) {
            let (m, _) = skeleton(pose, 0.8);
            let palette: Vec<Mat4> = (0..JOINT_COUNT).map(|j| m[j] * Mat4::from_translation(-rest(j))).collect();
            gpu.set_pose(&gpu_model, Some(&palette), None);
            frames.push(gpu.render(&gpu_model, &view(yaw, 14.0, 0.75, Vec3::new(0.0, -0.05, 0.0)), 560, 420, bg).unwrap());
        }
        save_sheet(&format!("cat-{tag}-poses"), &frames, 4);
        // Trot.
        let trot = walk_palettes(4, true);
        let frames: Vec<_> = trot
            .iter()
            .map(|p| {
                gpu.set_pose(&gpu_model, Some(p), None);
                gpu.render(&gpu_model, &view(90.0, 4.0, 0.75, Vec3::ZERO), 640, 400, bg).unwrap()
            })
            .collect();
        if !frames.is_empty() {
            save_sheet(&format!("cat-{tag}-trot-side"), &frames, 4);
        }
    }

    /// What the paws did over a straight run: per leg (front left, front
    /// right, hind left, hind right) the share of the stride on the ground,
    /// when it lands as a share of the stride after the left hind, the
    /// worst slide and lift of a planted paw (m); then stride length,
    /// strides per second, speed, and how far a hind paw lands from the
    /// print of the front paw on its side.
    struct GaitReport {
        duty: [f32; 4],
        lag: [f32; 4],
        slide: f32,
        lift: f32,
        stride: f32,
        cadence: f32,
        speed: f32,
        register: f32,
        chart: String,
    }

    fn gait_report(hurry: bool) -> GaitReport {
        let mut pet = Pet::new(1, Vec2::new(0.0, -1.0), 0.0);
        pet.act = Act::Stand;
        let area = [-5.0, 5.0, -3.0, 80.0];
        let dt = 1.0 / 240.0;
        // (time, leg, landed?, where)
        let mut events: Vec<(f32, usize, bool, Vec3)> = Vec::new();
        let mut was = [true; 4];
        let mut held: [Option<Vec3>; 4] = [None; 4];
        let (mut slide, mut lift) = (0.0f32, 0.0f32);
        let mut rows: Vec<[bool; 4]> = Vec::new();
        let (mut t, mut z0) = (0.0f32, 0.0f32);
        let (start, end) = (5.0f32, 13.0f32);
        for _ in 0..(end / dt) as usize {
            pet.walk_to(Vec2::new(0.0, 70.0), hurry);
            pet.step(&Input { dt, obstacles: &[], people: &[], main: None, camera: None, bed: None, floors: &[], area });
            t += dt;
            if t < start {
                was = pet.stance;
                z0 = pet.pos.y;
                continue;
            }
            rows.push(pet.stance);
            for leg in 0..4 {
                let c = pet.contacts[leg];
                if pet.stance[leg] != was[leg] {
                    events.push((t, leg, pet.stance[leg], c));
                    held[leg] = None;
                }
                if pet.stance[leg] {
                    let first = *held[leg].get_or_insert(c);
                    slide = slide.max(Vec2::new(c.x - first.x, c.z - first.z).length());
                    lift = lift.max(c.y.abs());
                }
            }
            was = pet.stance;
        }
        let speed = (pet.pos.y - z0) / (end - start);
        let lands = |leg: usize| -> Vec<(f32, Vec3)> { events.iter().filter(|e| e.1 == leg && e.2).map(|e| (e.0, e.3)).collect() };
        let hl = lands(2);
        let period = (hl[hl.len() - 1].0 - hl[0].0) / (hl.len() - 1) as f32;
        let stride = (hl[hl.len() - 1].1.z - hl[0].1.z) / (hl.len() - 1) as f32;
        let mut duty = [0.0f32; 4];
        let mut lag = [0.0f32; 4];
        for leg in 0..4 {
            duty[leg] = rows.iter().filter(|r| r[leg]).count() as f32 / rows.len() as f32;
            let l = lands(leg);
            // Mean landing time after the left hind's, in strides.
            let (mut sx, mut sy) = (0.0f32, 0.0f32);
            for (time, _) in &l {
                let d = ((time - hl[0].0) / period).rem_euclid(1.0) * std::f32::consts::TAU;
                sx += d.cos();
                sy += d.sin();
            }
            lag[leg] = (sy.atan2(sx) / std::f32::consts::TAU).rem_euclid(1.0);
            if lag[leg] > 0.97 {
                lag[leg] = 0.0;
            }
        }
        // A hind paw's landing against the last print of the front paw on its side.
        let mut register = 0.0f32;
        let mut n = 0.0;
        for (hind, front) in [(2usize, 0usize), (3, 1)] {
            let prints = lands(front);
            for (time, at) in lands(hind) {
                if let Some((_, print)) = prints.iter().filter(|p| p.0 < time - 0.5 * period).last() {
                    register += at.z - print.z;
                    n += 1.0;
                }
            }
        }
        // The support chart of one stride: a row per leg, # on the ground.
        let per = (period / dt).round() as usize;
        let from = ((hl[1].0 - start) / dt) as usize;
        let mut chart = String::new();
        for (leg, name) in [(2usize, "LH"), (0, "LF"), (3, "RH"), (1, "RF")] {
            chart += name;
            chart += " ";
            for col in 0..40 {
                let r = rows[(from + col * per / 40).min(rows.len() - 1)];
                chart.push(if r[leg] { '#' } else { '.' });
            }
            chart.push('\n');
        }
        chart += "n  ";
        for col in 0..40 {
            let r = rows[(from + col * per / 40).min(rows.len() - 1)];
            chart += &r.iter().filter(|x| **x).count().to_string();
        }
        GaitReport { duty, lag, slide, lift, stride, cadence: 1.0 / period, speed, register: register / f32::max(n, 1.0), chart }
    }

    /// The walk is a cat's walk: four beats in lateral sequence (left hind,
    /// left front, right hind, right front, a quarter stride apart), each
    /// paw down about 63 % of the stride (so three paws, then two, carry
    /// it), the hind paw landing near the front paw's print, planted paws
    /// not sliding (< 3 mm). The trot: diagonal pairs together, a moment
    /// in the air.
    #[test]
    fn the_walk_is_a_lateral_sequence_and_paws_do_not_slide() {
        let w = gait_report(false);
        eprintln!(
            "walk: speed {:.3} m/s, stride {:.3} m, {:.2} strides/s\n duty FL {:.2} FR {:.2} HL {:.2} HR {:.2}\n lands after LH: LF {:.2} RH {:.2} RF {:.2}\n slide {:.2} mm, lift {:.2} mm, hind paw lands {:+.0} mm from the front print\n{}",
            w.speed, w.stride, w.cadence, w.duty[0], w.duty[1], w.duty[2], w.duty[3], w.lag[0], w.lag[3], w.lag[1],
            w.slide * 1000.0, w.lift * 1000.0, w.register * 1000.0, w.chart
        );
        assert!((w.speed - WALK).abs() < 0.03, "{}", w.speed);
        assert!((w.stride * w.cadence - w.speed).abs() < 0.01, "stride x cadence = speed");
        for leg in 0..4 {
            assert!((0.58..0.68).contains(&w.duty[leg]), "duty {:?}", w.duty);
        }
        assert!((w.lag[0] - 0.25).abs() < 0.04 && (w.lag[3] - 0.5).abs() < 0.04 && (w.lag[1] - 0.75).abs() < 0.04, "{:?}", w.lag);
        assert!(w.slide < 0.003, "slide {} m", w.slide);
        assert!(w.lift < 0.003, "lift {} m", w.lift);
        assert!(w.register.abs() < 0.04, "register {} m", w.register);
        // Three and two paws down in turn, never fewer.
        let counts: Vec<u32> = w.chart.lines().last().unwrap()[3..].chars().map(|c| c.to_digit(10).unwrap()).collect();
        assert!(counts.iter().all(|c| *c == 2 || *c == 3), "{counts:?}");
        let t = gait_report(true);
        eprintln!(
            "trot: speed {:.3} m/s, stride {:.3} m, {:.2} strides/s\n duty FL {:.2} FR {:.2} HL {:.2} HR {:.2}\n lands after LH: LF {:.2} RH {:.2} RF {:.2}\n slide {:.2} mm, lift {:.2} mm\n{}",
            t.speed, t.stride, t.cadence, t.duty[0], t.duty[1], t.duty[2], t.duty[3], t.lag[0], t.lag[3], t.lag[1],
            t.slide * 1000.0, t.lift * 1000.0, t.chart
        );
        assert!(t.speed > 0.9);
        for leg in 0..4 {
            assert!((0.4..0.5).contains(&t.duty[leg]), "duty {:?}", t.duty);
        }
        // Left hind with right front, right hind with left front.
        let near = |a: f32, b: f32| (a - b).rem_euclid(1.0).min((b - a).rem_euclid(1.0)) < 0.04;
        assert!(near(t.lag[1], 0.0) && near(t.lag[0], 0.5) && near(t.lag[3], 0.5), "{:?}", t.lag);
        assert!(t.slide < 0.003 && t.lift < 0.003, "slide {} lift {}", t.slide, t.lift);
    }

    // ---- A plain CPU picture of the posed skin (no GPU needed), to look
    // at the shape and the motion while the GPU is busy.

    struct Soft {
        built: Built,
    }

    fn soft() -> &'static Soft {
        static S: OnceLock<Soft> = OnceLock::new();
        S.get_or_init(|| Soft { built: build() })
    }

    /// Orthographic view from `yaw` (0 the cat's front, 90 its left side)
    /// and `pitch` degrees, `scale` pixels per metre, looking at `centre`.
    fn soft_render(palette: &[Mat4], yaw: f32, pitch: f32, centre: Vec3, scale: f32, w: u32, h: u32) -> crate::render::Frame {
        let (yaw, pitch) = (yaw.to_radians(), pitch.to_radians());
        let c = Vec3::new(yaw.sin() * pitch.cos(), pitch.sin(), yaw.cos() * pitch.cos());
        let r = Vec3::Y.cross(c).normalize_or(Vec3::X);
        let u = c.cross(r);
        let light = (c + 0.7 * u - 0.5 * r).normalize();
        let mut rgb = vec![0u8; (w * h * 3) as usize];
        for px in rgb.chunks_mut(3) {
            px.copy_from_slice(&[34, 38, 50]);
        }
        let mut depth = vec![f32::MIN; (w * h) as usize];
        let s = soft();
        let (side, high) = (s.built.side, s.built.high);
        // The floor line.
        let floor_y = (h as f32 * 0.5 + centre.dot(u) * scale) as i32;
        if pitch.abs() < 0.3 && floor_y >= 0 && (floor_y as u32) < h {
            for x in 0..w {
                let o = ((floor_y as u32 * w + x) * 3) as usize;
                rgb[o..o + 3].copy_from_slice(&[70, 74, 86]);
            }
        }
        for prim in &s.built.prims {
            let posed: Vec<(Vec3, Vec3)> = prim
                .vertices
                .iter()
                .map(|v| {
                    let mut m = Mat4::ZERO;
                    for k in 0..4 {
                        m += palette[v.joints[k] as usize] * v.weights[k];
                    }
                    (m.transform_point3(v.p), m.transform_vector3(v.n).normalize_or(Vec3::Y))
                })
                .collect();
            for t in prim.indices.chunks(3) {
                let [a, b, d] = [t[0] as usize, t[1] as usize, t[2] as usize];
                let sp = [a, b, d].map(|i| {
                    let q = posed[i].0 - centre;
                    Vec3::new(w as f32 * 0.5 + q.dot(r) * scale, h as f32 * 0.5 - q.dot(u) * scale, q.dot(c))
                });
                let area = (sp[1].x - sp[0].x) * (sp[2].y - sp[0].y) - (sp[2].x - sp[0].x) * (sp[1].y - sp[0].y);
                if area.abs() < 1e-9 {
                    continue;
                }
                let (x0, x1) = (sp.iter().map(|p| p.x).fold(f32::MAX, f32::min).floor().max(0.0) as u32, sp.iter().map(|p| p.x).fold(f32::MIN, f32::max).ceil().min(w as f32 - 1.0) as u32);
                let (y0, y1) = (sp.iter().map(|p| p.y).fold(f32::MAX, f32::min).floor().max(0.0) as u32, sp.iter().map(|p| p.y).fold(f32::MIN, f32::max).ceil().min(h as f32 - 1.0) as u32);
                for y in y0..=y1 {
                    for x in x0..=x1 {
                        let (fx, fy) = (x as f32 + 0.5, y as f32 + 0.5);
                        let w0 = ((sp[1].x - fx) * (sp[2].y - fy) - (sp[2].x - fx) * (sp[1].y - fy)) / area;
                        let w1 = ((sp[2].x - fx) * (sp[0].y - fy) - (sp[0].x - fx) * (sp[2].y - fy)) / area;
                        let w2 = 1.0 - w0 - w1;
                        if w0 < 0.0 || w1 < 0.0 || w2 < 0.0 {
                            continue;
                        }
                        let z = sp[0].z * w0 + sp[1].z * w1 + sp[2].z * w2;
                        let o = (y * w + x) as usize;
                        if z <= depth[o] {
                            continue;
                        }
                        depth[o] = z;
                        let n = (posed[a].1 * w0 + posed[b].1 * w1 + posed[d].1 * w2).normalize_or(Vec3::Y);
                        let uv = prim.vertices[a].uv * w0 + prim.vertices[b].uv * w1 + prim.vertices[d].uv * w2;
                        let (tx, ty) = (((uv.x * side as f32) as u32).min(side - 1), ((uv.y * high as f32) as u32).min(high - 1));
                        let to = ((ty * side + tx) * 4) as usize;
                        let lit = 0.32 + 0.68 * n.dot(light).max(0.0) + 0.12 * (1.0 - n.dot(c).abs()).powi(3);
                        for k in 0..3 {
                            let lin = (s.built.atlas[to + k] as f32 / 255.0).powf(2.2) * lit;
                            rgb[o * 3 + k] = (lin.clamp(0.0, 1.0).powf(1.0 / 2.2) * 255.0) as u8;
                        }
                    }
                }
            }
        }
        crate::render::Frame { width: w, height: h, rgb, alpha: vec![255; (w * h) as usize], transparent: false }
    }

    fn pose_palette(pose: &Pose) -> Vec<Mat4> {
        let (m, _) = skeleton(pose, 0.8);
        (0..JOINT_COUNT).map(|j| m[j] * Mat4::from_translation(-rest(j))).collect()
    }

    /// `cargo test --release --lib pet::tests::soft_sheets -- --ignored`
    /// writes target/out/cat-<CAT_TAG>-*.png without touching the GPU.
    #[test]
    #[ignore]
    fn soft_sheets() {
        let tag = std::env::var("CAT_TAG").unwrap_or_else(|_| "soft".into());
        let mid = Vec3::new(0.0, 0.17, -0.1);
        let stand = pose_palette(&Pose::stand());
        let frames: Vec<_> = (0..8).map(|k| soft_render(&stand, k as f32 * 45.0, 10.0, mid, 900.0, 800, 420)).collect();
        save_sheet(&format!("cat-{tag}-turntable"), &frames, 2);
        // The face.
        let mut blink = Pose::stand();
        blink.eyes = [0.0, 0.5];
        blink.jaw = 1.0;
        let head = Vec3::new(0.0, 0.272, 0.205);
        let frames = vec![
            soft_render(&stand, 0.0, 4.0, head, 4200.0, 640, 560),
            soft_render(&stand, 40.0, 6.0, head, 4200.0, 640, 560),
            soft_render(&stand, 90.0, 4.0, head, 4200.0, 640, 560),
            soft_render(&pose_palette(&blink), 25.0, 4.0, head, 4200.0, 640, 560),
        ];
        save_sheet(&format!("cat-{tag}-face"), &frames, 4);
        // Walk: side, top; the hind quarter from three angles.
        let walk = walk_palettes(8, false);
        let side: Vec<_> = walk.iter().map(|p| soft_render(p, 90.0, 3.0, mid, 900.0, 800, 400)).collect();
        save_sheet(&format!("cat-{tag}-walk-side"), &side, 2);
        let top: Vec<_> = walk.iter().map(|p| soft_render(p, 90.0, 88.0, Vec3::new(0.0, 0.2, -0.1), 900.0, 800, 240)).collect();
        save_sheet(&format!("cat-{tag}-walk-top"), &top, 2);
        let hq = Vec3::new(0.0, 0.13, -0.15);
        let mut frames = Vec::new();
        for p in [&walk[1], &walk[5]] {
            for (yaw, pitch) in [(90.0, 4.0), (140.0, 14.0), (155.0, 25.0)] {
                frames.push(soft_render(p, yaw, pitch, hq, 2300.0, 720, 640));
            }
        }
        save_sheet(&format!("cat-{tag}-hind"), &frames, 3);
        let trot = walk_palettes(4, true);
        let frames: Vec<_> = trot.iter().map(|p| soft_render(p, 90.0, 3.0, mid, 900.0, 800, 400)).collect();
        save_sheet(&format!("cat-{tag}-trot-side"), &frames, 2);
        // The resting poses.
        let mut groom = Pose::sit();
        groom.feet[0] = Vec3::new(0.008, 0.185, 0.155);
        groom.paw_pitch[0] = 1.0;
        groom.neck_pitch += 0.35;
        groom.head_pitch += 0.45;
        groom.jaw = 0.4;
        let mut frames = Vec::new();
        for pose in [Pose::sit(), groom, Pose::loaf(), Pose::side(), Pose::stretch(), Pose::sleep()] {
            let p = pose_palette(&pose);
            frames.push(soft_render(&p, 90.0, 6.0, Vec3::new(0.0, 0.14, -0.05), 1000.0, 700, 420));
            frames.push(soft_render(&p, 35.0, 14.0, Vec3::new(0.0, 0.14, -0.05), 1000.0, 700, 420));
        }
        save_sheet(&format!("cat-{tag}-poses"), &frames, 4);
    }

    /// The trunk's outline at rest: deep chest, tucked flank, a waist
    /// behind the ribs, hips no wider than the ribcage (an ideal-weight
    /// house cat: WSAVA body condition 5 of 9).
    #[test]
    fn the_trunk_has_a_chest_a_tuck_and_a_waist() {
        let built = &soft().built;
        // Depth near the midline and half width above the legs, in a slice round z.
        let slice = |z: f32| {
            let (mut lo, mut hi, mut wide) = (f32::MAX, f32::MIN, 0.0f32);
            for v in &built.prims[0].vertices {
                if (v.p.z - z).abs() < 0.012 {
                    if v.p.x.abs() < 0.02 {
                        lo = lo.min(v.p.y);
                        hi = hi.max(v.p.y);
                    }
                    if v.p.y > 0.16 {
                        wide = wide.max(v.p.x.abs());
                    }
                }
            }
            (lo, hi, wide)
        };
        let (chest, flank, hips) = (slice(0.05), slice(-0.055), slice(-0.125));
        let withers = built.prims[0].vertices.iter().filter(|v| (v.p.z - 0.05).abs() < 0.03).map(|v| v.p.y).fold(0.0, f32::max);
        eprintln!(
            "chest depth {:.3} (belly at {:.3}, {:.0} % of the height at the withers {:.3}), flank depth {:.3} ({:.0} % of the chest), half widths: ribs {:.3}, waist {:.3}, hips {:.3}",
            chest.1 - chest.0, chest.0, 100.0 * chest.0 / withers, withers, flank.1 - flank.0, 100.0 * (flank.1 - flank.0) / (chest.1 - chest.0), chest.2, flank.2, hips.2
        );
        let ratio = (flank.1 - flank.0) / (chest.1 - chest.0);
        assert!((0.62..0.82).contains(&ratio), "flank / chest depth {ratio}");
        assert!(flank.2 < chest.2 && hips.2 <= chest.2 + 0.004, "ribs {} waist {} hips {}", chest.2, flank.2, hips.2);
    }

    /// Walking onto, across and off a rug 3 cm thick: the planted paws
    /// stand on its top (and on the floor beside it), and the body rides
    /// up with it.
    #[test]
    fn paws_stand_on_a_rug() {
        let floors = [([-1.0f32, 1.0, 1.0, 3.0], 0.03f32)];
        let mut pet = Pet::new(1, Vec2::new(0.0, -1.0), 0.0);
        pet.act = Act::Stand;
        let area = [-5.0, 5.0, -3.0, 40.0];
        let dt = 1.0 / 120.0;
        let (mut worst, mut on_rug, mut top) = (0.0f32, 0usize, 0.0f32);
        for _ in 0..120 * 14 {
            pet.walk_to(Vec2::new(0.0, 5.0), false);
            pet.step(&Input { dt, obstacles: &[], people: &[], main: None, camera: None, bed: None, floors: &floors, area });
            top = top.max(pet.y);
            for leg in 0..4 {
                if pet.stance[leg] && pet.gait_w > 0.999 {
                    let c = pet.contacts[leg];
                    let want = ground_at(&floors, c.x, c.z);
                    if (c.y - want).abs() > worst + 0.002 {
                        eprintln!("leg {leg} contact {c:?} want {want} planted {:?} body {:?} y {}", pet.feet[leg].planted, pet.pos, pet.y);
                    }
                    worst = worst.max((c.y - want).abs());
                    if want > 0.029 {
                        on_rug += 1;
                    }
                }
            }
        }
        eprintln!("rug: worst paw height error {:.1} mm, {} paw-frames on the rug, body rose {:.1} mm", worst * 1000.0, on_rug, top * 1000.0);
        assert!(worst < 0.004 && on_rug > 500 && top > 0.025, "worst {worst} on_rug {on_rug} top {top}");
        assert!(pet.pos.y > 4.5, "it got across: {:?}", pet.pos);
    }
}
