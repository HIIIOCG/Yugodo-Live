//! Prefabs: detailed furniture and small props built in code (the `prefab`
//! part shape of `crate::feature`).
//!
//! [`build`] makes a prefab in its natural proportions out of
//! `crate::shapes` primitives, lathed profiles, swept tubes and leaf
//! surfaces, then stretches the whole thing to fill the part's `size` box,
//! centred on the origin (up = +y, front = +z). Each material slot
//! ("frame", "leaf", ...) is its own mesh so it can carry its own colour and
//! `material`. The same name, size, params and seed always give the same mesh.

use std::f32::consts::{FRAC_PI_2, PI, TAU};

use glam::{Mat3, Mat4, Quat, Vec2, Vec3};
use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::feature::{Part, Shape};
use crate::shapes::{Mesh, ShapeOpts};
use crate::texgen::Material;

/// No prefab goes over this many triangles (all slots, any params).
pub const MAX_TRIANGLES: usize = 20_000;

/// A slot's look when the part's `slots` says nothing about it.
pub struct SlotDefault {
    pub name: &'static str,
    pub color: &'static str,
    pub material: Material,
    pub metallic: f32,
    pub roughness: f32,
    /// Glows with this colour (`emissive_strength` of the part).
    pub emissive: Option<&'static str>,
}

const fn slot(name: &'static str, color: &'static str, material: Material, metallic: f32, roughness: f32) -> SlotDefault {
    SlotDefault { name, color, material, metallic, roughness, emissive: None }
}

const fn glow(name: &'static str, color: &'static str) -> SlotDefault {
    SlotDefault { name, color, material: Material::Plain, metallic: 0.0, roughness: 0.4, emissive: Some(color) }
}

pub struct Prefab {
    pub name: &'static str,
    pub slots: &'static [SlotDefault],
    /// Its `params` (besides `seed`), for the docs and error messages.
    pub params: &'static str,
    /// A good `size` (m) for it.
    pub size: [f32; 3],
}

use Material as M;

pub const PREFABS: &[Prefab] = &[
    Prefab {
        name: "office_chair",
        slots: &[slot("frame", "2A2B2F", M::MetalPainted, 0.5, 0.4), slot("cushion", "34465A", M::Fabric, 0.0, 0.9), slot("wheel", "151515", M::Rubber, 0.0, 0.8)],
        params: "legs 3-8 (5), arms true/false (true), headrest true/false (false)",
        size: [0.66, 1.1, 0.66],
    },
    Prefab {
        name: "desk_lamp",
        slots: &[slot("frame", "E6E2D8", M::MetalPainted, 0.4, 0.4), slot("shade", "E6E2D8", M::MetalPainted, 0.4, 0.4), glow("bulb", "FFF1D0")],
        params: "lift 10-85 degrees (60), head 0-90 degrees (50)",
        size: [0.16, 0.45, 0.36],
    },
    Prefab {
        name: "floor_lamp",
        slots: &[slot("frame", "2B2B2B", M::MetalBrushed, 1.0, 0.35), slot("shade", "EFE6D2", M::Fabric, 0.0, 0.9), glow("bulb", "FFE9C0")],
        params: "shade \"drum\" / \"cone\" (drum)",
        size: [0.42, 1.55, 0.42],
    },
    Prefab {
        name: "pendant_lamp",
        slots: &[slot("cord", "202020", M::Plain, 0.0, 0.6), slot("shade", "1E3A34", M::MetalPainted, 0.5, 0.35), glow("bulb", "FFE9C0")],
        params: "cord 0.05-3 m (0.6), shade \"dome\" / \"cone\" / \"globe\" (dome)",
        size: [0.4, 0.95, 0.4],
    },
    Prefab {
        name: "monstera",
        slots: &[
            slot("pot", "C8C2B8", M::Concrete, 0.0, 0.9),
            slot("soil", "3B2A1E", M::Plain, 0.0, 0.95),
            slot("stem", "4F7A35", M::Plain, 0.0, 0.5),
            slot("leaf", "2F6B2A", M::Plain, 0.0, 0.45),
        ],
        params: "leaves 3-10 (7)",
        size: [0.9, 1.0, 0.9],
    },
    Prefab {
        name: "potted_plant",
        slots: &[slot("pot", "B5653A", M::Plain, 0.0, 0.8), slot("soil", "3B2A1E", M::Plain, 0.0, 0.95), slot("leaf", "3E7A3A", M::Plain, 0.0, 0.5)],
        params: "leaves 4-40 (16), droop 0-1 (0.5)",
        size: [0.6, 0.7, 0.6],
    },
    Prefab {
        name: "book_row",
        slots: &[
            slot("cover_a", "8A2F2F", M::Plain, 0.0, 0.6),
            slot("cover_b", "2F4F7A", M::Plain, 0.0, 0.6),
            slot("cover_c", "3A6040", M::Plain, 0.0, 0.6),
            slot("pages", "F2ECDD", M::Paper, 0.0, 0.9),
        ],
        params: "count 1-40 (12), lean true/false (false: the last book leans)",
        size: [0.4, 0.28, 0.19],
    },
    Prefab {
        name: "mug",
        slots: &[slot("body", "F2F0EA", M::Plain, 0.0, 0.15), slot("coffee", "3B2416", M::Plain, 0.0, 0.1)],
        params: "filled true/false (true)",
        size: [0.125, 0.096, 0.084],
    },
    Prefab {
        name: "keyboard",
        slots: &[slot("case", "2A2A2E", M::Plain, 0.0, 0.5), slot("key", "3A3A3F", M::Plain, 0.0, 0.6)],
        params: "layout \"full\" / \"tkl\" / \"compact\" (tkl)",
        size: [0.36, 0.035, 0.14],
    },
    Prefab {
        name: "headphones",
        slots: &[slot("band", "1E1E22", M::Plain, 0.3, 0.4), slot("pad", "2A2A2A", M::Leather, 0.0, 0.7), slot("cup", "2E2E33", M::PlasticGlossy, 0.0, 0.3)],
        params: "(none)",
        size: [0.18, 0.23, 0.11],
    },
    Prefab {
        name: "cushion",
        slots: &[slot("fabric", "B8A68A", M::Fabric, 0.0, 0.9), slot("piping", "8A7A62", M::Fabric, 0.0, 0.9)],
        params: "piping true/false (true), puff 0-1 (0.5: how full), squash 0-1 (0: the back panel pressed flat under weight); simulated, size x / y = the cloth's cut",
        size: [0.45, 0.45, 0.16],
    },
    Prefab {
        name: "soft_box",
        slots: &[slot("fabric", "8F8576", M::Fabric, 0.0, 0.9), slot("piping", "6E655A", M::Fabric, 0.0, 0.9)],
        params: "radius 0.005-0.15 m (auto), puff 0-1 (0.5: top crowns, sides bow out), sag 0-1 (0: sat-in dent), sit -1..1 (0: where along the width the dent is), piping \"both\" / \"top\" / \"none\" (both), wrinkle 0-1 (0.5)",
        size: [0.64, 0.16, 0.72],
    },
    Prefab {
        name: "throw",
        slots: &[slot("cloth", "C9BFAE", M::Fabric, 0.0, 0.95), slot("fringe", "C9BFAE", M::Fabric, 0.0, 0.95)],
        params: "inner 0-1 (0.45: inside drop as a share of the outside one), folds 0-1 (0.5: how much longer than the arm it lies on, it bunches), fringe true/false (true), arm_width m (size x - 0.025), arm_radius m (auto), seat m below the arm top on the inside (0.24); simulated",
        size: [0.26, 0.42, 0.56],
    },
    Prefab {
        name: "ficus",
        slots: &[
            slot("pot", "8C8781", M::Concrete, 0.0, 0.85),
            slot("saucer", "5E5A55", M::Concrete, 0.0, 0.85),
            slot("soil", "3B2B20", M::Concrete, 0.0, 0.95),
            slot("mulch", "5A3F2A", M::Concrete, 0.0, 0.9),
            slot("perlite", "E8E4DC", M::Plain, 0.0, 0.8),
            slot("bark", "5E4B3A", M::Concrete, 0.0, 0.85),
            slot("leaf", "2E5B28", M::Plain, 0.0, 0.45),
            slot("vein", "93AE78", M::Plain, 0.0, 0.5),
        ],
        params: "branches 0-6 (3), leaves 0.1-1 (0.6: how dense), lean 0-1 (0.5: toward the light), toward degrees (180: -z); grown by rules (pot and soil, apical dominance, 137.5° spiral, petioles, old leaves dropped below)",
        size: [0.9, 1.9, 0.9],
    },
    Prefab {
        name: "headphones_stand",
        slots: &[
            slot("base", "5E4330", M::WoodDark, 0.0, 0.5),
            slot("foot", "141416", M::Rubber, 0.0, 0.85),
            slot("metal", "B9BCC1", M::MetalBrushed, 1.0, 0.35),
            slot("band", "CFCAC2", M::Plain, 0.2, 0.35),
            slot("cushion", "B4ADA3", M::Leather, 0.0, 0.5),
            slot("cup", "D8D2C8", M::Plain, 0.0, 0.4),
            slot("pad", "B4ADA3", M::Leather, 0.0, 0.5),
            slot("seam", "8E877D", M::Plain, 0.0, 0.6),
            slot("cable", "E2DDD4", M::Rubber, 0.0, 0.7),
        ],
        params: "cable true/false (true); natural size (base on y 0, centred on the pole), headphones hang on the cradle by their band cushion",
        size: [0.13, 0.31, 0.27],
    },
    Prefab {
        name: "trailing_plant",
        slots: &[
            slot("soil", "3B2B20", M::Concrete, 0.0, 0.95),
            slot("perlite", "E8E4DC", M::Plain, 0.0, 0.8),
            slot("stem", "5C7A3A", M::Plain, 0.0, 0.6),
            slot("leaf", "3E7A34", M::Plain, 0.0, 0.45),
        ],
        params: "vines 2-12 (7), length 0.1-1.5 m (0.6), rim 0.03-0.3 m (0.09: the pot's rim radius; origin = middle of the soil), leaf \"heart\" / \"round\" (heart); grown by rules (vines arch over the rim and hang, alternate leaves on petioles, smaller toward the tip); natural size, no pot (sits in yours)",
        size: [0.4, 0.8, 0.4],
    },
    Prefab {
        name: "picture_frame",
        slots: &[slot("frame", "5A3A22", M::WoodDark, 0.0, 0.6), slot("mat", "F4F1EA", M::Paper, 0.0, 0.9), slot("art", "6A8CA8", M::Plain, 0.0, 0.7)],
        params: "mat true/false (true), stand true/false (false: a desk easel leg)",
        size: [0.3, 0.4, 0.03],
    },
];

pub fn find(name: &str) -> Option<&'static Prefab> {
    PREFABS.iter().find(|p| p.name == name)
}

pub fn names() -> Vec<&'static str> {
    PREFABS.iter().map(|p| p.name).collect()
}

/// A part's `slots` entry: overrides one slot's look.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct Slot {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub color: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub material: Option<Material>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub metallic: Option<f32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub roughness: Option<f32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub emissive: Option<String>,
}

// ---------------------------------------------------------------------------
// Building one prefab.

/// One mesh per material slot (empty slots left out), filling `size`.
pub fn build(name: &str, size: [f32; 3], params: &Value, seed: u32) -> Result<Vec<(String, Mesh)>, String> {
    if natural(name) {
        // Simulated cloth: run once per distinct part.
        let key = format!("{name}|{size:?}|{params}|{seed}");
        return cached(key, || build_now(name, size, params, seed));
    }
    build_now(name, size, params, seed)
}

fn build_now(name: &str, size: [f32; 3], params: &Value, seed: u32) -> Result<Vec<(String, Mesh)>, String> {
    let prefab = find(name).ok_or_else(|| format!("unknown prefab {name:?}; known: {}", names().join(", ")))?;
    if !size.iter().all(|s| s.is_finite() && *s > 0.0) {
        return Err(format!("prefab {name}: size must be positive"));
    }
    if !params.is_null() && !params.is_object() {
        return Err(format!("prefab {name}: params must be an object"));
    }
    let p = Params { name, v: params };
    let mut k = Kit::new(prefab);
    let mut rng = Rng::new(seed);
    match name {
        "office_chair" => office_chair(&mut k, &p)?,
        "desk_lamp" => desk_lamp(&mut k, &p)?,
        "floor_lamp" => floor_lamp(&mut k, &p)?,
        "pendant_lamp" => pendant_lamp(&mut k, &p)?,
        "monstera" => monstera(&mut k, &p, &mut rng)?,
        "potted_plant" => potted_plant(&mut k, &p, &mut rng)?,
        "book_row" => book_row(&mut k, &p, &mut rng)?,
        "mug" => mug(&mut k, &p)?,
        "keyboard" => keyboard(&mut k, &p)?,
        "headphones" => headphones(&mut k),
        "cushion" => cushion(&mut k, &p, &mut rng, Vec3::from_array(size))?,
        "soft_box" => soft_box(&mut k, &p, &mut rng, Vec3::from_array(size))?,
        "throw" => throw(&mut k, &p, &mut rng, Vec3::from_array(size))?,
        "ficus" => ficus(&mut k, &p, &mut rng)?,
        "headphones_stand" => headphones_stand(&mut k, &p, &mut rng)?,
        "trailing_plant" => trailing_plant(&mut k, &p, &mut rng)?,
        "picture_frame" => picture_frame(&mut k, &p)?,
        _ => return Err(format!("prefab {name} has no builder")),
    }
    let mut out: Vec<(String, Mesh)> = k.slots.into_iter().filter(|(_, m)| m.triangles() > 0).collect();
    // Simulated cloth keeps the shape physics gave it: a throw lies on the
    // arm it was dropped on (stretching it would cut it into the arm), a
    // pillow is the cloth it was cut from, filled (it pulls in at the sides
    // and is as thick as its filling makes it). Upholstery (`soft_box`) does
    // fill its box: that box is the space it is packed into, bulges included.
    if !natural(name) {
        fit(&mut out, Vec3::from_array(size));
    }
    Ok(out)
}

/// Prefabs built at their real size (not stretched to fill `size`).
pub fn natural(name: &str) -> bool {
    matches!(name, "throw" | "cushion" | "headphones_stand" | "trailing_plant")
}

/// Seed of a part: `params.seed`, else from its position (two plants in
/// different spots differ, the same spot always looks the same).
pub fn seed_of(part: &Part) -> u32 {
    if let Some(s) = part.params.as_ref().and_then(|p| p.get("seed")).and_then(Value::as_f64) {
        return s as i64 as u32;
    }
    part.pos.iter().fold(2_166_136_261u32, |h, v| (h ^ v.to_bits()).wrapping_mul(16_777_619))
}

/// Check a `prefab` part: known name, readable params, known slots.
pub fn check(part: &Part) -> Result<(), String> {
    if part.shape != Shape::Prefab {
        return Err("\"prefab\" needs \"shape\":\"prefab\"".into());
    }
    let name = part.prefab.as_deref().ok_or_else(|| format!("shape prefab needs \"prefab\": one of {}", names().join(", ")))?;
    let prefab = find(name).ok_or_else(|| format!("unknown prefab {name:?}; known: {}", names().join(", ")))?;
    if let Some(slots) = &part.slots {
        for (key, s) in slots {
            if !prefab.slots.iter().any(|d| d.name == key) {
                let known: Vec<&str> = prefab.slots.iter().map(|d| d.name).collect();
                return Err(format!("prefab {name} has no slot {key:?}; slots: {}", known.join(", ")));
            }
            for c in [&s.color, &s.emissive].into_iter().flatten() {
                if crate::feature::parse_color(c).is_none() {
                    return Err(format!("slot {key}: color {c:?} is not RRGGBB"));
                }
            }
            for v in [s.metallic, s.roughness].into_iter().flatten() {
                if !(0.0..=1.0).contains(&v) {
                    return Err(format!("slot {key}: metallic / roughness 0-1"));
                }
            }
        }
    }
    let null = Value::Null;
    build(name, part.size, part.params.as_ref().unwrap_or(&null), seed_of(part)).map(|_| ())
}

/// The group's parts with each `prefab` part turned into one part per slot
/// (its look filled in) and that slot's ready mesh. Other parts come back
/// as they are, with no mesh; a prefab that fails to build stays one part
/// (`shapes::build` draws it as a box).
pub fn expand_parts(parts: &[&Part]) -> Vec<(Part, Option<Mesh>)> {
    let mut out = Vec::with_capacity(parts.len());
    for &part in parts {
        match expand(part) {
            Some(list) => out.extend(list.into_iter().map(|(p, m)| (p, Some(m)))),
            None => out.push((part.clone(), None)),
        }
    }
    out
}

fn expand(part: &Part) -> Option<Vec<(Part, Mesh)>> {
    if part.shape != Shape::Prefab {
        return None;
    }
    let name = part.prefab.as_deref()?;
    let prefab = find(name)?;
    let null = Value::Null;
    let meshes = build(name, part.size, part.params.as_ref().unwrap_or(&null), seed_of(part)).ok()?;
    let list = meshes
        .into_iter()
        .filter_map(|(slot, mesh)| {
            let d = prefab.slots.iter().find(|s| s.name == slot)?;
            let o = part.slots.as_ref().and_then(|m| m.get(&slot)).cloned().unwrap_or_default();
            let mut q = part.clone();
            q.prefab = None;
            q.params = None;
            q.slots = None;
            q.screen = None;
            q.light = None;
            q.color = o.color.unwrap_or_else(|| d.color.to_string());
            q.material = o.material.unwrap_or(d.material);
            q.metallic = o.metallic.unwrap_or(d.metallic);
            q.roughness = o.roughness.unwrap_or(d.roughness);
            // The part's own `emissive` recolours the glowing slots.
            q.emissive = o.emissive.or_else(|| d.emissive.map(|c| part.emissive.clone().unwrap_or_else(|| c.to_string())));
            Some((q, mesh))
        })
        .collect();
    Some(list)
}

/// Some slot of this prefab part has a textured `material`.
pub fn textured(part: &Part) -> bool {
    if part.shape != Shape::Prefab {
        return false;
    }
    let Some(prefab) = part.prefab.as_deref().and_then(find) else { return false };
    prefab.slots.iter().any(|d| {
        let m = part.slots.as_ref().and_then(|s| s.get(d.name)).and_then(|s| s.material).unwrap_or(d.material);
        !m.is_plain()
    })
}

// ---------------------------------------------------------------------------
// Params.

struct Params<'a> {
    name: &'a str,
    v: &'a Value,
}

impl Params<'_> {
    fn get(&self, key: &str) -> Option<&Value> {
        self.v.get(key).filter(|v| !v.is_null())
    }

    fn num(&self, key: &str, default: f32, lo: f32, hi: f32) -> Result<f32, String> {
        match self.get(key) {
            None => Ok(default),
            Some(v) => v
                .as_f64()
                .map(|x| (x as f32).clamp(lo, hi))
                .filter(|x| x.is_finite())
                .ok_or_else(|| format!("prefab {}: {key} must be a number ({lo}-{hi})", self.name)),
        }
    }

    fn int(&self, key: &str, default: u32, lo: u32, hi: u32) -> Result<u32, String> {
        self.num(key, default as f32, lo as f32, hi as f32).map(|x| x.round() as u32)
    }

    fn flag(&self, key: &str, default: bool) -> Result<bool, String> {
        match self.get(key) {
            None => Ok(default),
            Some(v) => v.as_bool().ok_or_else(|| format!("prefab {}: {key} must be true or false", self.name)),
        }
    }

    fn pick(&self, key: &str, options: &[&'static str]) -> Result<&'static str, String> {
        match self.get(key) {
            None => Ok(options[0]),
            Some(v) => v
                .as_str()
                .and_then(|s| options.iter().find(|o| **o == s).copied())
                .ok_or_else(|| format!("prefab {}: {key} must be one of {}", self.name, options.join(", "))),
        }
    }
}

/// Small deterministic random numbers (SplitMix-style).
struct Rng(u64);

impl Rng {
    fn new(seed: u32) -> Self {
        Rng(seed as u64 ^ 0x9E37_79B9_7F4A_7C15)
    }

    fn next(&mut self) -> f32 {
        self.0 = self.0.wrapping_add(0x9E37_79B9_7F4A_7C15);
        let mut z = self.0;
        z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
        z ^= z >> 31;
        (z >> 40) as f32 / (1u64 << 24) as f32
    }

    fn range(&mut self, lo: f32, hi: f32) -> f32 {
        lo + (hi - lo) * self.next()
    }
}

// ---------------------------------------------------------------------------
// Mesh helpers.

struct Kit {
    slots: Vec<(String, Mesh)>,
}

impl Kit {
    fn new(p: &Prefab) -> Self {
        Kit { slots: p.slots.iter().map(|s| (s.name.to_string(), Mesh::new())).collect() }
    }

    fn add(&mut self, slot: &str, m: Mesh) {
        match self.slots.iter_mut().find(|(n, _)| n == slot) {
            Some((_, d)) => append(d, m),
            None => self.slots.push((slot.to_string(), m)),
        }
    }
}

fn vtx(m: &mut Mesh, p: Vec3, n: Vec3, uv: [f32; 2]) -> u32 {
    m.pos.push(p.to_array());
    m.nrm.push(n.normalize_or(Vec3::Y).to_array());
    m.uv.push(uv);
    (m.pos.len() - 1) as u32
}

/// One triangle, wound counter-clockwise from its normals' side; dropped
/// when two corners coincide.
fn tri(m: &mut Mesh, a: u32, b: u32, c: u32) {
    let p = |i: u32| Vec3::from_array(m.pos[i as usize]);
    let n = |i: u32| Vec3::from_array(m.nrm[i as usize]);
    let (pa, pb, pc) = (p(a), p(b), p(c));
    if pa == pb || pb == pc || pa == pc {
        return;
    }
    if (pb - pa).cross(pc - pa).dot(n(a) + n(b) + n(c)) < 0.0 {
        m.idx.extend([a, c, b]);
    } else {
        m.idx.extend([a, b, c]);
    }
}

/// Grid of `cols` x `rows` vertices from `first`; `keep(col, row)` says
/// which cells to fill.
fn grid(m: &mut Mesh, first: u32, cols: u32, rows: u32, keep: impl Fn(u32, u32) -> bool) {
    for r in 0..rows.saturating_sub(1) {
        for c in 0..cols.saturating_sub(1) {
            if !keep(c, r) {
                continue;
            }
            let a = first + r * cols + c;
            let (b, d, e) = (a + 1, a + cols, a + cols + 1);
            tri(m, a, b, e);
            tri(m, a, e, d);
        }
    }
}

fn append(d: &mut Mesh, s: Mesh) {
    let o = d.pos.len() as u32;
    d.pos.extend(s.pos);
    d.nrm.extend(s.nrm);
    d.uv.extend(s.uv);
    d.idx.extend(s.idx.into_iter().map(|i| i + o));
}

fn transform(mut m: Mesh, t: Mat4) -> Mesh {
    let nm = Mat3::from_mat4(t).inverse().transpose();
    for p in &mut m.pos {
        *p = t.transform_point3(Vec3::from_array(*p)).to_array();
    }
    for n in &mut m.nrm {
        *n = (nm * Vec3::from_array(*n)).normalize_or(Vec3::Y).to_array();
    }
    if t.determinant() < 0.0 {
        for c in m.idx.chunks_mut(3) {
            c.swap(1, 2);
        }
    }
    m
}

fn place(m: Mesh, pos: Vec3, rot: Quat) -> Mesh {
    transform(m, Mat4::from_rotation_translation(rot, pos))
}

/// A `crate::shapes` primitive of full size `size`, centred at the origin.
fn prim(shape: Shape, size: Vec3, radius: f32, segments: u32) -> Mesh {
    let o = ShapeOpts { radius: Some(radius), segments: Some(segments), ..Default::default() };
    crate::shapes::build(shape, size * 0.5, &o)
}

fn rbox(size: Vec3, radius: f32) -> Mesh {
    prim(Shape::RoundedBox, size, radius, 16)
}

/// A cylinder of diameter `d` from `a` to `b`.
fn rod(a: Vec3, b: Vec3, d: f32, segments: u32) -> Mesh {
    let axis = b - a;
    let m = prim(Shape::Cylinder, Vec3::new(d, axis.length().max(1e-4), d), 0.0, segments);
    place(m, (a + b) * 0.5, Quat::from_rotation_arc(Vec3::Y, axis.normalize_or(Vec3::Y)))
}

fn sphere(c: Vec3, d: f32, segments: u32) -> Mesh {
    place(prim(Shape::Sphere, Vec3::splat(d), 0.0, segments), c, Quat::IDENTITY)
}

/// 2D outward normals of a profile: across each segment, averaged at shared
/// points; a repeated point makes a crease (each copy keeps its own side).
/// With `closed` the last point joins the first.
fn profile_normals(pts: &[Vec2], closed: bool) -> Vec<Vec2> {
    let n = pts.len();
    let seg = |a: Vec2, b: Vec2| -> Option<Vec2> {
        let d = b - a;
        (d.length_squared() > 1e-14).then(|| Vec2::new(d.y, -d.x).normalize())
    };
    (0..n)
        .map(|i| {
            let prev = if i > 0 { seg(pts[i - 1], pts[i]) } else if closed { seg(pts[n - 1], pts[0]) } else { None };
            let next = if i + 1 < n { seg(pts[i], pts[i + 1]) } else if closed { seg(pts[i], pts[0]) } else { None };
            match (prev, next) {
                (Some(a), Some(b)) => (a + b).normalize_or(a),
                (Some(a), None) | (None, Some(a)) => a,
                _ => Vec2::Y,
            }
        })
        .collect()
}

/// Turn a profile of (radius, height) points around +y. Walk the profile
/// with the outside on the left-hand turn: outward along the bottom, up the
/// outside, inward over the top (normals come out on that side).
fn lathe(pts: &[Vec2], segments: u32) -> Mesh {
    let mut m = Mesh::new();
    let nrm = profile_normals(pts, false);
    let mut len = vec![0.0f32];
    for w in pts.windows(2) {
        len.push(len.last().copied().unwrap_or(0.0) + (w[1] - w[0]).length());
    }
    let total = len.last().copied().unwrap_or(1.0).max(1e-6);
    for (j, (p, n)) in pts.iter().zip(&nrm).enumerate() {
        for i in 0..=segments {
            let a = i as f32 / segments as f32 * TAU;
            let (c, s) = if i == segments { (1.0, 0.0) } else { (a.cos(), a.sin()) };
            vtx(&mut m, Vec3::new(p.x * c, p.y, p.x * s), Vec3::new(n.x * c, n.y, n.x * s), [i as f32 / segments as f32, len[j] / total]);
        }
    }
    grid(&mut m, 0, segments + 1, pts.len() as u32, |_, _| true);
    m
}

/// Profile helper: a point twice (a crease).
fn hard(v: &mut Vec<Vec2>, x: f32, y: f32) {
    v.push(Vec2::new(x, y));
    v.push(Vec2::new(x, y));
}

fn circle(r: f32, n: u32) -> Vec<Vec2> {
    (0..n).map(|i| Vec2::from_angle(i as f32 / n as f32 * TAU) * r).collect()
}

/// Rounded rectangle `w` x `h` with corner radius `r`, counter-clockwise.
fn rounded_rect(w: f32, h: f32, r: f32, per_corner: u32) -> Vec<Vec2> {
    let r = r.min(w * 0.5).min(h * 0.5);
    let (hx, hy) = (w * 0.5 - r, h * 0.5 - r);
    let mut v = Vec::new();
    for (k, c) in [Vec2::new(hx, hy), Vec2::new(-hx, hy), Vec2::new(-hx, -hy), Vec2::new(hx, -hy)].into_iter().enumerate() {
        for i in 0..=per_corner {
            let a = (k as f32 + i as f32 / per_corner as f32) * FRAC_PI_2;
            v.push(c + Vec2::from_angle(a) * r);
        }
    }
    v
}

/// Sweep a closed counter-clockwise `profile` (x along the frame's normal,
/// y along its binormal) along `path`. `up` sets the first frame's normal;
/// frames follow the path without twisting, corners are mitred. `scale`
/// shrinks the profile along the way (0 = start, 1 = end). Open paths get
/// flat end caps when `caps`.
fn sweep(path: &[Vec3], profile: &[Vec2], up: Vec3, closed: bool, caps: bool, scale: impl Fn(f32) -> f32) -> Mesh {
    let mut m = Mesh::new();
    let n = path.len();
    if n < 2 || profile.len() < 3 {
        return m;
    }
    // Counter-clockwise, whichever way it was given.
    let area: f32 = (0..profile.len()).map(|i| profile[i].perp_dot(profile[(i + 1) % profile.len()])).sum();
    let flipped: Vec<Vec2> = profile.iter().rev().copied().collect();
    let profile: &[Vec2] = if area < 0.0 { &flipped } else { profile };
    let pn = profile_normals(profile, true);
    let segdir = |i: usize| (path[(i + 1) % n] - path[i]).normalize_or(Vec3::Z);
    let mut frames: Vec<(Vec3, Vec3, Vec3, Option<(Vec3, f32)>)> = Vec::with_capacity(n);
    let mut along = vec![0.0f32];
    for i in 1..n {
        along.push(along[i - 1] + (path[i] - path[i - 1]).length());
    }
    let total = along[n - 1].max(1e-6);
    let mut prev_t: Option<Vec3> = None;
    let mut nvec = Vec3::ZERO;
    for i in 0..n {
        let tin = if i > 0 { Some(segdir(i - 1)) } else if closed { Some(segdir(n - 1)) } else { None };
        let tout = if i + 1 < n || closed { Some(segdir(i)) } else { None };
        let t = match (tin, tout) {
            (Some(a), Some(b)) => (a + b).normalize_or(b),
            (Some(a), None) | (None, Some(a)) => a,
            _ => Vec3::Z,
        };
        nvec = match prev_t {
            None => {
                let u = if (up - t * up.dot(t)).length_squared() > 1e-6 { up } else if t.y.abs() < 0.9 { Vec3::Y } else { Vec3::X };
                (u - t * u.dot(t)).normalize()
            }
            Some(pt) => {
                let r = Quat::from_rotation_arc(pt, t) * nvec;
                (r - t * r.dot(t)).normalize_or(nvec)
            }
        };
        prev_t = Some(t);
        let miter = match (tin, tout) {
            (Some(a), Some(b)) => {
                let d = b - a;
                let d = (d - t * d.dot(t)).normalize_or_zero();
                (d != Vec3::ZERO).then(|| (d, t.dot(a).clamp(0.2, 1.0)))
            }
            _ => None,
        };
        frames.push((t, nvec, t.cross(nvec), miter));
    }
    let rows = if closed { n + 1 } else { n };
    let cols = profile.len() + 1;
    for j in 0..rows {
        let i = j % n;
        let (_, nv, bv, miter) = frames[i];
        let f = if j == n { 1.0 } else { along[i] / total };
        let k = scale(f);
        for c in 0..cols {
            let pi = c % profile.len();
            let mut off = (nv * profile[pi].x + bv * profile[pi].y) * k;
            let mut nn = nv * pn[pi].x + bv * pn[pi].y;
            if let Some((d, cs)) = miter {
                off += d * off.dot(d) * (1.0 / cs - 1.0);
                nn += d * nn.dot(d) * (cs - 1.0);
            }
            vtx(&mut m, path[i] + off, nn, [c as f32 / profile.len() as f32, f]);
        }
    }
    grid(&mut m, 0, cols as u32, rows as u32, |_, _| true);
    if caps && !closed {
        for (i, sign) in [(0usize, -1.0f32), (n - 1, 1.0)] {
            let (t, nv, bv, _) = frames[i];
            let k = scale(if i == 0 { 0.0 } else { 1.0 });
            if k <= 1e-6 {
                continue;
            }
            let nn = t * sign;
            let centre = vtx(&mut m, path[i], nn, [0.5, 0.5]);
            let first = m.pos.len() as u32;
            for p in profile {
                vtx(&mut m, path[i] + (nv * p.x + bv * p.y) * k, nn, [0.5 + p.x, 0.5 + p.y]);
            }
            let np = profile.len() as u32;
            for c in 0..np {
                tri(&mut m, centre, first + c, first + (c + 1) % np);
            }
        }
    }
    m
}

fn bezier(p0: Vec3, p1: Vec3, p2: Vec3, p3: Vec3, n: u32) -> Vec<Vec3> {
    (0..=n)
        .map(|i| {
            let t = i as f32 / n as f32;
            let u = 1.0 - t;
            p0 * (u * u * u) + p1 * (3.0 * u * u * t) + p2 * (3.0 * u * t * t) + p3 * (t * t * t)
        })
        .collect()
}

/// Stretch all slots together to fill `size`, centred on the origin.
fn fit(slots: &mut [(String, Mesh)], size: Vec3) {
    let (mut lo, mut hi) = (Vec3::splat(f32::MAX), Vec3::splat(f32::MIN));
    for (_, m) in slots.iter() {
        for p in &m.pos {
            lo = lo.min(Vec3::from_array(*p));
            hi = hi.max(Vec3::from_array(*p));
        }
    }
    if lo.x > hi.x {
        return;
    }
    let extent = (hi - lo).max(Vec3::splat(1e-6));
    let s = size / extent;
    let c = (lo + hi) * 0.5;
    for (_, m) in slots.iter_mut() {
        for p in &mut m.pos {
            *p = ((Vec3::from_array(*p) - c) * s).to_array();
        }
        for n in &mut m.nrm {
            *n = (Vec3::from_array(*n) / s).normalize_or(Vec3::Y).to_array();
        }
    }
}

/// A leaf blade, base at the origin, growing along +z and bending down.
struct Leaf {
    len: f32,
    /// Half-width at the widest.
    width: f32,
    /// Start angle above horizontal (rad) and how much it bends down over its length.
    pitch: f32,
    bend: f32,
    /// Width along the blade (u 0..1 → 0..1).
    shape: fn(f32) -> f32,
    /// Rows bend toward the tip at the edges (vein direction).
    slant: f32,
    /// The two halves fold up (V cross-section).
    fold: f32,
    rows: u32,
    cols: u32,
}

/// The leaf's two sides (a hair apart) with cells cut out where `cut(col,
/// row)` says; returns the mesh and the midrib line.
fn leaf(l: &Leaf, cut: impl Fn(u32, u32) -> bool) -> (Mesh, Vec<Vec3>) {
    let (rows, cols) = (l.rows + 1, l.cols + 1);
    // Centre line.
    let mut centre = Vec::with_capacity(rows as usize);
    let mut tangent = Vec::with_capacity(rows as usize);
    let mut p = Vec3::ZERO;
    for j in 0..rows {
        let u = j as f32 / l.rows as f32;
        let th = l.pitch - l.bend * u;
        let t = Vec3::new(0.0, th.sin(), th.cos());
        centre.push(p);
        tangent.push(t);
        p += t * (l.len / l.rows as f32);
    }
    let mut pos = Vec::with_capacity((rows * cols) as usize);
    for j in 0..rows {
        let u = j as f32 / l.rows as f32;
        let w = l.width * (l.shape)(u);
        let t = tangent[j as usize];
        let up = Vec3::new(0.0, t.z, -t.y);
        for i in 0..cols {
            let v = i as f32 / l.cols as f32 * 2.0 - 1.0;
            let x = v * w;
            pos.push(centre[j as usize] + Vec3::X * x + t * (x.abs() * l.slant) + up * (x.abs() * l.fold));
        }
    }
    let at = |i: u32, j: u32| pos[(j * cols + i) as usize];
    let mut m = Mesh::new();
    let mut nrm = Vec::with_capacity(pos.len());
    for j in 0..rows {
        for i in 0..cols {
            let du = at(i, (j + 1).min(rows - 1)) - at(i, j.saturating_sub(1));
            let dv = at((i + 1).min(cols - 1), j) - at(i.saturating_sub(1), j);
            let mut n = du.cross(dv);
            let t = tangent[j as usize];
            let up = Vec3::new(0.0, t.z, -t.y);
            if n.dot(up) < 0.0 {
                n = -n;
            }
            nrm.push(n.normalize_or(up));
        }
    }
    let eps = 0.0006;
    for side in [1.0f32, -1.0] {
        let first = m.pos.len() as u32;
        for j in 0..rows {
            for i in 0..cols {
                let n = nrm[(j * cols + i) as usize] * side;
                vtx(&mut m, at(i, j) + n * eps, n, [i as f32 / l.cols as f32, j as f32 / l.rows as f32]);
            }
        }
        grid(&mut m, first, cols, rows, |c, r| !cut(c, r));
    }
    (m, centre)
}

// ---------------------------------------------------------------------------
// The prefabs (natural sizes in metres; `fit` stretches them to the part).

fn office_chair(k: &mut Kit, p: &Params) -> Result<(), String> {
    let legs = p.int("legs", 5, 3, 8)?;
    let arms = p.flag("arms", true)?;
    let headrest = p.flag("headrest", false)?;
    // Star base, casters.
    k.add("frame", place(prim(Shape::Cylinder, Vec3::new(0.075, 0.06, 0.075), 0.0, 24), Vec3::new(0.0, 0.1, 0.0), Quat::IDENTITY));
    for i in 0..legs {
        let a = i as f32 / legs as f32 * TAU;
        let dir = Vec3::new(a.sin(), 0.0, a.cos());
        let rot = Quat::from_rotation_y(a);
        let leg = place(rbox(Vec3::new(0.05, 0.035, 0.29), 0.012), Vec3::ZERO, Quat::from_rotation_x(0.12));
        k.add("frame", place(leg, dir * 0.165 + Vec3::Y * 0.085, rot));
        k.add("frame", rod(dir * 0.3 + Vec3::Y * 0.07, dir * 0.3 + Vec3::Y * 0.045, 0.018, 12));
        k.add("frame", place(rbox(Vec3::new(0.05, 0.018, 0.05), 0.008), dir * 0.3 + Vec3::Y * 0.052, rot));
        for s in [-1.0f32, 1.0] {
            let wheel = place(prim(Shape::Cylinder, Vec3::new(0.046, 0.014, 0.046), 0.0, 20), Vec3::ZERO, Quat::from_rotation_z(FRAC_PI_2));
            let side = rot * Vec3::X * (0.012 * s);
            k.add("wheel", place(wheel, dir * 0.3 + side + Vec3::Y * 0.023, rot));
        }
    }
    // Gas lift and mechanism.
    k.add("frame", rod(Vec3::Y * 0.13, Vec3::Y * 0.31, 0.05, 20));
    k.add("frame", rod(Vec3::Y * 0.31, Vec3::Y * 0.42, 0.028, 16));
    k.add("frame", place(rbox(Vec3::new(0.2, 0.05, 0.22), 0.01), Vec3::new(0.0, 0.425, 0.0), Quat::IDENTITY));
    let lever = bezier(Vec3::new(0.09, 0.42, 0.05), Vec3::new(0.15, 0.42, 0.06), Vec3::new(0.18, 0.41, 0.08), Vec3::new(0.21, 0.405, 0.09), 6);
    k.add("frame", sweep(&lever, &circle(0.004, 8), Vec3::Y, false, true, |_| 1.0));
    k.add("wheel", place(prim(Shape::Capsule, Vec3::new(0.016, 0.03, 0.016), 0.0, 12), Vec3::new(0.215, 0.405, 0.092), Quat::from_rotation_z(FRAC_PI_2)));
    // Seat.
    k.add("frame", place(rbox(Vec3::new(0.48, 0.025, 0.46), 0.01), Vec3::new(0.0, 0.452, 0.02), Quat::IDENTITY));
    k.add("cushion", place(prim(Shape::RoundedBox, Vec3::new(0.5, 0.08, 0.48), 0.035, 24), Vec3::new(0.0, 0.5, 0.02), Quat::IDENTITY));
    // Back: a bent spine and a tilted cushion.
    let spine = bezier(Vec3::new(0.0, 0.43, -0.08), Vec3::new(0.0, 0.43, -0.27), Vec3::new(0.0, 0.5, -0.29), Vec3::new(0.0, 0.72, -0.31), 12);
    k.add("frame", sweep(&spine, &rounded_rect(0.06, 0.016, 0.006, 3), Vec3::X, false, true, |_| 1.0));
    let back_tilt = Quat::from_rotation_x(-0.17);
    k.add("cushion", place(prim(Shape::RoundedBox, Vec3::new(0.46, 0.56, 0.07), 0.03, 24), Vec3::new(0.0, 0.83, -0.29), back_tilt));
    if headrest {
        for s in [-1.0f32, 1.0] {
            k.add("frame", rod(Vec3::new(s * 0.08, 1.08, -0.36), Vec3::new(s * 0.08, 1.2, -0.38), 0.012, 10));
        }
        k.add("cushion", place(prim(Shape::RoundedBox, Vec3::new(0.3, 0.13, 0.07), 0.03, 24), Vec3::new(0.0, 1.24, -0.39), Quat::from_rotation_x(-0.25)));
    }
    if arms {
        for s in [-1.0f32, 1.0] {
            let post = bezier(Vec3::new(s * 0.2, 0.445, -0.02), Vec3::new(s * 0.26, 0.45, -0.02), Vec3::new(s * 0.27, 0.55, -0.03), Vec3::new(s * 0.27, 0.63, -0.04), 10);
            k.add("frame", sweep(&post, &rounded_rect(0.04, 0.018, 0.007, 3), Vec3::Z, false, true, |_| 1.0));
            k.add("cushion", place(rbox(Vec3::new(0.075, 0.03, 0.25), 0.014), Vec3::new(s * 0.27, 0.645, -0.02), Quat::IDENTITY));
        }
    }
    Ok(())
}

fn desk_lamp(k: &mut Kit, p: &Params) -> Result<(), String> {
    let lift = p.num("lift", 60.0, 10.0, 85.0)?.to_radians();
    let head = p.num("head", 50.0, 0.0, 90.0)?.to_radians();
    let mut base = Vec::new();
    base.push(Vec2::new(0.0, 0.0));
    hard(&mut base, 0.075, 0.0);
    base.extend([Vec2::new(0.078, 0.008), Vec2::new(0.075, 0.018), Vec2::new(0.06, 0.025), Vec2::new(0.03, 0.03), Vec2::new(0.0, 0.031)]);
    k.add("frame", lathe(&base, 40));
    let p0 = Vec3::new(0.0, 0.045, 0.0);
    k.add("frame", rod(Vec3::Y * 0.03, p0, 0.02, 16));
    let p1 = p0 + Vec3::new(0.0, lift.sin(), -lift.cos()) * 0.2;
    let up_a = 0.25f32;
    let p2 = p1 + Vec3::new(0.0, up_a.sin(), up_a.cos()) * 0.2;
    for (a, b) in [(p0, p1), (p1, p2)] {
        for s in [-1.0f32, 1.0] {
            k.add("frame", rod(a + Vec3::X * (0.011 * s), b + Vec3::X * (0.011 * s), 0.008, 10));
        }
    }
    for j in [p0, p1, p2] {
        k.add("frame", rod(j - Vec3::X * 0.02, j + Vec3::X * 0.02, 0.022, 16));
    }
    // A spring beside the lower arm.
    let axis = (p1 - p0).normalize();
    let side = Vec3::X;
    let other = axis.cross(side).normalize();
    let turns = 14.0;
    let helix: Vec<Vec3> = (0..=(turns as u32 * 10))
        .map(|i| {
            let f = i as f32 / (turns * 10.0);
            let a = f * turns * TAU;
            let c = p0.lerp(p1, 0.15 + 0.6 * f) + side * 0.026;
            c + (side * a.cos() + other * a.sin()) * 0.005
        })
        .collect();
    k.add("frame", sweep(&helix, &circle(0.0011, 5), side, false, false, |_| 1.0));
    // Shade: a bell with thickness opening along the head direction.
    let mut sh = Vec::new();
    sh.push(Vec2::new(0.0, 0.012));
    hard(&mut sh, 0.018, 0.012);
    sh.extend([Vec2::new(0.022, -0.012), Vec2::new(0.05, -0.06), Vec2::new(0.066, -0.095)]);
    hard(&mut sh, 0.072, -0.115);
    hard(&mut sh, 0.068, -0.115);
    sh.extend([Vec2::new(0.062, -0.095), Vec2::new(0.046, -0.06), Vec2::new(0.018, -0.014)]);
    sh.push(Vec2::new(0.0, -0.014));
    // Walked inside first: reversed, the outside faces out.
    sh.reverse();
    let dir = Vec3::new(0.0, -head.sin(), head.cos());
    let rot = Quat::from_rotation_arc(Vec3::NEG_Y, dir);
    let at = p2 + dir * 0.02;
    k.add("shade", place(lathe(&sh, 36), at, rot));
    k.add("bulb", place(sphere(Vec3::new(0.0, -0.05, 0.0), 0.04, 20), at, rot));
    Ok(())
}

fn floor_lamp(k: &mut Kit, p: &Params) -> Result<(), String> {
    let style = p.pick("shade", &["drum", "cone"])?;
    let mut base = vec![Vec2::new(0.0, 0.0)];
    hard(&mut base, 0.16, 0.0);
    base.extend([Vec2::new(0.165, 0.008), Vec2::new(0.16, 0.02), Vec2::new(0.14, 0.028), Vec2::new(0.03, 0.032), Vec2::new(0.0, 0.034)]);
    k.add("frame", lathe(&base, 48));
    k.add("frame", rod(Vec3::Y * 0.03, Vec3::Y * 1.3, 0.022, 16));
    for y in [0.04, 0.5, 1.29] {
        k.add("frame", rod(Vec3::Y * (y - 0.015), Vec3::Y * (y + 0.015), 0.03, 16));
    }
    // Shade.
    let (rb, rt, y0, y1, t) = if style == "cone" { (0.2, 0.12, 1.2, 1.5, 0.004) } else { (0.2, 0.2, 1.22, 1.52, 0.004) };
    let mut sh = Vec::new();
    hard(&mut sh, rb, y0);
    hard(&mut sh, rt, y1);
    hard(&mut sh, rt - t, y1);
    hard(&mut sh, rb - t, y0);
    sh.push(Vec2::new(rb, y0));
    k.add("shade", lathe(&sh, 56));
    // Spider: a ring inside the top, rods to the socket.
    let ring_r = rt - 0.008;
    let ring: Vec<Vec3> = (0..40).map(|i| { let a = i as f32 / 40.0 * TAU; Vec3::new(a.cos() * ring_r, y1 - 0.006, a.sin() * ring_r) }).collect();
    k.add("frame", sweep(&ring, &circle(0.003, 6), Vec3::Y, true, false, |_| 1.0));
    for i in 0..3 {
        let a = i as f32 / 3.0 * TAU;
        k.add("frame", rod(Vec3::Y * 1.34, Vec3::new(a.cos() * ring_r, y1 - 0.006, a.sin() * ring_r), 0.005, 8));
    }
    k.add("frame", rod(Vec3::Y * 1.29, Vec3::Y * 1.345, 0.035, 16));
    k.add("bulb", sphere(Vec3::Y * 1.38, 0.07, 24));
    Ok(())
}

fn pendant_lamp(k: &mut Kit, p: &Params) -> Result<(), String> {
    let cord = p.num("cord", 0.6, 0.05, 3.0)?;
    let style = p.pick("shade", &["dome", "cone", "globe"])?;
    let top = 0.0;
    let mut can = vec![Vec2::new(0.0, top - 0.035), Vec2::new(0.01, top - 0.035), Vec2::new(0.05, top - 0.028)];
    hard(&mut can, 0.06, top - 0.005);
    can.push(Vec2::new(0.06, top));
    can.push(Vec2::new(0.0, top));
    // Walked from the axis outward along the bottom: normals face down/out.
    k.add("cord", lathe(&can, 32));
    let ys = top - 0.035 - cord;
    k.add("cord", rod(Vec3::Y * (top - 0.035), Vec3::Y * ys, 0.006, 8));
    k.add("cord", rod(Vec3::Y * ys, Vec3::Y * (ys - 0.06), 0.035, 16));
    let sy = ys - 0.03;
    match style {
        "globe" => {
            k.add("shade", sphere(Vec3::Y * (sy - 0.13), 0.26, 40));
            k.add("bulb", sphere(Vec3::Y * (sy - 0.13), 0.07, 20));
        }
        _ => {
            let n = 16;
            let t = 0.003;
            let curve = |f: f32| -> Vec2 {
                if style == "cone" {
                    Vec2::new(0.025 + 0.165 * f, -0.2 * f)
                } else {
                    let a = f * FRAC_PI_2;
                    Vec2::new(0.025 + 0.175 * a.sin(), -0.2 * (1.0 - a.cos()))
                }
            };
            // Outer surface from the rim up, over the neck, inner back down.
            let mut sh = Vec::new();
            for i in (0..=n).rev() {
                let c = curve(i as f32 / n as f32);
                sh.push(Vec2::new(c.x, sy + c.y));
            }
            let last = *sh.last().unwrap_or(&Vec2::ZERO);
            sh.push(last);
            sh.push(Vec2::new(last.x - t, last.y));
            sh.push(Vec2::new(last.x - t, last.y));
            for i in 1..=n {
                let c = curve(i as f32 / n as f32);
                sh.push(Vec2::new(c.x - t, sy + c.y));
            }
            let rim = *sh.last().unwrap_or(&Vec2::ZERO);
            sh.push(rim);
            sh.push(sh[0]);
            k.add("shade", lathe(&sh, 48));
            k.add("bulb", sphere(Vec3::Y * (sy - 0.08), 0.06, 20));
        }
    }
    Ok(())
}

fn pot(k: &mut Kit, r: f32, h: f32, terracotta: bool) {
    let mut v = vec![Vec2::new(0.0, 0.0)];
    hard(&mut v, r * 0.75, 0.0);
    v.push(Vec2::new(r * 0.77, 0.006));
    if terracotta {
        hard(&mut v, r * 0.9, h * 0.78);
        hard(&mut v, r * 1.02, h * 0.79);
        hard(&mut v, r * 1.02, h);
    } else {
        hard(&mut v, r * 0.97, h * 0.95);
        v.push(Vec2::new(r, h * 0.97));
        hard(&mut v, r, h);
    }
    hard(&mut v, r * 0.92, h);
    v.push(Vec2::new(r * 0.91, h * 0.9));
    k.add("pot", lathe(&v, 40));
    let soil = [Vec2::new(r * 0.915, h * 0.9), Vec2::new(r * 0.6, h * 0.915), Vec2::new(0.0, h * 0.93)];
    k.add("soil", lathe(&soil, 40));
}

fn monstera(k: &mut Kit, p: &Params, rng: &mut Rng) -> Result<(), String> {
    let n = p.int("leaves", 7, 3, 10)?;
    let (r, h) = (0.16, 0.26);
    pot(k, r, h, false);
    for _ in 0..5 {
        let a = rng.range(0.0, TAU);
        let d = rng.range(0.03, 0.11);
        k.add("soil", sphere(Vec3::new(a.cos() * d, h * 0.92, a.sin() * d), rng.range(0.012, 0.02), 8));
    }
    let golden = PI * (3.0 - 5f32.sqrt());
    for i in 0..n {
        let f = i as f32 / n as f32;
        let yaw = i as f32 * golden + rng.range(-0.3, 0.3);
        let dir = Vec3::new(yaw.sin(), 0.0, yaw.cos());
        let stem_h = rng.range(0.3, 0.6) * (1.1 - 0.4 * f);
        let reach = rng.range(0.12, 0.25);
        let base = Vec3::new(rng.range(-0.03, 0.03), h * 0.92, rng.range(-0.03, 0.03));
        let tip = base + dir * reach + Vec3::Y * stem_h;
        let path = bezier(base, base + Vec3::Y * stem_h * 0.5, tip - dir * reach * 0.3, tip, 10);
        k.add("stem", sweep(&path, &circle(0.006, 6), dir, false, true, |t| 1.0 - 0.35 * t));
        let len = rng.range(0.26, 0.38);
        let l = Leaf {
            len,
            width: len * 0.45,
            pitch: rng.range(0.25, 0.6),
            bend: rng.range(0.9, 1.5),
            shape: |u| (PI * (0.12 + 0.88 * u)).sin().max(0.0).powf(0.6),
            slant: 0.45,
            fold: 0.12,
            rows: 28,
            cols: 10,
        };
        // Splits from the edge toward the midrib, and a few holes.
        let mut splits: Vec<(u32, u32, u32)> = Vec::new();
        for side in [0u32, 1] {
            let mut row = 5 + (rng.next() * 3.0) as u32;
            while row < 25 {
                splits.push((side, row, 1 + (rng.next() * 2.0) as u32));
                row += 3 + (rng.next() * 2.0) as u32;
            }
        }
        let mut holes: Vec<(u32, u32)> = Vec::new();
        for _ in 0..4 {
            let side = rng.next() < 0.5;
            let col = if side { 6 + (rng.next() * 1.5) as u32 } else { 3 - (rng.next() * 1.5) as u32 };
            holes.push((col, 6 + (rng.next() * 16.0) as u32));
        }
        let cols = l.cols;
        let (mesh, mid) = leaf(&l, |c, row| {
            let side = if c >= cols / 2 { 1 } else { 0 };
            let from_mid = if side == 1 { c - cols / 2 } else { cols / 2 - 1 - c };
            splits.iter().any(|&(s, r, depth)| s == side && r == row && from_mid >= 5 - depth.min(3) - 1) || holes.contains(&(c, row))
        });
        let rot = Quat::from_rotation_y(yaw);
        k.add("leaf", place(mesh, tip, rot));
        let rib: Vec<Vec3> = mid.iter().map(|q| tip + rot * (*q + Vec3::Y * 0.001)).collect();
        k.add("stem", sweep(&rib, &circle(0.0025, 4), Vec3::Y, false, false, |t| 1.0 - 0.7 * t));
    }
    Ok(())
}

fn potted_plant(k: &mut Kit, p: &Params, rng: &mut Rng) -> Result<(), String> {
    let n = p.int("leaves", 16, 4, 40)?;
    let droop = p.num("droop", 0.5, 0.0, 1.0)?;
    let (r, h) = (0.12, 0.19);
    pot(k, r, h, true);
    let golden = PI * (3.0 - 5f32.sqrt());
    for i in 0..n {
        let f = i as f32 / n as f32;
        let yaw = i as f32 * golden + rng.range(-0.2, 0.2);
        let len = rng.range(0.32, 0.5) * (1.0 - 0.3 * f);
        let l = Leaf {
            len,
            width: rng.range(0.018, 0.028),
            pitch: rng.range(1.0, 1.45) - 0.3 * f,
            bend: (0.6 + 1.8 * droop) * rng.range(0.7, 1.2) * (0.6 + 0.6 * f),
            shape: |u| (PI * u).sin().max(0.0).sqrt().max(0.2 * (1.0 - u)),
            slant: 0.0,
            fold: 0.4,
            rows: 14,
            cols: 4,
        };
        let (mesh, _) = leaf(&l, |_, _| false);
        let base = Vec3::new(rng.range(-0.025, 0.025), h * 0.92, rng.range(-0.025, 0.025));
        k.add("leaf", place(mesh, base, Quat::from_rotation_y(yaw)));
    }
    Ok(())
}

fn book_row(k: &mut Kit, p: &Params, rng: &mut Rng) -> Result<(), String> {
    let count = p.int("count", 12, 1, 40)?;
    let lean = p.flag("lean", false)? && count > 1;
    let mut x = 0.0f32;
    for b in 0..count {
        let h = rng.range(0.2, 0.28);
        let t = rng.range(0.018, 0.045);
        let d = rng.range(0.15, 0.19);
        let cover = ["cover_a", "cover_b", "cover_c"][(rng.next() * 3.0) as usize % 3];
        let mut book: Vec<(&str, Mesh)> = Vec::new();
        let board = 0.0025;
        for s in [-1.0f32, 1.0] {
            book.push((cover, place(prim(Shape::Box, Vec3::new(board, h, d), 0.0, 4), Vec3::new(s * (t - board) * 0.5, 0.0, 0.0), Quat::IDENTITY)));
        }
        book.push((cover, place(prim(Shape::RoundedBox, Vec3::new(t, h, 0.008), 0.003, 8), Vec3::new(0.0, 0.0, d * 0.5 - 0.002), Quat::IDENTITY)));
        book.push(("pages", place(prim(Shape::Box, Vec3::new(t - 2.0 * board, h - 0.008, d - 0.006), 0.0, 4), Vec3::new(0.0, 0.0, -0.001), Quat::IDENTITY)));
        for y in [-0.36f32, 0.3] {
            book.push(("pages", place(prim(Shape::Box, Vec3::new(t * 0.8, 0.012 + (b % 3) as f32 * 0.008, 0.002), 0.0, 4), Vec3::new(0.0, y * h, d * 0.5 + 0.002), Quat::IDENTITY)));
        }
        let leaning = lean && b + 1 == count;
        let rot = if leaning { Quat::from_rotation_z(0.28) } else { Quat::IDENTITY };
        // Rest the (possibly leaning) book on y = 0, against the row so far.
        let (mut lo, mut hi) = (Vec3::splat(f32::MAX), Vec3::splat(f32::MIN));
        for sx in [-0.5f32, 0.5] {
            for sy in [-0.5f32, 0.5] {
                let c = rot * Vec3::new(sx * t, sy * h, 0.0);
                lo = lo.min(c);
                hi = hi.max(c);
            }
        }
        let gap = if b == 0 { 0.0 } else { 0.0015 };
        let at = Vec3::new(x + gap - lo.x, -lo.y, 0.0);
        x += gap + hi.x - lo.x;
        for (slot, m) in book {
            k.add(slot, place(m, at, rot));
        }
    }
    Ok(())
}

fn mug(k: &mut Kit, p: &Params) -> Result<(), String> {
    let filled = p.flag("filled", true)?;
    let body = [
        Vec2::new(0.0, 0.003),
        Vec2::new(0.033, 0.003),
        Vec2::new(0.036, 0.0),
        Vec2::new(0.039, 0.001),
        Vec2::new(0.0415, 0.006),
        Vec2::new(0.042, 0.02),
        Vec2::new(0.042, 0.093),
        Vec2::new(0.0418, 0.0948),
        Vec2::new(0.04, 0.0955),
        Vec2::new(0.0382, 0.0948),
        Vec2::new(0.038, 0.093),
        Vec2::new(0.038, 0.012),
        Vec2::new(0.036, 0.009),
        Vec2::new(0.0, 0.009),
    ];
    k.add("body", lathe(&body, 48));
    let handle = bezier(Vec3::new(0.039, 0.078, 0.0), Vec3::new(0.088, 0.082, 0.0), Vec3::new(0.088, 0.018, 0.0), Vec3::new(0.039, 0.024, 0.0), 20);
    let prof: Vec<Vec2> = circle(1.0, 12).into_iter().map(|c| Vec2::new(c.x * 0.007, c.y * 0.0045)).collect();
    k.add("body", sweep(&handle, &prof, Vec3::Z, false, true, |_| 1.0));
    if filled {
        k.add("coffee", lathe(&[Vec2::new(0.0381, 0.074), Vec2::new(0.0, 0.0745)], 48));
    }
    Ok(())
}

fn keyboard(k: &mut Kit, p: &Params) -> Result<(), String> {
    let layout = p.pick("layout", &["tkl", "full", "compact"])?;
    let u = 0.019f32;
    // (x, row, width, depth) in key units; rows go front-ward (+z).
    let mut keys: Vec<(f32, f32, f32, f32)> = Vec::new();
    let rows: [&[f32]; 6] = [
        &[1.0, -1.0, 1.0, 1.0, 1.0, 1.0, -0.5, 1.0, 1.0, 1.0, 1.0, -0.5, 1.0, 1.0, 1.0, 1.0],
        &[1.0, 1.0, 1.0, 1.0, 1.0, 1.0, 1.0, 1.0, 1.0, 1.0, 1.0, 1.0, 1.0, 2.0],
        &[1.5, 1.0, 1.0, 1.0, 1.0, 1.0, 1.0, 1.0, 1.0, 1.0, 1.0, 1.0, 1.0, 1.5],
        &[1.75, 1.0, 1.0, 1.0, 1.0, 1.0, 1.0, 1.0, 1.0, 1.0, 1.0, 1.0, 2.25],
        &[2.25, 1.0, 1.0, 1.0, 1.0, 1.0, 1.0, 1.0, 1.0, 1.0, 1.0, 2.75],
        &[1.25, 1.25, 1.25, 6.25, 1.25, 1.25, 1.25, 1.25],
    ];
    let row_z = |r: usize| if r == 0 { 0.0 } else { r as f32 + 0.5 };
    let add_row = |keys: &mut Vec<(f32, f32, f32, f32)>, x0: f32, r: usize, widths: &[f32]| {
        let mut x = x0;
        for &w in widths {
            if w > 0.0 {
                keys.push((x, row_z(r), w, 1.0));
            }
            x += w.abs();
        }
    };
    for (r, w) in rows.iter().enumerate() {
        add_row(&mut keys, 0.0, r, w);
    }
    let mut width = 15.0;
    if layout != "compact" {
        let nav: [&[f32]; 6] = [&[1.0, 1.0, 1.0], &[1.0, 1.0, 1.0], &[1.0, 1.0, 1.0], &[], &[-1.0, 1.0], &[1.0, 1.0, 1.0]];
        for (r, w) in nav.iter().enumerate() {
            add_row(&mut keys, 15.25, r, w);
        }
        width = 18.25;
    }
    if layout == "full" {
        let pad: [&[f32]; 6] = [&[], &[1.0, 1.0, 1.0, 1.0], &[1.0, 1.0, 1.0], &[1.0, 1.0, 1.0], &[1.0, 1.0, 1.0], &[2.0, 1.0]];
        for (r, w) in pad.iter().enumerate() {
            add_row(&mut keys, 18.5, r, w);
        }
        keys.push((21.5, row_z(2), 1.0, 2.0));
        keys.push((21.5, row_z(4), 1.0, 2.0));
        width = 22.5;
    }
    let depth = 6.5;
    let margin = 0.012;
    let (cw, cd, ch) = (width * u + 2.0 * margin, depth * u + 2.0 * margin, 0.02);
    let x0 = -cw * 0.5 + margin;
    let z0 = -cd * 0.5 + margin;
    k.add("case", place(prim(Shape::RoundedBox, Vec3::new(cw, ch, cd), 0.006, 16), Vec3::new(0.0, ch * 0.5, 0.0), Quat::IDENTITY));
    for s in [-1.0f32, 1.0] {
        k.add("case", place(rbox(Vec3::new(0.03, 0.006, 0.012), 0.003), Vec3::new(s * (cw * 0.5 - 0.03), -0.003, -cd * 0.5 + 0.015), Quat::IDENTITY));
    }
    for (x, r, w, d) in keys {
        let size = Vec3::new(w * u - 0.0035, 0.009, d * u - 0.0035);
        let c = Vec3::new(x0 + (x + w * 0.5) * u, ch + 0.0035, z0 + (r + d * 0.5) * u);
        k.add("key", place(prim(Shape::RoundedBox, size, 0.0018, 8), c, Quat::IDENTITY));
    }
    Ok(())
}

fn headphones(k: &mut Kit) {
    let rx = 0.077;
    let band: Vec<Vec3> = (0..=32).map(|i| { let a = i as f32 / 32.0 * PI; Vec3::new(rx * a.cos(), 0.075 + 0.11 * a.sin(), 0.0) }).collect();
    k.add("band", sweep(&band, &rounded_rect(0.028, 0.005, 0.002, 2), Vec3::Z, false, true, |_| 1.0));
    let pad: Vec<Vec3> = (0..=16).map(|i| { let a = (0.28 + 0.44 * i as f32 / 16.0) * PI; Vec3::new((rx - 0.008) * a.cos(), 0.075 + 0.1 * a.sin(), 0.0) }).collect();
    k.add("pad", sweep(&pad, &rounded_rect(0.034, 0.012, 0.005, 3), Vec3::Z, false, true, |_| 1.0));
    for s in [-1.0f32, 1.0] {
        let x = s * rx;
        k.add("band", rod(Vec3::new(x, 0.048, 0.0), Vec3::new(x, 0.078, 0.0), 0.009, 12));
        let yoke: Vec<Vec3> = (0..=16).map(|i| { let a = i as f32 / 16.0 * PI; Vec3::new(x, 0.048 * a.sin(), 0.048 * a.cos()) }).collect();
        k.add("band", sweep(&yoke, &circle(0.0035, 8), Vec3::X, false, true, |_| 1.0));
        let along_x = Quat::from_rotation_z(FRAC_PI_2);
        k.add("cup", place(prim(Shape::Cylinder, Vec3::new(0.084, 0.03, 0.084), 0.0, 32), Vec3::new(s * 0.072, 0.0, 0.0), along_x));
        k.add("cup", place(prim(Shape::Cylinder, Vec3::new(0.05, 0.004, 0.05), 0.0, 24), Vec3::new(s * 0.088, 0.0, 0.0), along_x));
        let ring = ShapeOpts { tube: Some(0.024), segments: Some(32), ..Default::default() };
        k.add("pad", place(crate::shapes::build(Shape::Torus, Vec3::new(0.041, 0.011, 0.041), &ring), Vec3::new(s * 0.05, 0.0, 0.0), along_x));
        k.add("cup", place(prim(Shape::Cylinder, Vec3::new(0.05, 0.002, 0.05), 0.0, 24), Vec3::new(s * 0.052, 0.0, 0.0), along_x));
    }
}

/// Normals from the faces around each vertex; vertices at the same spot
/// (the seams between grid patches) share theirs.
fn smooth_normals(m: &mut Mesh) {
    use std::collections::HashMap;
    let key = |p: [f32; 3]| [(p[0] * 1e5).round() as i64, (p[1] * 1e5).round() as i64, (p[2] * 1e5).round() as i64];
    let mut acc: HashMap<[i64; 3], Vec3> = HashMap::new();
    for t in m.idx.chunks(3) {
        let [a, b, c] = [t[0], t[1], t[2]].map(|i| Vec3::from_array(m.pos[i as usize]));
        let n = (b - a).cross(c - a);
        for i in t {
            *acc.entry(key(m.pos[*i as usize])).or_insert(Vec3::ZERO) += n;
        }
    }
    for (p, n) in m.pos.iter().zip(m.nrm.iter_mut()) {
        let s = acc.get(&key(*p)).copied().unwrap_or(Vec3::ZERO);
        *n = s.normalize_or(Vec3::from_array(*n)).to_array();
    }
}

/// Upholstery the way a modeller builds it: a rounded block (the blockout),
/// its panels crowned and its sides bowed out like a filled cover, the cover
/// pulled in at the seams where the top and bottom panels meet the side
/// band, piping swept along those seams (so it follows every corner), a
/// dent where someone sat and fine pulls in the cloth near the corners.
/// Built at its real `size` (no stretching), up = +y, front = +z.
fn soft_box(k: &mut Kit, p: &Params, rng: &mut Rng, size: Vec3) -> Result<(), String> {
    let h = size * 0.5;
    let auto_r = (h.min_element() * 0.7).clamp(0.01, 0.06);
    let r = p.num("radius", auto_r, 0.005, 0.15)?.min(h.min_element() * 0.95);
    let puff = p.num("puff", 0.5, 0.0, 1.0)?;
    let sag = p.num("sag", 0.0, 0.0, 1.0)?;
    let sit = p.num("sit", 0.0, -1.0, 1.0)?;
    let piping = p.pick("piping", &["both", "top", "none"])?;
    let wrinkle = p.num("wrinkle", 0.5, 0.0, 1.0)?;
    let inner = h - Vec3::splat(r);
    // Filling: how far the panels rise (m), the sides bow out, the seams pull in.
    let crown = puff * (size.y * 0.22).min(0.05) * rng.range(0.85, 1.15);
    let bow = puff * (size.y * 0.08).min(0.015);
    let pinch = (0.15 + 0.35 * puff) * r * 0.35;
    let (cu, cv) = (rng.range(-0.12, 0.12), rng.range(-0.12, 0.12));
    let dent = sag * (size.y * 0.3).min(0.06);
    let (sx, sz) = (sit * inner.x * 0.6, h.z * 0.12);
    let (sw, sd) = ((h.x * 0.55).clamp(0.15, 0.35), (h.z * 0.6).clamp(0.15, 0.4));
    let phases: Vec<f32> = (0..8).map(|_| rng.range(0.0, TAU)).collect();
    let bump = |a: f32| (1.0 - a * a).max(0.0).powf(0.6);
    let deform = |b: Vec3, n: Vec3| -> Vec3 {
        let (u, v, t) = (b.x / h.x, b.z / h.z, b.y / h.y);
        let mut d = Vec3::ZERO;
        // Crowned top and bottom panels (the bottom less: it sits on the frame).
        let top = ((n.y - 0.3) / 0.5).clamp(0.0, 1.0);
        let bottom = ((-n.y - 0.3) / 0.5).clamp(0.0, 1.0);
        let dome = bump(u - cu * (1.0 - u * u)) * bump(v - cv * (1.0 - v * v));
        d.y += crown * dome * (top - 0.45 * bottom);
        // Side band bows out between the seams, less toward the vertical corners.
        let nh = Vec3::new(n.x, 0.0, n.z);
        let side = 1.0 - n.y.abs();
        let along = n.x.abs() * bump(v) + n.z.abs() * bump(u);
        d += nh * (bow * side * (1.0 - t * t).max(0.0) * along);
        // The cover pulled in along the two seams (normal at 45° up or down).
        let seam = (-((n.y.abs() - 0.707) / 0.18).powi(2)).exp() * (n.y.abs() > 0.2) as i32 as f32;
        d -= n * (pinch * seam);
        // Sat in: the top sinks, the front roll follows a little.
        if dent > 0.0 && n.y > -0.2 {
            let g = (-((b.x - sx) / sw).powi(2) - ((b.z - sz) / sd).powi(2)).exp();
            let wgt = (n.y + 0.2).clamp(0.0, 1.0);
            d.y -= dent * g * wgt;
            // Radial creases around the dent.
            let a = (b.z - sz).atan2(b.x - sx);
            let ring = g * (1.0 - g) * 4.0;
            d.y += 0.0025 * sag * wrinkle * ring * (a * 7.0 + phases[0]).sin() * wgt;
        }
        // Pulls from the corners across the top / bottom panels.
        if wrinkle > 0.0 {
            let panel = top.max(bottom);
            for (ci, (cx, cz)) in [(1.0f32, 1.0f32), (-1.0, 1.0), (-1.0, -1.0), (1.0, -1.0)].into_iter().enumerate() {
                let dx = b.x - cx * inner.x;
                let dz = b.z - cz * inner.z;
                let dist = (dx * dx + dz * dz).sqrt();
                let ang = dz.atan2(dx);
                let fall = (-dist / 0.09).exp();
                let ripple = (ang * 5.0 + phases[1 + ci]).sin() * (dist * 60.0 + phases[5]).cos();
                d += n * (0.0022 * wrinkle * puff.max(0.3) * fall * ripple * panel);
            }
        }
        b + d
    };
    // Base rounded box from six grid patches; the samples bunch up over the
    // rounded edges so the bevels and seams stay smooth.
    let step = (size.max_element() / 42.0).max(0.025);
    let axis = |half: f32, inn: f32| -> Vec<f32> {
        let mut v = Vec::new();
        let n = ((2.0 * inn) / step).ceil().max(2.0) as u32;
        let e = 6u32;
        for i in 0..e {
            v.push(-half + (half - inn) * (i as f32 / e as f32));
        }
        for i in 0..=n {
            v.push(-inn + 2.0 * inn * i as f32 / n as f32);
        }
        for i in 1..=e {
            v.push(inn + (half - inn) * (i as f32 / e as f32));
        }
        v.dedup_by(|a, b| (*a - *b).abs() < 1e-7);
        v
    };
    let (ax, ay, az) = (axis(h.x, inner.x), axis(h.y, inner.y), axis(h.z, inner.z));
    let base = |q: Vec3| -> (Vec3, Vec3) {
        let c = q.clamp(-inner, inner);
        let d = q - c;
        let n = d.normalize_or(Vec3::Y);
        (c + n * r, n)
    };
    let mut m = Mesh::new();
    // (normal axis, sign, u axis list, v axis list)
    let faces: [(usize, f32); 6] = [(0, 1.0), (0, -1.0), (1, 1.0), (1, -1.0), (2, 1.0), (2, -1.0)];
    for (axis_i, sign) in faces {
        let (ui, vi) = match axis_i {
            0 => (2usize, 1usize),
            1 => (0, 2),
            _ => (0, 1),
        };
        let lists = [&ax, &ay, &az];
        let (lu, lv) = (lists[ui], lists[vi]);
        let first = m.pos.len() as u32;
        for (j, &vv) in lv.iter().enumerate() {
            for (i, &uu) in lu.iter().enumerate() {
                let mut q = Vec3::ZERO;
                q[axis_i] = sign * h[axis_i];
                q[ui] = uu;
                q[vi] = vv;
                let (b, n) = base(q);
                vtx(&mut m, deform(b, n), n, [i as f32 / (lu.len() - 1) as f32, j as f32 / (lv.len() - 1) as f32]);
            }
        }
        grid(&mut m, first, lu.len() as u32, lv.len() as u32, |_, _| true);
    }
    // `tri` winds by the given normals (the base box's, all outward); then
    // the real ones from the deformed surface.
    smooth_normals(&mut m);
    k.add("fabric", m);
    // Piping: the seam loop (45° round the top / bottom edges), deformed like
    // the cover, a cord swept along it.
    let cord = (r * 0.22).clamp(0.003, 0.0065);
    let loops: &[f32] = match piping {
        "both" => &[1.0, -1.0],
        "top" => &[1.0],
        _ => &[],
    };
    let s45 = std::f32::consts::FRAC_1_SQRT_2;
    for &sy in loops {
        let mut path = Vec::new();
        let corners = [(1.0f32, 1.0f32), (-1.0, 1.0), (-1.0, -1.0), (1.0, -1.0)];
        for (ci, (cx, cz)) in corners.into_iter().enumerate() {
            // Corner arc (horizontal direction turning 90°), then the straight side to the next corner.
            let a0 = ci as f32 * FRAC_PI_2;
            for s in 0..=6 {
                let a = a0 + s as f32 / 6.0 * FRAC_PI_2;
                let hd = Vec3::new(a.cos(), 0.0, a.sin());
                let c = Vec3::new(cx * inner.x, sy * inner.y, cz * inner.z);
                let n = (hd * s45 + Vec3::Y * (sy * s45)).normalize();
                path.push((c + n * r, n));
            }
            let (nx, nz) = corners[(ci + 1) % 4];
            let from = path.last().map(|x| x.0).unwrap_or(Vec3::ZERO);
            let a1 = a0 + FRAC_PI_2;
            let hd = Vec3::new(a1.cos(), 0.0, a1.sin());
            let to = Vec3::new(nx * inner.x, sy * inner.y, nz * inner.z) + (hd * s45 + Vec3::Y * (sy * s45)).normalize() * r;
            let steps = ((to - from).length() / 0.025).ceil().max(1.0) as u32;
            let n = (hd * s45 + Vec3::Y * (sy * s45)).normalize();
            for s in 1..steps {
                path.push((from.lerp(to, s as f32 / steps as f32), n));
            }
        }
        let pts: Vec<Vec3> = path.iter().map(|&(b, n)| deform(b, n) + n * (cord * 0.55)).collect();
        k.add("piping", sweep(&pts, &circle(cord, 8), Vec3::Y, true, false, |_| 1.0));
    }
    Ok(())
}

// ---------------------------------------------------------------------------
// Cloth simulation (position-based dynamics), run once when a cloth prefab is
// built: the cloth's shape comes from physics, not from a formula.
//
// A sheet is a grid of particles joined by its weave: edges along the grid
// (warp / weft), diagonals (shear) and every-other edges (bending, weak).
// Woven cloth hardly stretches but gives way to almost any squeeze, so each
// link pulls back fully when longer than its rest length and only a little
// when shorter; that is what lets it buckle into wrinkles. A closed cover
// can hold a volume (a filled pillow). Colliders push particles out.

struct Link {
    a: u32,
    b: u32,
    rest: f32,
    /// Pull-back when stretched / when squeezed (0-1 per iteration).
    stretch: f32,
    squeeze: f32,
}

struct Cloth {
    p: Vec<Vec3>,
    prev: Vec<Vec3>,
    /// 0 = pinned.
    w: Vec<f32>,
    links: Vec<Link>,
    /// Closed surface (for the volume), wound outward.
    tris: Vec<[u32; 3]>,
    /// Share of its slide a touching particle keeps (0 = sticks: wool on
    /// upholstery; 1 = frictionless).
    slip: f32,
}

impl Cloth {
    fn link(&mut self, a: u32, b: u32, stretch: f32, squeeze: f32) {
        let rest = (self.p[a as usize] - self.p[b as usize]).length();
        self.links.push(Link { a, b, rest, stretch, squeeze });
    }

    /// Weave a grid of `cols` x `rows` particles listed row-major in `ids`.
    fn weave(&mut self, ids: &[u32], cols: usize, rows: usize, bend: f32) {
        let at = |i: usize, j: usize| ids[j * cols + i];
        for j in 0..rows {
            for i in 0..cols {
                if i + 1 < cols {
                    self.link(at(i, j), at(i + 1, j), 1.0, 0.08);
                }
                if j + 1 < rows {
                    self.link(at(i, j), at(i, j + 1), 1.0, 0.08);
                }
                if i + 1 < cols && j + 1 < rows {
                    self.link(at(i, j), at(i + 1, j + 1), 0.7, 0.05);
                    self.link(at(i + 1, j), at(i, j + 1), 0.7, 0.05);
                }
                if i + 2 < cols {
                    self.link(at(i, j), at(i + 2, j), bend, bend);
                }
                if j + 2 < rows {
                    self.link(at(i, j), at(i, j + 2), bend, bend);
                }
            }
        }
    }

    fn volume(&self) -> f32 {
        self.tris.iter().map(|t| self.p[t[0] as usize].dot(self.p[t[1] as usize].cross(self.p[t[2] as usize]))).sum::<f32>() / 6.0
    }

    /// `steps` of `dt` with `iters` constraint passes each. `gravity` (m/s²),
    /// `volume`: target volume and stiffness (0-1), `collide` pushes a
    /// particle out of the colliders (returns the corrected position).
    fn run(&mut self, steps: u32, iters: u32, dt: f32, gravity: Vec3, damping: f32, volume: Option<(f32, f32)>, collide: &dyn Fn(Vec3) -> Vec3) {
        let n = self.p.len();
        for _ in 0..steps {
            for i in 0..n {
                if self.w[i] == 0.0 {
                    continue;
                }
                let v = (self.p[i] - self.prev[i]) * (1.0 - damping);
                self.prev[i] = self.p[i];
                self.p[i] += v + gravity * dt * dt;
            }
            for _ in 0..iters {
                for l in &self.links {
                    let (a, b) = (l.a as usize, l.b as usize);
                    let (wa, wb) = (self.w[a], self.w[b]);
                    if wa + wb == 0.0 {
                        continue;
                    }
                    let d = self.p[b] - self.p[a];
                    let len = d.length();
                    if len < 1e-9 {
                        continue;
                    }
                    let k = if len > l.rest { l.stretch } else { l.squeeze };
                    let corr = d * ((len - l.rest) / len * k / (wa + wb));
                    self.p[a] += corr * wa;
                    self.p[b] -= corr * wb;
                }
                if let Some((target, k)) = volume {
                    // Volume constraint: move each particle along the
                    // volume's gradient (its share of the surface's normals).
                    let mut grad = vec![Vec3::ZERO; n];
                    for t in &self.tris {
                        let [a, b, c] = t.map(|i| i as usize);
                        grad[a] += self.p[b].cross(self.p[c]) / 6.0;
                        grad[b] += self.p[c].cross(self.p[a]) / 6.0;
                        grad[c] += self.p[a].cross(self.p[b]) / 6.0;
                    }
                    let c = self.volume() - target;
                    let denom: f32 = grad.iter().zip(&self.w).map(|(g, w)| g.length_squared() * w).sum();
                    if denom > 1e-12 {
                        let s = -c / denom * k;
                        for i in 0..n {
                            self.p[i] += grad[i] * (s * self.w[i]);
                        }
                    }
                }
                for i in 0..n {
                    if self.w[i] > 0.0 {
                        let q = collide(self.p[i]);
                        if q != self.p[i] {
                            // Friction (positional): a touching particle keeps
                            // only `slip` of how far it slid along the surface
                            // this step (`prev` = where the step started).
                            let n = (q - self.p[i]).normalize_or_zero();
                            let d = q - self.prev[i];
                            let along = d - n * d.dot(n);
                            self.p[i] = q - along * (1.0 - self.slip);
                        }
                    }
                }
            }
        }
    }
}

/// Built cloth meshes are kept (same name, size, params, seed: same mesh),
/// so a feature that is checked, expanded and reloaded simulates once.
fn cached(key: String, make: impl FnOnce() -> Result<Vec<(String, Mesh)>, String>) -> Result<Vec<(String, Mesh)>, String> {
    use std::collections::HashMap;
    use std::sync::{Mutex, OnceLock};
    static CACHE: OnceLock<Mutex<HashMap<String, Vec<(String, Mesh)>>>> = OnceLock::new();
    let copy = |v: &Vec<(String, Mesh)>| -> Vec<(String, Mesh)> {
        v.iter().map(|(n, m)| (n.clone(), Mesh { pos: m.pos.clone(), nrm: m.nrm.clone(), uv: m.uv.clone(), idx: m.idx.clone() })).collect()
    };
    let cache = CACHE.get_or_init(|| Mutex::new(HashMap::new()));
    if let Some(v) = cache.lock().ok().and_then(|c| c.get(&key).map(copy)) {
        return Ok(v);
    }
    let v = make()?;
    if let Ok(mut c) = cache.lock() {
        if c.len() > 64 {
            c.clear();
        }
        c.insert(key, copy(&v));
    }
    Ok(v)
}

/// A throw pillow sewn and filled, simulated: two square panels of `size.x`
/// x `size.y` cloth joined at the edge, filled to `puff` of what the cover
/// can hold. The cover cannot stretch, so the filling rounds it out until
/// the cloth is taut; the corners, which the filling cannot reach, crumple
/// into ears and the pull lines fan out from them by themselves. With
/// `squash` the back panel (-z) rests against a flat surface and is pressed
/// (lying on a seat, or something leaning on it). `size.z` is ignored: the
/// thickness is what the filling gives.
fn cushion(k: &mut Kit, p: &Params, rng: &mut Rng, size: Vec3) -> Result<(), String> {
    let piping = p.flag("piping", true)?;
    let puff = p.num("puff", 0.5, 0.0, 1.0)?;
    let squash = p.num("squash", 0.0, 0.0, 1.0)?;
    let (hx, hy) = (size.x * 0.5, size.y * 0.5);
    let n = 34usize; // particles per side: ~1.4 cm apart on a 45 cm pillow
    let mut c = Cloth { p: Vec::new(), prev: Vec::new(), w: Vec::new(), links: Vec::new(), tris: Vec::new(), slip: 0.2 };
    let mut ids = [vec![0u32; n * n], vec![0u32; n * n]];
    let mut seam = std::collections::HashMap::new();
    for (side, list) in ids.iter_mut().enumerate() {
        let z = if side == 0 { 0.004 } else { -0.004 };
        for j in 0..n {
            for i in 0..n {
                let edge = i == 0 || j == 0 || i == n - 1 || j == n - 1;
                let pos = Vec3::new(-hx + 2.0 * hx * i as f32 / (n - 1) as f32, -hy + 2.0 * hy * j as f32 / (n - 1) as f32, if edge { 0.0 } else { z });
                let id = if edge {
                    // The seam: one particle shared by both panels.
                    *seam.entry((i, j)).or_insert_with(|| {
                        c.p.push(pos);
                        c.w.push(1.0);
                        (c.p.len() - 1) as u32
                    })
                } else {
                    // Tiny unevenness so the buckling picks its own way.
                    c.p.push(pos + Vec3::new(rng.range(-1.0, 1.0), rng.range(-1.0, 1.0), 0.0) * 0.0004);
                    c.w.push(1.0);
                    (c.p.len() - 1) as u32
                };
                list[j * n + i] = id;
            }
        }
    }
    c.prev = c.p.clone();
    for list in &ids {
        c.weave(list, n, n, 0.02);
    }
    for (side, list) in ids.iter().enumerate() {
        for j in 0..n - 1 {
            for i in 0..n - 1 {
                let (a, b, d, e) = (list[j * n + i], list[j * n + i + 1], list[(j + 1) * n + i], list[(j + 1) * n + i + 1]);
                // Front panel wound toward +z, back toward -z (outward).
                if side == 0 {
                    c.tris.push([a, b, e]);
                    c.tris.push([a, e, d]);
                } else {
                    c.tris.push([a, e, b]);
                    c.tris.push([a, d, e]);
                }
            }
        }
    }
    // A square cover of side L holds at most ~0.2 L³ (it can never fill out
    // to a cube: the cloth does not stretch).
    let l3 = (2.0 * hx) * (2.0 * hy) * (2.0 * hx).min(2.0 * hy);
    let target = (0.10 + 0.10 * puff) * l3;
    let free = |q: Vec3| q;
    // Fill it up gradually (as stuffing goes in), then let it settle.
    for stage in 1..=6 {
        let t = target * stage as f32 / 6.0;
        c.run(30, 12, 1.0 / 240.0, Vec3::ZERO, 0.1, Some((t, 0.25)), &free);
    }
    c.run(60, 16, 1.0 / 240.0, Vec3::ZERO, 0.1, Some((target, 0.25)), &free);
    if squash > 0.0 {
        // Press the back panel against a flat surface: it moves in from the
        // back by `squash` of the back half's thickness.
        let back = c.p.iter().map(|q| q.z).fold(0.0f32, f32::min);
        let plane = back * (1.0 - 0.7 * squash);
        let press = move |q: Vec3| if q.z < plane { Vec3::new(q.x, q.y, plane) } else { q };
        c.run(120, 16, 1.0 / 240.0, Vec3::ZERO, 0.1, Some((target * (1.0 - 0.1 * squash), 0.25)), &press);
    }
    // Centre it on its box (the pillow as filled is smaller than the cloth).
    let lo = c.p.iter().fold(Vec3::splat(f32::MAX), |m, q| m.min(*q));
    let hi = c.p.iter().fold(Vec3::splat(f32::MIN), |m, q| m.max(*q));
    let mid = (lo + hi) * 0.5;
    let pts: Vec<Vec3> = c.p.iter().map(|q| *q - mid).collect();
    let mut m = Mesh::new();
    for q in &pts {
        vtx(&mut m, *q, Vec3::Z, [(q.x / (2.0 * hx) + 0.5), (q.y / (2.0 * hy) + 0.5)]);
    }
    for t in &c.tris {
        m.idx.extend_from_slice(t);
    }
    smooth_normals(&mut m);
    k.add("fabric", m);
    if piping {
        let ring: Vec<Vec3> = (0..n - 1)
            .map(|i| (i, 0))
            .chain((0..n - 1).map(|j| (n - 1, j)))
            .chain((1..n).rev().map(|i| (i, n - 1)))
            .chain((1..n).rev().map(|j| (0, j)))
            .map(|(i, j)| pts[ids[0][j * n + i] as usize])
            .collect();
        k.add("piping", sweep(&ring, &circle(0.0045, 8), Vec3::Z, true, false, |_| 1.0));
    }
    Ok(())
}

/// The arm a throw lies on, built for real (a `soft_box` with the arm part's
/// size, params and seed: its crown, bowed sides and piping) and measured
/// into a height map of its top and the x of its two sides per (y, z), so
/// the cloth drapes over the arm as it is, not over an idealised block.
struct RealArm {
    lo: Vec3,
    cell: f32,
    nx: usize,
    ny: usize,
    nz: usize,
    /// Top height per (x, z) cell (NaN: no arm there).
    top: Vec<f32>,
    /// Left / right side x per (y, z) cell.
    left: Vec<f32>,
    right: Vec<f32>,
}

impl RealArm {
    fn new(v: &Value) -> Result<Self, String> {
        let arr = |k: &str| -> Option<Vec3> {
            let a = v.get(k)?.as_array()?;
            Some(Vec3::new(a.first()?.as_f64()? as f32, a.get(1)?.as_f64()? as f32, a.get(2)?.as_f64()? as f32))
        };
        let size = arr("size").ok_or("throw: arm needs size [x, y, z]")?;
        let offset = arr("offset").unwrap_or(Vec3::ZERO);
        let seed = v.get("seed").and_then(Value::as_f64).unwrap_or(0.0) as u32;
        let params = v.get("params").cloned().unwrap_or(Value::Null);
        let slots = build_now("soft_box", size.to_array(), &params, seed)?;
        let mut tris: Vec<[Vec3; 3]> = Vec::new();
        for (_, m) in &slots {
            for t in m.idx.chunks(3) {
                tris.push([0, 1, 2].map(|k| Vec3::from_array(m.pos[t[k] as usize]) + offset));
            }
        }
        let lo = tris.iter().flatten().fold(Vec3::splat(f32::MAX), |a, p| a.min(*p)) - Vec3::splat(0.01);
        let hi = tris.iter().flatten().fold(Vec3::splat(f32::MIN), |a, p| a.max(*p)) + Vec3::splat(0.01);
        let cell = 0.004;
        let n = |d: f32| ((d / cell).ceil() as usize).max(1);
        let (nx, ny, nz) = (n(hi.x - lo.x), n(hi.y - lo.y), n(hi.z - lo.z));
        let ray = |o: Vec3, d: Vec3, t: &[Vec3; 3]| -> Option<f32> {
            let (e1, e2) = (t[1] - t[0], t[2] - t[0]);
            let pv = d.cross(e2);
            let det = e1.dot(pv);
            if det.abs() < 1e-12 {
                return None;
            }
            let s = o - t[0];
            let u = s.dot(pv) / det;
            let q = s.cross(e1);
            let w = d.dot(q) / det;
            if u < 0.0 || w < 0.0 || u + w > 1.0 {
                return None;
            }
            let tt = e2.dot(q) / det;
            (tt > 0.0).then_some(tt)
        };
        let bucket = |a: usize, b: usize, na: usize, nb: usize| -> Vec<Vec<usize>> {
            let mut g = vec![Vec::new(); na * nb];
            for (k, t) in tris.iter().enumerate() {
                let (mut la, mut ha, mut lb, mut hb) = (f32::MAX, f32::MIN, f32::MAX, f32::MIN);
                for v in t {
                    la = la.min(v[a]);
                    ha = ha.max(v[a]);
                    lb = lb.min(v[b]);
                    hb = hb.max(v[b]);
                }
                let c = |x: f32, l: f32, nn: usize| (((x - l) / cell).floor().max(0.0) as usize).min(nn - 1);
                for i in c(la, lo[a], na)..=c(ha, lo[a], na) {
                    for j in c(lb, lo[b], nb)..=c(hb, lo[b], nb) {
                        g[j * na + i].push(k);
                    }
                }
            }
            g
        };
        let gxz = bucket(0, 2, nx, nz);
        let gyz = bucket(1, 2, ny, nz);
        let mut top = vec![f32::NAN; nx * nz];
        for iz in 0..nz {
            for ix in 0..nx {
                let o = Vec3::new(lo.x + (ix as f32 + 0.5) * cell, hi.y + 0.05, lo.z + (iz as f32 + 0.5) * cell);
                let best = gxz[iz * nx + ix].iter().filter_map(|&k| ray(o, Vec3::NEG_Y, &tris[k])).fold(f32::MAX, f32::min);
                if best < f32::MAX {
                    top[iz * nx + ix] = o.y - best;
                }
            }
        }
        let (mut left, mut right) = (vec![f32::NAN; ny * nz], vec![f32::NAN; ny * nz]);
        for iz in 0..nz {
            for iy in 0..ny {
                let (y, z) = (lo.y + (iy as f32 + 0.5) * cell, lo.z + (iz as f32 + 0.5) * cell);
                let list = &gyz[iz * ny + iy];
                let l = list.iter().filter_map(|&k| ray(Vec3::new(lo.x - 0.05, y, z), Vec3::X, &tris[k])).fold(f32::MAX, f32::min);
                let r = list.iter().filter_map(|&k| ray(Vec3::new(hi.x + 0.05, y, z), Vec3::NEG_X, &tris[k])).fold(f32::MAX, f32::min);
                if l < f32::MAX && r < f32::MAX {
                    left[iz * ny + iy] = lo.x - 0.05 + l;
                    right[iz * ny + iy] = hi.x + 0.05 - r;
                }
            }
        }
        Ok(RealArm { lo, cell, nx, ny, nz, top, left, right })
    }

    fn at(&self, v: f32, l: f32, n: usize) -> Option<usize> {
        let i = ((v - l) / self.cell).floor();
        (i >= 0.0 && (i as usize) < n).then_some(i as usize)
    }

    fn top_at(&self, x: f32, z: f32) -> f32 {
        match (self.at(x, self.lo.x, self.nx), self.at(z, self.lo.z, self.nz)) {
            (Some(i), Some(k)) => self.top[k * self.nx + i],
            _ => f32::NAN,
        }
    }

    fn side(&self, y: f32, z: f32) -> Option<(f32, f32)> {
        let (j, k) = (self.at(y, self.lo.y, self.ny)?, self.at(z, self.lo.z, self.nz)?);
        let (l, r) = (self.left[k * self.ny + j], self.right[k * self.ny + j]);
        (!l.is_nan() && !r.is_nan()).then_some((l, r))
    }

    fn right_at(&self, y: f32, z: f32) -> f32 {
        self.side(y, z).map(|s| s.1).unwrap_or(f32::MAX)
    }

    /// Width a little under the top, at `z`.
    fn width_at(&self, z: f32) -> f32 {
        let t = self.top_at(self.mid_x(), z);
        self.side(t - 0.08, z).map(|(l, r)| r - l).unwrap_or(0.18)
    }

    fn mid_x(&self) -> f32 {
        self.lo.x + self.nx as f32 * self.cell * 0.5
    }

    /// A particle inside the arm (under its top and between its sides) goes
    /// out the nearest way, `gap` clear of the surface.
    fn push_out(&self, q: Vec3, gap: f32) -> Vec3 {
        let t = self.top_at(q.x, q.z);
        if t.is_nan() || q.y >= t + gap {
            return q;
        }
        let Some((l, r)) = self.side(q.y.min(t - 0.001), q.z) else { return q };
        if q.x <= l - gap || q.x >= r + gap {
            return q;
        }
        let up = t + gap - q.y;
        let to_l = q.x - (l - gap);
        let to_r = (r + gap) - q.x;
        if up <= to_l && up <= to_r {
            Vec3::new(q.x, t + gap, q.z)
        } else if to_l < to_r {
            Vec3::new(l - gap, q.y, q.z)
        } else {
            Vec3::new(r + gap, q.y, q.z)
        }
    }
}

/// A throw hung over an arm, simulated: a sheet dropped on the arm (its real
/// cross-section: `arm_width` across, `arm_radius` rounding, top at the
/// box's top) falls under gravity, its inside flap landing on the seat
/// (`seat` below the arm's top) and its outside one hanging free. The sheet
/// is a little longer than the stretch of arm it lies on, so it bunches into
/// folds along the arm. `size`: x across the arm (≈ arm width + 2 cm), y the
/// outside drop from the arm's top to the hem, z along the arm.
fn throw(k: &mut Kit, p: &Params, rng: &mut Rng, size: Vec3) -> Result<(), String> {
    let inner_share = p.num("inner", 0.45, 0.0, 1.0)?;
    let folds = p.num("folds", 0.5, 0.0, 1.0)?;
    let fringe = p.flag("fringe", true)?;
    let h = size * 0.5;
    // The real arm it lies on (`arm`: the arm part's soft_box `size`,
    // `params`, `seed` and its centre `offset` from this part), measured.
    let real = match p.get("arm") {
        Some(a) => Some(RealArm::new(a)?),
        None => None,
    };
    let arm_w = match &real {
        Some(r) => r.width_at(0.0),
        None => p.num("arm_width", (size.x - 0.025).max(0.05), 0.05, 1.0)?,
    };
    let arm_r = p.num("arm_radius", (arm_w * 0.38).min(0.07), 0.0, 0.2)?.min(arm_w * 0.5);
    let seat = p.num("seat", 0.24, 0.02, 2.0)?;
    let top = match &real {
        Some(r) => r.top_at(r.mid_x(), 0.0),
        None => h.y,
    };
    let fringe_len = if fringe { (size.y * 0.1).min(0.05) } else { 0.0 };
    let drop_out = size.y - fringe_len;
    let drop_in = (drop_out * inner_share).max(arm_r);
    let thick = 0.0035;
    // The arm: a 2D rounded box (x, y) running along z, top at `top`.
    let arm = move |q: Vec3| -> f32 {
        let c = Vec2::new(0.0, top - 2.0);
        let half = Vec2::new(arm_w * 0.5, 2.0);
        let d = (Vec2::new(q.x, q.y) - c).abs() - (half - Vec2::splat(arm_r));
        d.max(Vec2::ZERO).length() + d.x.max(d.y).min(0.0) - arm_r
    };
    let seat_y = top - seat;
    let real = real.map(std::sync::Arc::new);
    let collide = move |q: Vec3| -> Vec3 {
        let mut q = q;
        if let Some(r) = &real {
            q = r.push_out(q, thick);
            if q.x > r.right_at(q.y.min(top - 0.05), q.z) && q.y < seat_y + thick {
                q.y = seat_y + thick;
            }
            return q;
        }
        let d = arm(q) - thick;
        if d < 0.0 {
            let e = 1e-4;
            let g = Vec3::new(arm(q + Vec3::X * e) - arm(q - Vec3::X * e), arm(q + Vec3::Y * e) - arm(q - Vec3::Y * e), 0.0).normalize_or(Vec3::Y);
            q -= g * d;
        }
        // The seat cushion on the inside (+x) of the arm.
        if q.x > arm_w * 0.5 && q.y < seat_y + thick {
            q.y = seat_y + thick;
        }
        q
    };
    // The sheet, laid in the draped cross-section a little off the arm.
    let mut sec: Vec<Vec2> = Vec::new();
    // Cut from the cross-section of it lying on the arm (a hair off it):
    // cut it looser and the extra length all ends up in the drop.
    let off = thick + 0.001;
    let (xo, xi) = (-arm_w * 0.5 - off, arm_w * 0.5 + off);
    let rr = arm_r + off;
    let step = 0.012;
    let mut push_line = |a: Vec2, b: Vec2, v: &mut Vec<Vec2>| {
        let k = ((b - a).length() / step).ceil().max(1.0) as u32;
        for i in 0..k {
            v.push(a.lerp(b, i as f32 / k as f32));
        }
    };
    push_line(Vec2::new(xo, top - drop_out), Vec2::new(xo, top - arm_r), &mut sec);
    let arc = |c: Vec2, a0: f32, v: &mut Vec<Vec2>| {
        let k = ((rr * FRAC_PI_2) / step).ceil().max(2.0) as u32;
        for i in 0..k {
            v.push(c + Vec2::from_angle(a0 - i as f32 / k as f32 * FRAC_PI_2) * rr);
        }
    };
    arc(Vec2::new(-arm_w * 0.5 + arm_r, top - arm_r), PI, &mut sec);
    push_line(Vec2::new(-arm_w * 0.5 + arm_r, top + off), Vec2::new(arm_w * 0.5 - arm_r, top + off), &mut sec);
    arc(Vec2::new(arm_w * 0.5 - arm_r, top - arm_r), FRAC_PI_2, &mut sec);
    // Inside: down the arm to the seat, and whatever is left lies on the seat.
    let to_seat = (top - arm_r) - (seat_y + off);
    let down = (drop_in - arm_r).max(0.0);
    if down <= to_seat {
        push_line(Vec2::new(xi, top - arm_r), Vec2::new(xi, top - drop_in), &mut sec);
        sec.push(Vec2::new(xi, top - drop_in));
    } else {
        push_line(Vec2::new(xi, top - arm_r), Vec2::new(xi, seat_y + off), &mut sec);
        push_line(Vec2::new(xi, seat_y + off), Vec2::new(xi + down - to_seat, seat_y + off), &mut sec);
        sec.push(Vec2::new(xi + down - to_seat, seat_y + off));
    }
    let rows = sec.len();
    // Along the arm: the cloth is `slack` longer than the stretch it covers,
    // laid in gentle waves so the folds can form.
    let slack = 1.0 + 0.1 * folds;
    let cols = ((size.z * slack / step).ceil() as usize).clamp(12, 90);
    let mut c = Cloth { p: Vec::new(), prev: Vec::new(), w: Vec::new(), links: Vec::new(), tris: Vec::new(), slip: 0.0 };
    let (f1, ph1) = (rng.range(3.0, 5.0), rng.range(0.0, TAU));
    let amp = size.z * (slack * slack - 1.0).sqrt() / (TAU * f1) * 2.0;
    for q in &sec {
        let out = if q.y < top - arm_r { Vec2::new(q.x.signum(), 0.0) } else { Vec2::Y };
        for i in 0..cols {
            let u = i as f32 / (cols - 1) as f32;
            let z = -h.z + size.z * u;
            // Rest length along z: laid in waves standing off the arm.
            let wv = amp * (0.5 + 0.5 * (u * f1 * TAU + ph1).sin());
            c.p.push(Vec3::new(q.x + out.x * wv, q.y + out.y * wv, z));
            c.w.push(1.0);
        }
    }
    c.prev = c.p.clone();
    let ids: Vec<u32> = (0..(rows * cols) as u32).collect();
    // Weave with rest lengths from the waved (longer) layout, then let it fall.
    c.weave(&ids, cols, rows, 0.03);
    for l in &mut c.links {
        let (a, b) = (c.p[l.a as usize], c.p[l.b as usize]);
        let dz = (a.z - b.z).abs();
        let rest_flat = ((a - b).length_squared() - dz * dz + (dz * slack).powi(2)).sqrt();
        l.rest = l.rest.max(rest_flat);
    }
    // Tethers (long-range attachments): every particle to the one on top of
    // the arm in its column, no farther than the cloth between them. Without
    // them a hanging chain of links stretches a little at every link and
    // the hem ends up centimetres low.
    let top_row = (0..rows).max_by(|a, b| sec[*a].y.total_cmp(&sec[*b].y)).unwrap_or(0);
    for i in 0..cols {
        let mut along = 0.0f32;
        for (range, step_dir) in [((0..top_row).rev().collect::<Vec<_>>(), 1i32), ((top_row + 1..rows).collect::<Vec<_>>(), -1)] {
            along = 0.0;
            let mut prev = top_row;
            for j in range {
                along += (sec[j] - sec[prev]).length();
                prev = j;
                let _ = step_dir;
                c.links.push(Link { a: (top_row * cols + i) as u32, b: (j * cols + i) as u32, rest: along, stretch: 1.0, squeeze: 0.0 });
            }
        }
        let _ = along;
    }
    c.run(240, 24, 1.0 / 240.0, Vec3::new(0.0, -9.81, 0.0), 0.02, None, &collide);
    c.run(120, 30, 1.0 / 240.0, Vec3::new(0.0, -9.81, 0.0), 0.2, None, &collide);
    // Two faces `thick` apart (wool), edges closed.
    let at = |i: usize, j: usize| c.p[j * cols + i];
    let mut nrm = vec![Vec3::ZERO; rows * cols];
    for j in 0..rows {
        for i in 0..cols {
            let du = at((i + 1).min(cols - 1), j) - at(i.saturating_sub(1), j);
            let dv = at(i, (j + 1).min(rows - 1)) - at(i, j.saturating_sub(1));
            let mut nn = dv.cross(du).normalize_or(Vec3::Y);
            // Facing away from the arm.
            if arm(at(i, j) + nn * 0.01) < arm(at(i, j)) {
                nn = -nn;
            }
            nrm[j * cols + i] = nn;
        }
    }
    let mut m = Mesh::new();
    for side in [1.0f32, -1.0] {
        let first = m.pos.len() as u32;
        for j in 0..rows {
            for i in 0..cols {
                let nn = nrm[j * cols + i] * side;
                vtx(&mut m, at(i, j) + nrm[j * cols + i] * (thick * 0.5 * side + thick * 0.5), nn, [i as f32 / (cols - 1) as f32, j as f32 / (rows - 1) as f32]);
            }
        }
        grid(&mut m, first, cols as u32, rows as u32, |_, _| true);
    }
    smooth_normals(&mut m);
    let per_side = (rows * cols) as u32;
    let idx = |i: usize, j: usize| (j * cols + i) as u32;
    let mut edge = |m: &mut Mesh, a0: u32, a1: u32, out: Vec3| {
        let (b0, b1) = (a0 + per_side, a1 + per_side);
        let pts: Vec<Vec3> = [a0, a1, b1, b0].iter().map(|&v| Vec3::from_array(m.pos[v as usize])).collect();
        let f = m.pos.len() as u32;
        for p in &pts {
            vtx(m, *p, out, [0.0, 0.0]);
        }
        tri(m, f, f + 1, f + 2);
        tri(m, f, f + 2, f + 3);
    };
    for j in 0..rows - 1 {
        edge(&mut m, idx(0, j), idx(0, j + 1), Vec3::NEG_Z);
        edge(&mut m, idx(cols - 1, j), idx(cols - 1, j + 1), Vec3::Z);
    }
    for (j, nb) in [(0usize, 1usize), (rows - 1, rows - 2)] {
        let away = (at(cols / 2, j) - at(cols / 2, nb)).normalize_or(Vec3::NEG_Y);
        for i in 0..cols - 1 {
            edge(&mut m, idx(i, j), idx(i + 1, j), away);
        }
    }
    k.add("cloth", m);
    if fringe {
        // Tassels hang straight down from the outside hem (row 0).
        let every = ((0.02 / (size.z / cols as f32)).round() as usize).max(1);
        for i in (every / 2..cols).step_by(every) {
            let hem = at(i, 0) + nrm[i] * thick;
            let len = fringe_len * rng.range(0.8, 1.05);
            let sway = rng.range(-0.003, 0.003);
            let path = vec![hem + Vec3::Y * 0.002, hem + Vec3::new(sway * 0.5, -len * 0.5, sway), hem + Vec3::new(sway, -len, sway * 1.5)];
            k.add("fringe", sweep(&path, &circle(0.0022, 5), Vec3::X, false, true, |t| 1.0 - 0.4 * t));
            k.add("fringe", sphere(hem + Vec3::Y * -0.004, 0.007, 6));
        }
    }
    Ok(())
}

/// A fiddle-leaf fig (Ficus lyrata) grown by the rules a real one follows,
/// not assembled from shapes:
/// * Pot, saucer, soil 2.5 cm under the rim, uneven, with bark mulch; the
///   trunk comes out of the soil with a root flare.
/// * Trunk tapers upward and bends toward the light (`toward`, degrees
///   around +y from +z; 180 = -z, the window behind it).
/// * Apical dominance: the trunk keeps going to the top; side branches come
///   off at nodes on a 137.5° spiral, 30-50° from their parent, shorter
///   higher up, their tips turning up to the light; a branch's cross-section
///   is a share of its parent's (da Vinci: children's areas add up to the
///   parent's).
/// * Leaves on a 137.5° spiral along the upper part of every shoot, each on
///   a petiole; young small leaves at the tips, the big old ones lower down,
///   bigger leaves drooping more; the lower trunk is bare (old leaves have
///   dropped) with leaf scars at the old nodes.
/// * The blade is violin-shaped: broad near the tip, a waist, narrow base.
fn ficus(k: &mut Kit, p: &Params, rng: &mut Rng) -> Result<(), String> {
    let branches = p.int("branches", 3, 0, 6)?;
    let density = p.num("leaves", 0.8, 0.1, 1.0)?;
    let lean = p.num("lean", 0.5, 0.0, 1.0)?;
    let toward = p.num("toward", 180.0, -360.0, 360.0)?.to_radians();
    let golden = PI * (3.0 - 5f32.sqrt()); // 137.5°
    let light = Vec3::new(toward.sin(), 0.0, toward.cos());
    // Pot (a tapered planter), its saucer, the soil.
    let (r, h) = (0.17f32, 0.36f32);
    let mut v = vec![Vec2::new(0.0, 0.02)];
    hard(&mut v, r * 0.72, 0.02);
    v.push(Vec2::new(r * 0.75, 0.024));
    hard(&mut v, r * 0.98, h * 0.96);
    v.push(Vec2::new(r * 1.0, h));
    hard(&mut v, r * 0.93, h);
    v.push(Vec2::new(r * 0.92, h * 0.9));
    k.add("pot", lathe(&v, 40));
    let mut sv = vec![Vec2::new(0.0, 0.0)];
    hard(&mut sv, r * 0.95, 0.0);
    sv.push(Vec2::new(r * 0.98, 0.022));
    hard(&mut sv, r * 0.93, 0.022);
    sv.push(Vec2::new(r * 0.9, 0.006));
    sv.push(Vec2::new(0.0, 0.006));
    k.add("saucer", lathe(&sv, 40));
    let soil_y = h - 0.025;
    let rin = r * 0.92;
    // Soil: a polar grid, gently uneven, heaped a little at the trunk.
    let (nr, na) = (8u32, 40u32);
    let mut soil = Mesh::new();
    let bumps: Vec<(f32, f32, f32)> = (0..6).map(|_| (rng.range(0.0, TAU), rng.range(0.2, 0.9), rng.range(-0.006, 0.006))).collect();
    for i in 0..=nr {
        let rr = rin * i as f32 / nr as f32;
        for j in 0..=na {
            let a = j as f32 / na as f32 * TAU;
            let mut y = soil_y + 0.008 * (1.0 - (rr / rin)).powi(2);
            for (ba, bd, bh) in &bumps {
                let dx = rr * a.cos() - bd * rin * ba.cos();
                let dz = rr * a.sin() - bd * rin * ba.sin();
                y += bh * (-(dx * dx + dz * dz) / 0.003).exp();
            }
            vtx(&mut soil, Vec3::new(rr * a.cos(), y, rr * a.sin()), Vec3::Y, [i as f32 / nr as f32, j as f32 / na as f32]);
        }
    }
    grid(&mut soil, 0, na + 1, nr + 1, |_, _| true);
    smooth_normals(&mut soil);
    k.add("soil", soil);
    // Bark mulch: flat chips lying on the soil every which way.
    for i in 0..70 {
        let a = rng.range(0.0, TAU);
        let d = rin * rng.range(0.12, 0.96).sqrt();
        let c = Vec3::new(a.cos() * d, soil_y + 0.002 + 0.008 * (1.0 - d / rin).powi(2), a.sin() * d);
        // Chip sizes spread like real mulch: many small, a few big.
        let s = rng.range(0.3, 1.0).powi(2);
        let chip = prim(Shape::Box, Vec3::new(0.006 + 0.02 * s, rng.range(0.0015, 0.003), 0.004 + 0.012 * s * rng.range(0.5, 1.0)), 0.0, 4);
        k.add("mulch", place(chip, c, Quat::from_euler(glam::EulerRot::YXZ, rng.range(0.0, TAU), rng.range(-0.3, 0.3), rng.range(-0.3, 0.3))));
        if i % 2 == 0 {
            let a2 = rng.range(0.0, TAU);
            let d2 = rin * rng.range(0.05, 0.97).sqrt();
            let c2 = Vec3::new(a2.cos() * d2, soil_y + 0.001 + 0.008 * (1.0 - d2 / rin).powi(2), a2.sin() * d2);
            k.add("perlite", sphere(c2, rng.range(0.003, 0.006), 4));
        }
    }
    // Trunk: from under the soil, leaning toward the light, tapering.
    let height = 1.55f32;
    let base = Vec3::new(rng.range(-0.015, 0.015), soil_y - 0.03, rng.range(-0.015, 0.015));
    let top = base + Vec3::Y * height + light * (0.22 * lean) + Vec3::new(rng.range(-0.04, 0.04), 0.0, rng.range(-0.04, 0.04));
    let trunk = bezier(base, base + Vec3::Y * height * 0.35, top - Vec3::Y * height * 0.3 - light * 0.05 * lean, top, 18);
    let r0 = 0.03f32;
    // Root flare: the first few cm swell out into the soil.
    k.add("bark", sweep(&trunk, &circle(r0, 8), light, false, true, |t| (1.0 - 0.6 * t) * (1.0 + 0.6 * (-t * 25.0).exp())));
    // Shoots that carry leaves: (path, radius at start, where on it leaves start).
    let mut shoots: Vec<(Vec<Vec3>, f32, f32)> = vec![(trunk.clone(), r0 * 0.4, 0.55)];
    let along = |path: &[Vec3], t: f32| -> (Vec3, Vec3) {
        let f = t * (path.len() - 1) as f32;
        let i = (f.floor() as usize).min(path.len() - 2);
        let s = f - i as f32;
        (path[i].lerp(path[i + 1], s), (path[i + 1] - path[i]).normalize_or(Vec3::Y))
    };
    let mut yaw = rng.range(0.0, TAU);
    for b in 0..branches {
        // Nodes on the upper half, the lowest branch longest.
        let t = 0.48 + 0.4 * (b as f32 + rng.range(0.0, 0.6)) / branches.max(1) as f32;
        let (at, dir) = along(&trunk, t);
        yaw += golden;
        let out = Vec3::new(yaw.sin(), 0.0, yaw.cos());
        let angle = rng.range(30f32, 50.0).to_radians();
        let side = (dir * angle.cos() + out * angle.sin()).normalize();
        let len = (0.55 - 0.3 * (t - 0.48) / 0.4) * rng.range(0.85, 1.1);
        let end = at + side * len + Vec3::Y * len * 0.35 + light * 0.06 * lean;
        let path = bezier(at, at + side * len * 0.4, end - Vec3::Y * len * 0.2, end, 12);
        // da Vinci: this branch takes ~30% of the trunk's area here.
        let rb = r0 * (1.0 - 0.6 * t) * 0.3f32.sqrt();
        k.add("bark", sweep(&path, &circle(rb, 6), Vec3::Y, false, true, |s| 1.0 - 0.65 * s));
        shoots.push((path, rb * 0.35, 0.25));
    }
    // Leaves along each shoot's upper part; scars below on the trunk.
    for (si, (path, rtip, from)) in shoots.iter().enumerate() {
        // At most ~54 leaves on the whole plant (the triangle budget): more
        // branches share them out.
        let total = (13.0 + 10.0 * branches as f32) * density;
        let share = (54.0 / total).min(1.0);
        let n = ((if si == 0 { 13.0 } else { 10.0 }) * density * share).round().max(2.0) as u32;
        let mut lyaw = rng.range(0.0, TAU);
        for i in 0..n {
            // i = 0 lowest (oldest) .. n-1 at the tip (youngest).
            let t = from + (1.0 - from) * (i as f32 + 0.5) / n as f32;
            let (at, dir) = along(path, t.min(0.985));
            lyaw += golden;
            let age = 1.0 - i as f32 / n as f32; // 1 old .. 0 young
            let len = 0.17 + 0.2 * age.powf(0.7) * rng.range(0.85, 1.1);
            let out = Vec3::new(lyaw.sin(), 0.0, lyaw.cos());
            // Petiole: short, out and up from the node.
            let pet_len = 0.025 + 0.025 * age;
            let pet_dir = (out * 0.75 + dir * 0.6).normalize();
            let pet_end = at + pet_dir * pet_len;
            let pr = (rtip * 0.5).max(0.0022);
            k.add("bark", sweep(&[at, at + pet_dir * pet_len * 0.5, pet_end], &circle(pr, 4), Vec3::Y, false, true, |_| 1.0));
            let l = Leaf {
                len,
                width: len * 0.3,
                // Young leaves stand up; big old ones lie out and droop.
                pitch: 0.95 - 0.55 * age + rng.range(-0.1, 0.1),
                bend: 0.35 + 1.1 * age * len / 0.33,
                shape: |u| {
                    // Narrow at the stalk, a waist, broadest near the rounded tip.
                    let body = (PI * (0.03 + 0.97 * u.powf(0.8))).sin().max(0.0).powf(0.45) * (0.55 + 0.7 * u);
                    body * (1.0 - 0.22 * (-((u - 0.38) / 0.1).powi(2)).exp())
                },
                slant: 0.25,
                fold: 0.08,
                rows: 10,
                cols: 6,
            };
            let (mesh, mid) = leaf(&l, |_, _| false);
            // Face the leaf out along its petiole, tipped toward the light a little.
            let face = (out + light * 0.25 * lean).normalize_or(out);
            let rot = Quat::from_rotation_y(face.x.atan2(face.z)) * Quat::from_rotation_z(rng.range(-0.2, 0.2));
            k.add("leaf", place(mesh, pet_end, rot));
            let rib: Vec<Vec3> = mid.iter().step_by(2).map(|q| pet_end + rot * (*q + Vec3::Y * 0.0012)).collect();
            if rib.len() > 1 {
                k.add("vein", sweep(&rib, &circle(0.0016, 4), Vec3::Y, false, false, |s| 1.0 - 0.7 * s));
            }
        }
    }
    // Leaf scars where old leaves fell, on the bare lower trunk.
    for i in 0..6 {
        let t = 0.12 + 0.46 * i as f32 / 6.0;
        let (at, _) = along(&trunk, t);
        let a = i as f32 * golden;
        let rad = r0 * (1.0 - 0.6 * t);
        k.add("bark", sphere(at + Vec3::new(a.sin(), 0.0, a.cos()) * rad * 0.95, 0.008, 5));
    }
    Ok(())
}

/// Over-ear headphones hung on their stand, built the way they are made and
/// hang, not tiled from boxes:
/// * Stand: weighted wooden base on a rubber foot, a metal pole, a curved
///   cradle on top with a rubber strip.
/// * Headband: one continuous spring-steel band over an arc, a padded
///   leather cushion under its middle; the cushion is what rests on the
///   cradle.
/// * At each end of the band a slider runs down into a U-shaped yoke that
///   holds the cup at two pivots on its sides.
/// * Cups: oval shells, ear pads facing each other (inward, ±z) — leather
///   rings with a seam round their middle; gravity hangs them straight
///   down under the band.
/// * The cable leaves the left cup at the bottom, falls to the desk and
///   lies along it.
/// Natural size (not stretched): base on y = 0, centred on the pole.
fn headphones_stand(k: &mut Kit, p: &Params, rng: &mut Rng) -> Result<(), String> {
    let cable = p.flag("cable", true)?;
    // Stand.
    let mut v = vec![Vec2::new(0.0, 0.003)];
    hard(&mut v, 0.056, 0.003);
    v.push(Vec2::new(0.058, 0.008));
    v.push(Vec2::new(0.057, 0.015));
    hard(&mut v, 0.054, 0.017);
    v.push(Vec2::new(0.0, 0.017));
    k.add("base", lathe(&v, 40));
    let foot = vec![Vec2::new(0.0, 0.0), Vec2::new(0.053, 0.0), Vec2::new(0.054, 0.003), Vec2::new(0.0, 0.003)];
    k.add("foot", lathe(&foot, 40));
    let cradle_top = 0.276f32;
    k.add("metal", rod(Vec3::new(0.0, 0.016, 0.0), Vec3::new(0.0, cradle_top - 0.02, 0.0), 0.012, 16));
    k.add("metal", place(prim(Shape::Cylinder, Vec3::new(0.026, 0.008, 0.026), 0.0, 20), Vec3::new(0.0, 0.02, 0.0), Quat::IDENTITY));
    // Cradle: an arc in the y-z plane, the band's curve, 30 mm wide.
    let arc = |c: Vec3, r: f32, a0: f32, a1: f32, n: u32| -> Vec<Vec3> {
        (0..=n).map(|i| {
            let a = (a0 + (a1 - a0) * i as f32 / n as f32).to_radians();
            c + Vec3::new(0.0, r * a.cos(), r * a.sin())
        }).collect()
    };
    let cradle_c = Vec3::new(0.0, cradle_top - 0.035, 0.0);
    k.add("metal", sweep(&arc(cradle_c, 0.03, -65.0, 65.0, 16), &rounded_rect(0.03, 0.008, 0.003, 3), Vec3::X, false, true, |_| 1.0));
    k.add("foot", sweep(&arc(cradle_c, 0.0345, -55.0, 55.0, 14), &rounded_rect(0.024, 0.002, 0.0008, 2), Vec3::X, false, true, |_| 1.0));
    k.add("metal", rod(Vec3::new(0.0, cradle_top - 0.025, 0.0), Vec3::new(0.0, cradle_top - 0.008, 0.0), 0.016, 12));
    // Headband over the cradle: the cushion's underside sits on the rubber strip.
    let r_band = 0.09f32;
    let rest = cradle_c.y + 0.0355;               // top of the rubber strip
    let cush_t = 0.012f32;
    let c = Vec3::new(0.0, rest + cush_t - (r_band - 0.007), 0.0);
    let sway = rng.range(-2.0, 2.0);               // it never hangs perfectly square
    let band = arc(c, r_band, -97.0 + sway, 97.0 + sway, 40);
    k.add("band", sweep(&band, &rounded_rect(0.03, 0.0035, 0.0012, 2), Vec3::X, false, true, |_| 1.0));
    k.add("cushion", sweep(&arc(c, r_band - 0.007 - cush_t * 0.5 + 0.0045, -62.0 + sway, 62.0 + sway, 30), &rounded_rect(0.026, cush_t, 0.005, 4), Vec3::X, false, true, |t| 0.75 + 0.25 * (t * PI).sin()));
    // Each side: slider, yoke, cup, pad.
    let cup_r = 0.046f32;
    for (side, a) in [(-1.0f32, -97.0f32 + sway), (1.0, 97.0 + sway)] {
        let end = c + Vec3::new(0.0, r_band * a.to_radians().cos(), r_band * a.to_radians().sin());
        let slider_bot = end - Vec3::Y * 0.032;
        k.add("metal", place(rbox(Vec3::new(0.012, 0.036, 0.005), 0.0015), (end + slider_bot) * 0.5, Quat::IDENTITY));
        // Yoke: a U in the x-y plane around the cup, pivots at the cup's sides.
        let cup_c = Vec3::new(0.0, slider_bot.y - 0.006 - cup_r * 0.95, end.z - side * 0.004);
        let span = cup_r * 0.9 + 0.007;
        let mut u = vec![Vec3::new(-span, cup_c.y, cup_c.z)];
        for i in 0..=12 {
            let t = PI - i as f32 / 12.0 * PI;
            u.push(Vec3::new(span * t.cos(), cup_c.y + (slider_bot.y - cup_c.y) * t.sin().max(0.0).powf(0.35), cup_c.z));
        }
        u.push(Vec3::new(span, cup_c.y, cup_c.z));
        k.add("metal", sweep(&u, &rounded_rect(0.005, 0.009, 0.002, 2), Vec3::Z, false, true, |_| 1.0));
        for sx in [-1.0f32, 1.0] {
            k.add("metal", place(prim(Shape::Cylinder, Vec3::new(0.008, 0.006, 0.008), 0.0, 12), Vec3::new(sx * (span - 0.002), cup_c.y, cup_c.z), Quat::from_rotation_z(FRAC_PI_2)));
        }
        // Cup: an oval shell, its open face (with the pad) toward the other cup.
        let mut shell = vec![Vec2::new(0.0, 0.0)];
        shell.extend([Vec2::new(cup_r * 0.55, 0.0), Vec2::new(cup_r * 0.85, 0.004), Vec2::new(cup_r, 0.014), Vec2::new(cup_r, 0.03)]);
        hard(&mut shell, cup_r * 0.97, 0.032);
        shell.push(Vec2::new(0.0, 0.032));
        let to_z = Quat::from_rotation_arc(Vec3::Y, Vec3::Z * -side);
        let oval = Mat4::from_scale(Vec3::new(0.88, 1.0, 1.0));
        let cup_mesh = transform(place(lathe(&shell, 36), Vec3::ZERO, to_z), oval);
        let outer = cup_c + Vec3::Z * side * 0.034;  // back of the shell, outward
        k.add("cup", place(cup_mesh, outer, Quat::IDENTITY));
        // Ear pad: a leather ring on the open face, seam round its middle.
        let face = outer - Vec3::Z * side * 0.032;
        let ring: Vec<Vec3> = (0..40).map(|i| {
            let a = i as f32 / 40.0 * TAU;
            face + Vec3::new(a.cos() * (cup_r - 0.012) * 0.88, a.sin() * (cup_r - 0.012), 0.0)
        }).collect();
        let pad_c = face - Vec3::Z * side * 0.011;
        let pad_ring: Vec<Vec3> = ring.iter().map(|q| *q - Vec3::Z * side * 0.011).collect();
        let _ = pad_c;
        k.add("pad", sweep(&pad_ring, &rounded_rect(0.022, 0.024, 0.009, 4), Vec3::Z, true, false, |_| 1.0));
        let seam: Vec<Vec3> = ring.iter().map(|q| {
            let d = Vec3::new(q.x - face.x, q.y - face.y, 0.0).normalize_or(Vec3::X);
            *q - Vec3::Z * side * 0.011 + d * 0.0125
        }).collect();
        k.add("seam", sweep(&seam, &circle(0.0009, 4), Vec3::Z, true, false, |_| 1.0));
        // Cable from the left cup's bottom down to the desk, then along it.
        if cable && side < 0.0 {
            let start = outer - Vec3::Z * side * 0.012 - Vec3::Y * cup_r * 0.92;
            let plug = start - Vec3::Y * 0.014;
            k.add("metal", rod(start, plug, 0.006, 10));
            let ground = Vec3::new(rng.range(0.03, 0.06), 0.0026, plug.z - 0.05);
            let path = bezier(plug, plug - Vec3::Y * 0.12, ground + Vec3::new(0.0, 0.05, 0.03), ground, 20);
            let mut path = path;
            let tail = bezier(ground, ground + Vec3::new(0.05, 0.0, -0.03), ground + Vec3::new(0.12, 0.0, 0.02), ground + Vec3::new(0.16, 0.0, -0.04), 12);
            path.extend(tail.into_iter().skip(1));
            k.add("cable", sweep(&path, &circle(0.0018, 5), Vec3::Y, false, true, |_| 1.0));
        }
    }
    Ok(())
}

/// A trailing plant (pothos / philodendron / string of coins) grown by its
/// rules, sitting in a pot whose rim is `rim` (m, radius) at y = 0.008
/// above this part's origin (the soil's middle):
/// * Soil: uneven, a little below the rim, with perlite; vines start in it.
/// * Each vine rises a few cm out of the soil, arches over the rim and then
///   hangs under its own weight: a soft curve, not a straight rod, drifting
///   a little sideways; the free end is the lightest and swings out least.
/// * Leaves alternate along the vine (left, right), each on a short petiole,
///   the blade turned out from the pot and up to the light; they get smaller
///   toward the growing tip. `leaf`: "heart" (pothos) or "round" (coins).
/// * A few short young shoots stay upright in the pot (new growth).
/// Natural size (not stretched).
fn trailing_plant(k: &mut Kit, p: &Params, rng: &mut Rng) -> Result<(), String> {
    let vines = p.int("vines", 7, 2, 12)?;
    let length = p.num("length", 0.6, 0.1, 1.5)?;
    let rim = p.num("rim", 0.09, 0.03, 0.3)?;
    let round = p.pick("leaf", &["heart", "round"])? == "round";
    let soil_r = rim * 0.92;
    // Soil: a slightly domed, uneven disc with perlite grains.
    let (nr, na) = (5u32, 28u32);
    let mut soil = Mesh::new();
    for i in 0..=nr {
        let rr = soil_r * i as f32 / nr as f32;
        for j in 0..=na {
            let a = j as f32 / na as f32 * TAU;
            let y = 0.004 * (1.0 - (rr / soil_r).powi(2)) + 0.0015 * ((a * 3.0).sin() * (rr * 90.0).cos());
            vtx(&mut soil, Vec3::new(rr * a.cos(), y, rr * a.sin()), Vec3::Y, [0.0, 0.0]);
        }
    }
    grid(&mut soil, 0, na + 1, nr + 1, |_, _| true);
    smooth_normals(&mut soil);
    k.add("soil", soil);
    for _ in 0..14 {
        let a = rng.range(0.0, TAU);
        let d = soil_r * rng.range(0.05, 0.95).sqrt();
        k.add("perlite", sphere(Vec3::new(a.cos() * d, 0.004 * (1.0 - (d / soil_r).powi(2)) + 0.001, a.sin() * d), rng.range(0.003, 0.005), 4));
    }
    let golden = PI * (3.0 - 5f32.sqrt());
    let mut yaw = rng.range(0.0, TAU);
    // Leaf budget: about 110 leaves on the plant.
    let spacing = (length * vines as f32 / 110.0).max(0.04);
    for v in 0..vines {
        yaw += golden + rng.range(-0.3, 0.3);
        let out = Vec3::new(yaw.cos(), 0.0, yaw.sin());
        let side = Vec3::new(-out.z, 0.0, out.x);
        let len = length * rng.range(0.55, 1.1);
        let start = out * soil_r * rng.range(0.1, 0.5);
        let crown = out * (rim * 0.75) + Vec3::Y * rng.range(0.03, 0.06);
        let over = out * (rim + 0.012) + Vec3::Y * 0.012;
        // Hanging part: drop with a soft outward bow and a sideways drift.
        let drift = side * rng.range(-0.06, 0.06);
        let bow = rng.range(0.02, 0.06);
        let mut path = bezier(start, start + Vec3::Y * 0.04, crown, over, 6);
        let steps = ((len / 0.03).ceil() as u32).max(4);
        for i in 1..=steps {
            let t = i as f32 / steps as f32;
            let drop = len * t;
            let outwards = bow * (t * PI).sin() * (1.0 - 0.3 * t);
            path.push(over + out * outwards + drift * t * t + Vec3::Y * -drop + side * 0.006 * (t * 9.0 + v as f32).sin());
        }
        k.add("stem", sweep(&path, &circle(0.0022, 5), Vec3::Y, false, true, |t| 1.0 - 0.4 * t));
        // Leaves along the vine, alternating, smaller toward the tip.
        let total: f32 = path.windows(2).map(|w| (w[1] - w[0]).length()).sum();
        let mut acc = 0.0f32;
        let mut next = spacing * 0.8;
        let mut alt = 1.0f32;
        for w in path.windows(2) {
            let seg = (w[1] - w[0]).length();
            while acc + seg >= next {
                let at = w[0].lerp(w[1], ((next - acc) / seg).clamp(0.0, 1.0));
                let tang = (w[1] - w[0]).normalize_or(Vec3::NEG_Y);
                let f = next / total; // 0 at the pot .. 1 at the tip
                alt = -alt;
                let leaf_len = if round { 0.022 } else { 0.07 } * (1.0 - 0.55 * f) * rng.range(0.85, 1.1);
                // Petiole: out from the vine, sideways and away from the pot.
                let away = (out + side * alt * 0.8).normalize();
                let pet_end = at + (away * 0.8 + Vec3::Y * 0.3).normalize() * (if round { 0.006 } else { 0.015 });
                k.add("stem", sweep(&[at, pet_end], &circle(0.0012, 4), Vec3::Y, false, false, |_| 1.0));
                let l = Leaf {
                    len: leaf_len,
                    width: leaf_len * if round { 0.5 } else { 0.38 },
                    pitch: rng.range(-0.15, 0.35),
                    bend: rng.range(0.2, 0.5),
                    shape: if round {
                        |u: f32| (PI * u).sin().max(0.0).powf(0.5)
                    } else {
                        // Heart: broad near the stalk (two lobes), tapering to a point.
                        |u: f32| (PI * (0.08 + 0.92 * u)).sin().max(0.0).powf(0.7) * (1.25 - 0.75 * u)
                    },
                    slant: 0.2,
                    fold: 0.06,
                    rows: 6,
                    cols: 4,
                };
                let (mesh, _) = leaf(&l, |_, _| false);
                let rot = Quat::from_rotation_y(away.x.atan2(away.z)) * Quat::from_rotation_z(rng.range(-0.3, 0.3));
                k.add("leaf", place(mesh, pet_end, rot));
                let _ = tang;
                next += spacing * rng.range(0.8, 1.2);
            }
            acc += seg;
        }
    }
    // New growth: a few short upright shoots in the pot.
    for _ in 0..3 {
        let a = rng.range(0.0, TAU);
        let b = Vec3::new(a.cos(), 0.0, a.sin()) * soil_r * rng.range(0.0, 0.4);
        let tip = b + Vec3::Y * rng.range(0.03, 0.06) + Vec3::new(a.cos(), 0.0, a.sin()) * 0.02;
        k.add("stem", sweep(&[b, tip], &circle(0.0018, 4), Vec3::Y, false, true, |_| 1.0));
        let l = Leaf { len: if round { 0.015 } else { 0.035 }, width: if round { 0.008 } else { 0.014 }, pitch: 0.9, bend: 0.3, shape: |u: f32| (PI * u).sin().max(0.0).powf(0.6), slant: 0.2, fold: 0.1, rows: 5, cols: 4 };
        let (mesh, _) = leaf(&l, |_, _| false);
        k.add("leaf", place(mesh, tip, Quat::from_rotation_y(a)));
    }
    Ok(())
}

fn picture_frame(k: &mut Kit, p: &Params) -> Result<(), String> {
    let with_mat = p.flag("mat", true)?;
    let stand = p.flag("stand", false)?;
    let (w, h, mw, d) = (0.3f32, 0.4f32, 0.03f32, 0.025f32);
    let rect = |hw: f32, hh: f32, z: f32| vec![Vec3::new(-hw, -hh, z), Vec3::new(hw, -hh, z), Vec3::new(hw, hh, z), Vec3::new(-hw, hh, z)];
    // Moulding profile: x = depth (+ front), y = outward; a raised outer
    // lip, a cove, a small bevel to the opening.
    let mut prof = Vec::new();
    hard(&mut prof, -d * 0.5, -mw * 0.5);
    hard(&mut prof, -d * 0.5, mw * 0.5);
    prof.extend([Vec2::new(d * 0.5 - 0.004, mw * 0.5), Vec2::new(d * 0.5, mw * 0.5 - 0.004), Vec2::new(d * 0.5 - 0.001, mw * 0.5 - 0.009)]);
    prof.extend([Vec2::new(d * 0.5 - 0.006, mw * 0.5 - 0.015), Vec2::new(d * 0.5 - 0.004, -mw * 0.5 + 0.007)]);
    hard(&mut prof, d * 0.5 - 0.004, -mw * 0.5 + 0.004);
    hard(&mut prof, d * 0.5 - 0.009, -mw * 0.5);
    // Counter-clockwise in (x, y).
    let area: f32 = (0..prof.len()).map(|i| prof[i].perp_dot(prof[(i + 1) % prof.len()])).sum();
    if area < 0.0 {
        prof.reverse();
    }
    let path = rect(w * 0.5 - mw * 0.5, h * 0.5 - mw * 0.5, 0.0);
    let frame = sweep(&path, &prof, Vec3::Z, true, false, |_| 1.0);
    k.add("frame", frame);
    let (ow, oh) = (w - 2.0 * mw + 0.006, h - 2.0 * mw + 0.006);
    if with_mat {
        let band = 0.045;
        let mat_prof = vec![Vec2::new(-0.001, -band * 0.5), Vec2::new(-0.001, band * 0.5), Vec2::new(0.001, band * 0.5), Vec2::new(0.001, -band * 0.5 + 0.002)];
        let path = rect(ow * 0.5 - band * 0.5, oh * 0.5 - band * 0.5, -0.004);
        k.add("mat", sweep(&path, &mat_prof, Vec3::Z, true, false, |_| 1.0));
    }
    k.add("art", place(prim(Shape::Box, Vec3::new(ow, oh, 0.001), 0.0, 4), Vec3::new(0.0, 0.0, -0.0055), Quat::IDENTITY));
    k.add("frame", place(prim(Shape::Box, Vec3::new(w - 0.02, h - 0.02, 0.003), 0.0, 4), Vec3::new(0.0, 0.0, -d * 0.5 + 0.0015), Quat::IDENTITY));
    if stand {
        let leg = place(rbox(Vec3::new(0.03, 0.22, 0.004), 0.0015), Vec3::new(0.0, -0.11, 0.0), Quat::IDENTITY);
        k.add("frame", place(leg, Vec3::new(0.0, 0.06, -d * 0.5 - 0.002), Quat::from_rotation_x(0.35)));
    }
    Ok(())
}

// ---------------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::BTreeMap;

    fn variants(name: &str) -> Vec<Value> {
        let mut v = vec![Value::Null];
        let extra = match name {
            "office_chair" => serde_json::json!([{"legs": 8, "arms": false, "headrest": true}, {"legs": 3}]),
            "desk_lamp" => serde_json::json!([{"lift": 85, "head": 0}, {"lift": 10, "head": 90}]),
            "floor_lamp" => serde_json::json!([{"shade": "cone"}]),
            "pendant_lamp" => serde_json::json!([{"shade": "cone", "cord": 3}, {"shade": "globe", "cord": 0.05}]),
            "monstera" => serde_json::json!([{"leaves": 10}, {"leaves": 3, "seed": 9}]),
            "potted_plant" => serde_json::json!([{"leaves": 40, "droop": 1}, {"leaves": 4, "droop": 0}]),
            "book_row" => serde_json::json!([{"count": 40, "lean": true}, {"count": 1}]),
            "mug" => serde_json::json!([{"filled": false}]),
            "keyboard" => serde_json::json!([{"layout": "full"}, {"layout": "compact"}]),
            "cushion" => serde_json::json!([{"piping": false, "puff": 1}, {"puff": 0}, {"squash": 1, "puff": 0.8}]),
            "picture_frame" => serde_json::json!([{"mat": false, "stand": true}]),
            "trailing_plant" => serde_json::json!([{"vines": 12, "length": 1.5, "leaf": "round"}, {"vines": 2, "length": 0.1}]),
            "ficus" => serde_json::json!([{"branches": 6, "leaves": 1, "lean": 1}, {"branches": 0, "leaves": 0.1, "lean": 0}]),
            "soft_box" => serde_json::json!([{"sag": 1, "sit": -1, "piping": "top", "puff": 1, "wrinkle": 1}, {"piping": "none", "puff": 0, "radius": 0.15}]),
            "throw" => serde_json::json!([{"fringe": false, "folds": 1, "inner": 0.3}, {"inner": 1}]),
            _ => serde_json::json!([]),
        };
        v.extend(extra.as_array().cloned().unwrap_or_default());
        v
    }

    #[test]
    fn prefab_every_one_builds_sane_and_fills_its_size() {
        for prefab in PREFABS {
            for params in variants(prefab.name) {
                let size = prefab.size;
                let slots = build(prefab.name, size, &params, 7).unwrap_or_else(|e| panic!("{}: {e}", prefab.name));
                assert!(!slots.is_empty(), "{}", prefab.name);
                let (mut lo, mut hi) = (Vec3::splat(f32::MAX), Vec3::splat(f32::MIN));
                let mut tris = 0;
                for (slot, m) in &slots {
                    assert!(prefab.slots.iter().any(|d| d.name == slot), "{} slot {slot}", prefab.name);
                    assert_eq!(m.pos.len(), m.nrm.len());
                    assert_eq!(m.pos.len(), m.uv.len());
                    assert!(m.idx.iter().all(|&i| (i as usize) < m.pos.len()));
                    tris += m.triangles();
                    for (p, n) in m.pos.iter().zip(&m.nrm) {
                        let (p, n) = (Vec3::from_array(*p), Vec3::from_array(*n));
                        assert!(p.is_finite() && n.is_finite(), "{} {slot} NaN", prefab.name);
                        assert!((n.length() - 1.0).abs() < 1e-3, "{} {slot} normal {n}", prefab.name);
                        lo = lo.min(p);
                        hi = hi.max(p);
                    }
                    assert!(m.uv.iter().all(|u| u[0].is_finite() && u[1].is_finite()));
                }
                let half = Vec3::from_array(size) * 0.5;
                // Simulated cloth: physics sets its extent; it stays within a few cm of its box.
                // Built standing on y = 0 (a stand on a desk), the cable lying out on the desk.
                if prefab.name == "headphones_stand" || prefab.name == "trailing_plant" {
                    assert!(lo.is_finite() && hi.is_finite() && hi.y > 0.0, "{} {params} {lo}..{hi}", prefab.name);
                    println!("{:14} {:60} {tris:6} triangles (stand, {lo}..{hi})", prefab.name, params.to_string());
                    continue;
                }
                if natural(prefab.name) {
                    // (A throw's inside flap may lie out along the seat: +x is open.)
                    let hi_ok = if prefab.name == "throw" { hi.truncate().y <= half.y + 0.06 && hi.z <= half.z + 0.06 } else { hi.cmple(half + Vec3::splat(0.06)).all() };
                    assert!(hi_ok && lo.cmpge(-half - Vec3::splat(0.06)).all(), "{} {params} {lo}..{hi} vs {half}", prefab.name);
                    println!("{:14} {:60} {tris:6} triangles (simulated, {lo}..{hi})", prefab.name, params.to_string());
                    continue;
                }
                let tol = 1e-3;
                assert!((hi - half).abs().max_element() < tol, "{} {params} hi {hi} vs {half}", prefab.name);
                assert!((lo + half).abs().max_element() < tol, "{} {params} lo {lo}", prefab.name);
                assert!(tris <= MAX_TRIANGLES, "{} {params}: {tris} triangles", prefab.name);
                println!("{:14} {:60} {tris:6} triangles", prefab.name, params.to_string());
            }
        }
    }

    #[test]
    fn prefab_soft_box_long_seat_stays_in_budget_and_crowns() {
        // A 2.2 m sofa base and a seat cushion: under the triangle budget,
        // the top crowns above the corners, sitting dents it.
        let long = build("soft_box", [2.2, 0.16, 0.92], &Value::Null, 1).unwrap();
        let tris: usize = long.iter().map(|(_, m)| m.triangles()).sum();
        assert!(tris <= MAX_TRIANGLES, "{tris}");
        let top_at = |slots: &[(String, Mesh)], x: f32, z: f32| -> f32 {
            let m = &slots.iter().find(|(n, _)| n == "fabric").unwrap().1;
            m.pos.iter().filter(|p| (p[0] - x).abs() < 0.04 && (p[2] - z).abs() < 0.04).map(|p| p[1]).fold(f32::MIN, f32::max)
        };
        let plain = build("soft_box", [0.64, 0.16, 0.72], &serde_json::json!({"puff": 0.8}), 1).unwrap();
        assert!(top_at(&plain, 0.0, 0.0) > top_at(&plain, 0.26, 0.3) + 0.01, "crowned");
        let sat = build("soft_box", [0.64, 0.16, 0.72], &serde_json::json!({"puff": 0.8, "sag": 1}), 1).unwrap();
        assert!(top_at(&sat, 0.0, 0.04) < top_at(&plain, 0.0, 0.04) - 0.01, "dented");
        assert_eq!(plain.iter().filter(|(n, _)| n == "piping").count(), 1);
    }

    #[test]
    fn prefab_same_seed_same_mesh_and_any_size() {
        for prefab in PREFABS {
            let a = build(prefab.name, [1.0, 2.0, 0.5], &Value::Null, 3).unwrap();
            let b = build(prefab.name, [1.0, 2.0, 0.5], &Value::Null, 3).unwrap();
            assert_eq!(a.len(), b.len());
            for ((_, x), (_, y)) in a.iter().zip(&b) {
                assert_eq!(x.pos, y.pos, "{}", prefab.name);
            }
        }
        let a = build("monstera", [1.0; 3], &Value::Null, 1).unwrap();
        let b = build("monstera", [1.0; 3], &Value::Null, 2).unwrap();
        assert_ne!(a[3].1.pos, b[3].1.pos, "seed changes the plant");
    }

    #[test]
    fn prefab_bad_names_and_params_are_refused() {
        assert!(build("sofa_xl", [1.0; 3], &Value::Null, 0).err().unwrap_or_default().contains("office_chair"));
        assert!(build("office_chair", [1.0; 3], &serde_json::json!({"legs": "five"}), 0).is_err());
        assert!(build("keyboard", [1.0; 3], &serde_json::json!({"layout": "60"}), 0).is_err());
        assert!(build("mug", [1.0; 3], &serde_json::json!([1]), 0).is_err());
    }

    #[test]
    fn prefab_part_expands_into_slots_in_the_glb() {
        let part: Part = serde_json::from_value(serde_json::json!({
            "shape": "prefab", "prefab": "desk_lamp", "size": [0.16, 0.45, 0.36],
            "params": {"lift": 50}, "slots": {"shade": {"color": "#AA3322", "material": "metal_brushed"}}
        }))
        .unwrap();
        check(&part).unwrap();
        assert!(textured(&part));
        let list = expand_parts(&[&part]);
        assert_eq!(list.len(), 3);
        let shade = list.iter().find(|(p, _)| p.color == "#AA3322").expect("shade slot");
        assert_eq!(shade.0.material, Material::MetalBrushed);
        assert!(list.iter().any(|(p, _)| p.emissive.is_some()), "bulb glows");
        let glb = crate::feature::group_glb(&[&part]);
        let scene = scene::load_bytes(&glb, "lamp", None, scene::LoadOptions::default()).expect("reads");
        assert!(scene.report.triangles > 1000);
        // Unknown slot or name: refused.
        let mut bad = part.clone();
        bad.slots = Some(BTreeMap::from([("leaf".to_string(), Slot::default())]));
        assert!(check(&bad).is_err());
        bad.slots = None;
        bad.prefab = Some("lamp".into());
        assert!(check(&bad).is_err());
    }
}
