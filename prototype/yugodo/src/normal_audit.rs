//! Normal audit: do the normals of AI-made props look like real objects,
//! and are they fine enough?
//!
//! A prop's shading normals come from two places, and both are checked:
//!
//! - **The part's mesh** (`crate::shapes`, prefabs): vertex normals.
//!   - `normals`: every normal finite, unit length, on the side the
//!     triangle faces (a flipped one shades black / lights from behind).
//!   - `facets`: a smooth surface cut into too few segments shows its
//!     polygons on the outline and in reflections. Measured as the
//!     sagitta (how far the flat facet sits inside the true curve) from
//!     the turn of the normals along each triangle edge.
//!   - `sharp_edges`: nothing made or grown has a 0-radius edge (sawn wood
//!     ~0.5 mm, moulded plastic and furniture 1-5 mm, drywall corners
//!     ~2 mm), and it is the rounded edge catching a thin highlight that
//!     reads as "real" in a picture. Found as creases (two faces meeting
//!     with split normals) of 45 degrees or more.
//!   - `fold_strips`: flat sheets standing in for a curved surface
//!     (curtain folds made of tilted boards): the normal jumps at every
//!     seam, so the cloth reads as a row of planks.
//! - **The material's normal map** (`crate::texgen`): the relief of the
//!   surface, compared with what real surfaces measure, at the size it is
//!   drawn (`tile_metres` / `texture_scale`):
//!   - `relief_slope`: RMS tilt of the normal, degrees.
//!   - `relief_size`: the size of the relief (the slope-weighted
//!     wavelength, millimetres): a painted wall's roller stipple is 1-4 mm,
//!     not 15 mm bumps.
//!   - `flat`: a large visible part with no material is a perfectly flat
//!     mirror-smooth plane; real surfaces are never that.
//!
//! The reference ranges in [`REAL_RELIEF`] are first estimates from
//! surface metrology and close-up photos (2026-12-02); tighten them when a
//! measured reference shows they are off. Run it with
//! `cargo run --release --bin normal-audit -- <settings.json | feature.json | dir>`.

use std::collections::HashMap;

use glam::{Quat, Vec3};
use serde::Serialize;

use crate::feature::{Feature, Part, Shape};
use crate::shapes::Mesh;
use crate::texgen::{self, Material};

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Severity {
    Warn,
    Fail,
}

#[derive(Debug, Clone, Serialize)]
pub struct Finding {
    pub severity: Severity,
    pub check: &'static str,
    pub feature: String,
    pub prop: String,
    /// Part index in the prop (`None`: the whole prop / a material).
    pub part: Option<usize>,
    /// Shape and material of the part.
    pub what: String,
    pub measured: String,
    pub expected: String,
    pub fix: String,
}

// ---------------------------------------------------------------- mesh ----

/// What one mesh's normals measure (lengths in metres, after `scale`).
#[derive(Debug, Clone, Default, PartialEq, Serialize)]
pub struct MeshStats {
    pub corners: usize,
    /// Not finite or not unit length.
    pub bad_normals: usize,
    /// Triangle corners whose normal points away from the triangle's front.
    pub flipped_corners: usize,
    /// Largest sagitta of a facet on a smooth surface (m).
    pub max_sagitta: f32,
    /// Largest normal turn along one smooth edge (degrees).
    pub max_turn: f32,
    /// Total length of creases of 45 degrees or more (m).
    pub sharp_length: f32,
    /// Sharpest crease (degrees between the two faces' normals).
    pub sharpest: f32,
}

const SHARP_DEG: f32 = 45.0;
const CREASE_DEG: f32 = 20.0;

fn angle_deg(a: Vec3, b: Vec3) -> f32 {
    a.dot(b).clamp(-1.0, 1.0).acos().to_degrees()
}

/// Measures the normals of `m` (positions scaled by `scale`).
pub fn mesh_stats(m: &Mesh, scale: f32) -> MeshStats {
    let mut s = MeshStats::default();
    let p = |i: u32| Vec3::from_array(m.pos[i as usize]) * scale;
    let n = |i: u32| Vec3::from_array(m.nrm[i as usize]);
    for v in &m.nrm {
        let v = Vec3::from_array(*v);
        if !v.is_finite() || (v.length() - 1.0).abs() > 1e-3 {
            s.bad_normals += 1;
        }
    }
    // Positional edge -> (normal at the lower key end, at the higher end).
    let key = |v: Vec3| [(v.x * 1e5).round() as i64, (v.y * 1e5).round() as i64, (v.z * 1e5).round() as i64];
    let mut edges: HashMap<([i64; 3], [i64; 3]), Vec<(Vec3, Vec3, f32)>> = HashMap::new();
    for t in m.idx.chunks_exact(3) {
        let (a, b, c) = (p(t[0]), p(t[1]), p(t[2]));
        let face = (b - a).cross(c - a);
        if face.length() < 1e-12 {
            continue;
        }
        let face = face.normalize();
        for &i in t {
            s.corners += 1;
            let ni = n(i);
            if ni.is_finite() && ni.dot(face) < -1e-3 {
                s.flipped_corners += 1;
            }
        }
        for (i, j) in [(t[0], t[1]), (t[1], t[2]), (t[2], t[0])] {
            let (pi, pj, ni, nj) = (p(i), p(j), n(i), n(j));
            let len = pi.distance(pj);
            // Smooth edge: the normals turn as on an arc of radius r. Only
            // the part of the edge along the turn counts (a long diagonal
            // across a cylinder's side bends only around it):
            // r = |dp . dn| / |dn|^2, sagitta = r (1 - cos(turn / 2)).
            let turn = angle_deg(ni, nj);
            let dn = nj - ni;
            if (0.05..CREASE_DEG * 3.0).contains(&turn) && dn.length_squared() > 1e-12 {
                let r = (pj - pi).dot(dn).abs() / dn.length_squared();
                let sag = r * (1.0 - (turn.to_radians() * 0.5).cos());
                s.max_sagitta = s.max_sagitta.max(sag);
                s.max_turn = s.max_turn.max(turn);
            }
            let (ki, kj) = (key(pi), key(pj));
            let entry = if ki <= kj { ((ki, kj), (ni, nj)) } else { ((kj, ki), (nj, ni)) };
            edges.entry(entry.0).or_default().push((entry.1.0, entry.1.1, len));
        }
    }
    for list in edges.values() {
        if list.len() < 2 {
            continue;
        }
        let (a0, b0, len) = list[0];
        let crease = list[1..].iter().map(|&(a1, b1, _)| angle_deg(a0, a1).max(angle_deg(b0, b1))).fold(0.0f32, f32::max);
        if crease >= SHARP_DEG {
            s.sharp_length += len;
            s.sharpest = s.sharpest.max(crease);
        }
    }
    s
}

// ------------------------------------------------------------- relief ----

/// What a material's normal map measures, per texel of the map.
#[derive(Debug, Clone, Copy, PartialEq, Serialize)]
pub struct Relief {
    /// RMS tilt of the normal (degrees).
    pub slope_deg: f32,
    /// Slope-weighted wavelength along u and v (texels).
    pub wave_u: f32,
    pub wave_v: f32,
}

/// Measures the normal map of `material` at `size` (what `texgen::generate`
/// encodes: central differences of the height times `bump`).
pub fn relief(material: Material, size: u32) -> Relief {
    let (h, bump) = texgen::height_field(material, size);
    let n = size as usize;
    let at = |x: usize, y: usize| h[(y % n) * n + (x % n)];
    let (mut tilt2, mut su2, mut sv2, mut cu2, mut cv2) = (0.0f64, 0.0f64, 0.0f64, 0.0f64, 0.0f64);
    for y in 0..n {
        for x in 0..n {
            let (l, r, d, u, c) = (at(x + n - 1, y), at(x + 1, y), at(x, y + n - 1), at(x, y + 1), at(x, y));
            let dx = ((r - l) * 0.5 * bump) as f64;
            let dy = ((u - d) * 0.5 * bump) as f64;
            let ddx = ((r - 2.0 * c + l) * bump) as f64;
            let ddy = ((u - 2.0 * c + d) * bump) as f64;
            tilt2 += (dx * dx + dy * dy).sqrt().atan().powi(2);
            su2 += dx * dx;
            sv2 += dy * dy;
            cu2 += ddx * ddx;
            cv2 += ddy * ddy;
        }
    }
    let count = (n * n) as f64;
    // h = A sin(kx): rms slope / rms curvature = 1 / k.
    let wave = |s2: f64, c2: f64| if c2 > 1e-20 { (std::f64::consts::TAU * (s2 / c2).sqrt()) as f32 } else { f32::INFINITY };
    Relief {
        slope_deg: ((tilt2 / count).sqrt() as f32).to_degrees(),
        wave_u: wave(su2, cu2),
        wave_v: wave(sv2, cv2),
    }
}

/// Real surfaces: (material, RMS normal tilt degrees lo..hi, relief size mm
/// lo..hi for the finer direction). First estimates, see the module docs.
pub const REAL_RELIEF: &[(Material, [f32; 2], [f32; 2], &str)] = &[
    (Material::Wood, [0.5, 4.0], [0.3, 3.0], "上漆木地板：毛孔、細刮痕"),
    (Material::WoodDark, [0.3, 3.0], [0.3, 3.0], "亮漆深木：漆面下的毛孔"),
    (Material::Lacquer, [0.2, 2.0], [1.0, 200.0], "亮光漆：漆下淡淡的木紋起伏"),
    (Material::Fabric, [8.0, 30.0], [0.4, 3.0], "平織布：紗線間距 0.3–1.5 mm"),
    (Material::Leather, [4.0, 20.0], [0.5, 4.0], "皮革：顆粒 0.5–2 mm"),
    (Material::MetalBrushed, [0.5, 5.0], [0.02, 1.0], "髮絲紋：橫跨紋路方向很細"),
    (Material::MetalPainted, [0.3, 3.0], [1.0, 8.0], "烤漆：橘皮紋 1–5 mm"),
    (Material::Concrete, [3.0, 15.0], [0.5, 8.0], "清水模：氣孔、砂粒"),
    (Material::Plaster, [1.5, 8.0], [0.5, 4.0], "滾筒漆牆：顆粒 1–3 mm，不是拉毛灰泥"),
    (Material::Marble, [0.0, 1.0], [0.0, 1e9], "拋光石材：幾乎平"),
    (Material::PlasticGlossy, [0.0, 1.5], [0.0, 1e9], "亮面塑膠：幾乎平"),
    (Material::Rubber, [2.0, 12.0], [0.2, 3.0], "橡膠：細顆粒"),
    (Material::GlassFrosted, [2.0, 15.0], [0.01, 0.5], "霧面玻璃：噴砂顆粒很細"),
    (Material::Carpet, [10.0, 40.0], [1.0, 8.0], "地毯：毛簇 1–5 mm"),
    (Material::Paper, [1.0, 8.0], [0.05, 1.0], "紙：纖維"),
    (Material::Chrome, [0.0, 0.5], [0.0, 1e9], "鍍鉻：鏡面"),
    (Material::Mirror, [0.0, 0.3], [0.0, 1e9], "鏡子：平"),
    (Material::GlassClear, [0.0, 0.5], [0.0, 1e9], "透明玻璃：平"),
    (Material::MetalPolished, [0.0, 1.5], [0.0, 1e9], "拋光金屬：幾乎平"),
    (Material::CeramicGlossy, [0.0, 1.5], [2.0, 50.0], "上釉陶瓷：釉下胚體的緩起伏"),
    (Material::Sheer, [8.0, 30.0], [0.2, 1.5], "薄紗：紗線 0.2–0.6 mm"),
];

/// How small a relief the map can draw: a wave needs a few texels.
const MIN_WAVE_TEXELS: f32 = 4.0;

pub fn real_relief(m: Material) -> Option<([f32; 2], [f32; 2], &'static str)> {
    REAL_RELIEF.iter().find(|r| r.0 == m).map(|r| (r.1, r.2, r.3))
}

// -------------------------------------------------------------- audit ----

/// Facets: sagitta above this fails at 2 m (m); above half of it warns.
/// Farther away it scales with the size of a pixel ([`pixel`]).
pub const MAX_SAGITTA: f32 = 0.002;
/// Parts at least this thick (m) must not have sharp edges.
pub const SHARP_MIN_THICKNESS: f32 = 0.01;
/// Sharp edges count up to this distance from the nearest camera (m):
/// a 2-3 mm bevel is still about half a pixel there.
pub const SHARP_MAX_DISTANCE: f32 = 8.0;
/// A visible plain part at least this big (m², largest face) is flagged.
pub const FLAT_MIN_AREA: f32 = 0.05;

/// Size of one pixel (m) at `distance` m: a 30 degree view, 1080 rows
/// (2 tan 15° / 1080), the window's cameras.
pub fn pixel(distance: f32) -> f32 {
    distance.max(1.0) * 0.000_496
}

/// Where the props are looked at from: camera eyes (the fixed camera and
/// the saved views) and where the characters stand (for props attached to
/// them). Empty: every part counts as 2 m from the camera.
#[derive(Debug, Clone, Default)]
pub struct View {
    pub eyes: Vec<Vec3>,
    /// (position, yaw degrees) per character row.
    pub characters: Vec<(Vec3, f32)>,
}

impl View {
    /// From a `GET /api/window/settings` dump (`camera`, `characters`).
    pub fn from_settings(v: &serde_json::Value) -> View {
        let v3 = |a: &serde_json::Value| -> Option<Vec3> {
            let a = a.as_array()?;
            Some(Vec3::new(a.first()?.as_f64()? as f32, a.get(1)?.as_f64()? as f32, a.get(2)?.as_f64()? as f32))
        };
        let mut eyes = Vec::new();
        let cam = &v["camera"];
        if let Some(e) = v3(&cam["fixed"]["eye"]) {
            eyes.push(e);
        }
        if let Some(views) = cam["views"].as_object() {
            eyes.extend(views.values().filter_map(|w| v3(&w["eye"])));
        }
        let characters = v["characters"]
            .as_array()
            .map(|cs| {
                cs.iter()
                    .map(|c| {
                        let p = &c["placement"];
                        let f = |k: &str| p[k].as_f64().unwrap_or(0.0) as f32;
                        (Vec3::new(f("x"), f("height"), f("z")), f("yaw"))
                    })
                    .collect()
            })
            .unwrap_or_default();
        View { eyes, characters }
    }

    /// Distance from the nearest eye (2 m when there are none).
    pub fn distance(&self, p: Vec3) -> f32 {
        self.eyes.iter().map(|e| e.distance(p)).fold(None, |a: Option<f32>, d| Some(a.map_or(d, |a| a.min(d)))).unwrap_or(2.0)
    }
}

#[derive(Debug, Default, Serialize)]
pub struct Report {
    pub features: usize,
    pub parts: usize,
    pub findings: Vec<Finding>,
    /// (material, texture_scale, parts) measured.
    pub materials: Vec<MaterialRow>,
}

#[derive(Debug, Clone, Serialize)]
pub struct MaterialRow {
    pub material: String,
    pub texture_scale: f32,
    pub parts: usize,
    pub slope_deg: f32,
    pub wave_mm: f32,
    pub wave_long_mm: f32,
    pub texel_mm: f32,
    pub real_slope: [f32; 2],
    pub real_wave_mm: [f32; 2],
    /// Nearest of its parts to a camera (m).
    pub nearest_m: f32,
    pub features: Vec<String>,
    pub ok: bool,
    /// Band-by-band comparison with real references (none: no reference
    /// yet, only the provisional ranges above apply).
    pub real: Option<crate::normal_ref::Comparison>,
}

impl Report {
    pub fn count(&self, sev: Severity) -> usize {
        self.findings.iter().filter(|f| f.severity == sev).count()
    }
    pub fn passed(&self) -> bool {
        self.count(Severity::Fail) == 0
    }
}

fn shape_name(s: Shape) -> String {
    serde_json::to_value(s).ok().and_then(|v| v.as_str().map(str::to_owned)).unwrap_or_else(|| format!("{s:?}"))
}

fn what(part: &Part) -> String {
    format!("{} / {}", shape_name(part.shape), part.material.id())
}

/// Oriented box of a part in prop space.
struct Obb {
    c: Vec3,
    axes: [Vec3; 3],
    half: Vec3,
}

fn obb(part: &Part, scale: f32) -> Obb {
    let q: Quat = crate::feature::euler_quat(Vec3::from_array(part.rot));
    Obb {
        c: Vec3::from_array(part.pos) * scale,
        axes: [q * Vec3::X, q * Vec3::Y, q * Vec3::Z],
        half: Vec3::from_array(part.size) * 0.5 * scale,
    }
}

/// Separating-axis test, with `pad` metres of slack.
fn obb_touch(a: &Obb, b: &Obb, pad: f32) -> bool {
    let t = b.c - a.c;
    let mut axes: Vec<Vec3> = a.axes.iter().chain(b.axes.iter()).copied().collect();
    for i in 0..3 {
        for j in 0..3 {
            let c = a.axes[i].cross(b.axes[j]);
            if c.length_squared() > 1e-8 {
                axes.push(c.normalize());
            }
        }
    }
    axes.iter().all(|&l| {
        let ra: f32 = (0..3).map(|i| a.half[i] * a.axes[i].dot(l).abs()).sum();
        let rb: f32 = (0..3).map(|i| b.half[i] * b.axes[i].dot(l).abs()).sum();
        t.dot(l).abs() <= ra + rb + pad
    })
}

/// A thin flat board: (its face normal in prop space).
fn sheet_normal(part: &Part, scale: f32) -> Option<Vec3> {
    if !matches!(part.shape, Shape::Box | Shape::RoundedBox) {
        return None;
    }
    let s = part.size;
    let mut order = [0usize, 1, 2];
    order.sort_by(|&a, &b| s[a].total_cmp(&s[b]));
    let (thin, mid) = (s[order[0]] * scale, s[order[1]] * scale);
    if thin > 0.02 || thin * 10.0 > mid {
        return None;
    }
    let o = obb(part, scale);
    Some(o.axes[order[0]])
}

/// Per (material, texture_scale): parts, nearest distance, features.
#[derive(Default)]
struct Use {
    parts: usize,
    nearest: f32,
    features: Vec<String>,
}

pub fn audit(features: &[Feature], view: &View) -> Report {
    audit_with(features, view, &crate::normal_ref::References::default())
}

/// [`audit`], also grading every material against real references
/// (`features/normal-references.json`, see [`crate::normal_ref`]).
pub fn audit_with(features: &[Feature], view: &View, refs: &crate::normal_ref::References) -> Report {
    let mut report = Report { features: features.len(), ..Default::default() };
    let mut used: HashMap<(Material, u32), Use> = HashMap::new();
    for f in features {
        let params = f.values(None);
        for prop in &f.props {
            let scale = prop.scale.get(&params).abs().max(1e-6);
            // Prop frame in the world (a character's props: where it stands).
            let (base, base_yaw) = match &prop.attach {
                crate::feature::Attach::World => (Vec3::ZERO, 0.0),
                crate::feature::Attach::Character { row } | crate::feature::Attach::Bone { row, .. } => {
                    view.characters.get(*row).copied().unwrap_or((Vec3::ZERO, 0.0))
                }
            };
            let offset = Vec3::new(prop.offset[0].get(&params), prop.offset[1].get(&params), prop.offset[2].get(&params));
            let turn = Quat::from_rotation_y((base_yaw + prop.yaw.get(&params)).to_radians());
            let world = |local: Vec3| base + Quat::from_rotation_y(base_yaw.to_radians()) * offset + turn * (local * scale);
            let parts: Vec<&Part> = prop.parts.iter().collect();
            let expanded = crate::prefab::expand_parts(&parts);
            // Prefab slots expand to several parts; keep the source index.
            let mut source = Vec::with_capacity(expanded.len());
            for (i, part) in prop.parts.iter().enumerate() {
                let k = if part.shape == Shape::Prefab { crate::prefab::expand_parts(&[part]).len() } else { 1 };
                source.extend(std::iter::repeat_n(i, k));
            }
            let mut sheets: Vec<(usize, Vec3, Obb)> = Vec::new();
            for (k, (part, pre)) in expanded.iter().enumerate() {
                let idx = source.get(k).copied().unwrap_or(k);
                if part.shape == Shape::Model {
                    continue;
                }
                report.parts += 1;
                let finding = |severity, check, measured: String, expected: &str, fix: &str| Finding {
                    severity,
                    check,
                    feature: f.id.clone(),
                    prop: prop.id.clone(),
                    part: Some(idx),
                    what: what(part),
                    measured,
                    expected: expected.to_owned(),
                    fix: fix.to_owned(),
                };
                let half = Vec3::from_array(part.size) * 0.5;
                let built;
                let mesh = match pre {
                    Some(m) => m,
                    None => {
                        built = crate::shapes::build(part.shape, half, &part.geom);
                        &built
                    }
                };
                let st = mesh_stats(mesh, scale);
                if st.bad_normals > 0 || st.flipped_corners > 0 {
                    report.findings.push(finding(
                        Severity::Fail,
                        "normals",
                        format!("{} 個壞法線、{} 個三角形角的法線朝背面（共 {} 角）", st.bad_normals, st.flipped_corners, st.corners),
                        "0：法線單位長、跟三角形同一面",
                        "形狀程式的法線或繞向錯了（shapes.rs／prefab.rs）",
                    ));
                }
                if !part.camera {
                    continue;
                }
                // Size from the mesh (a prefab slot is smaller than its box).
                let (lo, hi) = mesh.pos.iter().fold((Vec3::MAX, Vec3::MIN), |(lo, hi), p| (lo.min(Vec3::from_array(*p)), hi.max(Vec3::from_array(*p))));
                let mut dims = ((hi - lo).max(Vec3::ZERO) * scale).to_array();
                dims.sort_by(f32::total_cmp);
                let rot = crate::feature::euler_quat(Vec3::from_array(part.rot));
                let distance = view.distance(world(Vec3::from_array(part.pos) + rot * ((lo + hi) * 0.5)));
                let max_sag = MAX_SAGITTA.max(2.0 * pixel(distance));
                if st.max_sagitta > max_sag * 0.5 {
                    let sev = if st.max_sagitta > max_sag { Severity::Fail } else { Severity::Warn };
                    report.findings.push(finding(
                        sev,
                        "facets",
                        format!("多邊形邊離真正曲面 {:.1} mm（相鄰法線轉 {:.1}°；離鏡頭 {distance:.1} m）", st.max_sagitta * 1000.0, st.max_turn),
                        &format!("≤ {:.1} mm，或那個距離的 2 個像素（1080p、30° 視角）", MAX_SAGITTA * 1000.0),
                        "加 `segments`（最多 64），或把大的曲面拆小",
                    ));
                }
                if st.sharp_length > 0.0 && distance <= SHARP_MAX_DISTANCE {
                    let sev = if dims[0] >= SHARP_MIN_THICKNESS { Severity::Fail } else { Severity::Warn };
                    report.findings.push(finding(
                        sev,
                        "sharp_edges",
                        format!("{:.2} m 的 0 半徑邊（最尖 {:.0}°）", st.sharp_length, st.sharpest),
                        "真實物件的邊都有圓角：木作 ≥0.5 mm、家具／塑膠 1–5 mm",
                        "`box` 換 `rounded_box` 加 `radius`（0.002–0.005）；圓柱類要等 shapes.rs 支援倒角",
                    ));
                }
                if let Some(nrm) = sheet_normal(part, scale) {
                    sheets.push((idx, nrm, obb(part, scale)));
                }
                if part.material == Material::Plain && part.emissive.is_none() && part.screen.is_none() && dims[1] * dims[2] >= FLAT_MIN_AREA {
                    report.findings.push(finding(
                        Severity::Warn,
                        "flat",
                        format!("{:.2} m² 的面完全平滑（沒有 material）", dims[1] * dims[2]),
                        "真實表面都有細微起伏",
                        "加上對的 `material`",
                    ));
                }
                if part.material != Material::Plain {
                    let u = used.entry((part.material, part.texture_scale.to_bits())).or_insert(Use { nearest: f32::MAX, ..Default::default() });
                    u.parts += 1;
                    u.nearest = u.nearest.min(distance);
                    if !u.features.contains(&f.id) {
                        u.features.push(f.id.clone());
                    }
                }
            }
            // Boards standing in for a curve: neighbours tilted a little.
            let mut seams = 0;
            let mut worst = 0.0f32;
            let mut first = None;
            for i in 0..sheets.len() {
                for j in i + 1..sheets.len() {
                    let tilt = angle_deg(sheets[i].1, sheets[j].1).min(angle_deg(sheets[i].1, -sheets[j].1));
                    if (2.0..60.0).contains(&tilt) && obb_touch(&sheets[i].2, &sheets[j].2, 0.003) {
                        seams += 1;
                        worst = worst.max(tilt);
                        first.get_or_insert(sheets[i].0);
                    }
                }
            }
            // (One or two tilted neighbours are a book cover, a hinge; a
            // row of them is a surface faked with strips.)
            if seams >= 3 {
                report.findings.push(Finding {
                    severity: Severity::Fail,
                    check: "fold_strips",
                    feature: f.id.clone(),
                    prop: prop.id.clone(),
                    part: first,
                    what: "平板拼的曲面".into(),
                    measured: format!("{seams} 條接縫，法線在接縫跳 {worst:.0}°"),
                    expected: "布褶、彎板的法線是連續轉的，看不到接縫".into(),
                    fix: "改成一片有波浪截面的網格（需要 shapes.rs 的布褶形狀），或至少讓接縫處法線平滑".into(),
                });
            }
        }
    }
    // Materials: measure each map once, judge it at every scale used.
    let mut measured: HashMap<Material, Relief> = HashMap::new();
    let mut spectra: HashMap<Material, Vec<[f32; 2]>> = HashMap::new();
    let mut keys: Vec<_> = used.into_iter().collect();
    keys.sort_by(|a, b| (a.0.0.id(), f32::from_bits(a.0.1)).partial_cmp(&(b.0.0.id(), f32::from_bits(b.0.1))).unwrap());
    for ((m, bits), u) in keys {
        let parts = u.parts;
        let scale = f32::from_bits(bits).max(1e-3);
        let Some((slope, wave, about)) = real_relief(m) else { continue };
        let r = *measured.entry(m).or_insert_with(|| relief(m, m.texture_size()));
        let texel_mm = m.tile_metres() / scale / m.texture_size() as f32 * 1000.0;
        let (fine, long) = (r.wave_u.min(r.wave_v) * texel_mm, r.wave_u.max(r.wave_v) * texel_mm);
        // Finer than the map can draw (at the material's own size; a
        // `texture_scale` below 1 that blows the relief up is not excused)
        // or than three pixels from the nearest camera: let it pass.
        let texel1_mm = m.tile_metres() / m.texture_size() as f32 * 1000.0;
        let wave_hi = wave[1].max(MIN_WAVE_TEXELS * texel1_mm).max(3.0 * pixel(u.nearest) * 1000.0);
        let slope_ok = (slope[0]..=slope[1]).contains(&r.slope_deg);
        let wave_ok = r.slope_deg < 0.2 || (wave[0]..=wave_hi).contains(&fine);
        let row = MaterialRow {
            material: m.id().into(),
            texture_scale: scale,
            parts,
            slope_deg: r.slope_deg,
            wave_mm: fine,
            wave_long_mm: long,
            texel_mm,
            real_slope: slope,
            real_wave_mm: [wave[0], wave_hi],
            nearest_m: u.nearest,
            features: u.features.clone(),
            ok: slope_ok && wave_ok,
            real: None,
        };
        let mut row = row;
        let real_refs = refs.for_material(m.id());
        if !real_refs.is_empty() {
            let spec = spectra.entry(m).or_insert_with(|| crate::normal_ref::material_spectrum(m, m.texture_size()).1);
            let ours = crate::normal_ref::drawn_bands(spec, scale);
            // A band is visible when its wavelength is at least 2 pixels.
            row.real = crate::normal_ref::compare(&ours, &real_refs, 2.0 * pixel(u.nearest) * 1000.0, m.tile_metres() * 1000.0 / scale / 2.0);
        }
        // The ranges in REAL_RELIEF have no measured source yet: warnings.
        // Failing is left to the comparison with real references below.
        let base = |check, measured: String, expected: String, fix: &str| Finding {
            severity: Severity::Warn,
            check,
            feature: u.features.join(", "),
            prop: format!("{parts} 個零件、最近 {:.1} m", u.nearest),
            part: None,
            what: format!("material {} ×{}", m.id(), scale),
            measured,
            expected,
            fix: fix.to_owned(),
        };
        if !slope_ok {
            let fix = if r.slope_deg > slope[1] { "凹凸太深：調小 texgen.rs 的 `bump`" } else { "凹凸太淺：調大 `bump`" };
            report.findings.push(base(
                "relief_slope",
                format!("法線平均傾斜 {:.1}°", r.slope_deg),
                format!("{:.1}–{:.1}°（{about}；暫定範圍，沒有量測出處）", slope[0], slope[1]),
                fix,
            ));
        }
        if !wave_ok {
            let fix = if fine > wave_hi {
                "花紋太粗：texgen.rs 加密這個材質的細節（格數），或縮小 `tile_metres`"
            } else {
                "花紋比真實的還細：降低細節頻率"
            };
            report.findings.push(base(
                "relief_size",
                format!("凹凸大小 {fine:.1} mm（另一方向 {long:.1} mm；一個 texel {texel_mm:.2} mm）"),
                format!("{:.2}–{:.1} mm（{about}；暫定範圍，沒有量測出處）", wave[0], wave_hi),
                fix,
            ));
        }
        if let Some(c) = &row.real {
            if c.grade != crate::normal_ref::Grade::Excellent {
                let worst = c.bands.iter().max_by(|a, b| a.off.total_cmp(&b.off)).unwrap();
                let list: Vec<String> = c
                    .bands
                    .iter()
                    .filter(|b| b.off > 1.0 + 1e-4)
                    .map(|b| format!("{} mm：{:.2}°（真實 {:.2}–{:.2}°）", b.mm, b.ours_deg, b.real_deg[0], b.real_deg[1]))
                    .collect();
                let fix = if worst.ours_deg > worst.real_deg[1] {
                    "這個尺寸的凹凸太強：texgen.rs 降低這個尺寸那層花紋的高度"
                } else {
                    "這個尺寸缺細節：texgen.rs 在這個尺寸補一層花紋（或提高貼圖解析度）"
                };
                report.findings.push(Finding {
                    severity: if c.grade == crate::normal_ref::Grade::Fail { Severity::Fail } else { Severity::Warn },
                    check: "real_scan",
                    feature: u.features.join(", "),
                    prop: format!("{parts} 個零件、最近 {:.1} m", u.nearest),
                    part: None,
                    what: format!("material {} ×{}：{}", m.id(), scale, c.grade.zh()),
                    measured: list.join("；"),
                    expected: format!("每個看得到的尺寸（{:.2}–{:.0} mm；更大的靠形狀）都在真實範圍內＝優秀；參考：{}", c.invisible_below_mm, c.repeat_above_mm, c.references.join("、")),
                    fix: fix.to_owned(),
                });
            }
        }
        report.materials.push(row);
    }
    report.findings.sort_by(|a, b| b.severity.cmp(&a.severity).then(a.check.cmp(b.check)).then(a.feature.cmp(&b.feature)));
    report
}

impl Report {
    /// Readable summary (Markdown, zh-TW): totals per check, the material
    /// table, and up to `per_check` examples of each check.
    pub fn to_markdown(&self, per_check: usize) -> String {
        use std::fmt::Write;
        let mut s = String::new();
        let verdict = if self.passed() { "通過" } else { "不通過" };
        let _ = writeln!(s, "# 法線驗證報告：{verdict}\n");
        let _ = writeln!(s, "{} 個功能包、{} 個零件；不通過 {}、警告 {}。\n", self.features, self.parts, self.count(Severity::Fail), self.count(Severity::Warn));
        let checks = ["normals", "facets", "sharp_edges", "fold_strips", "real_scan", "relief_slope", "relief_size", "flat"];
        let _ = writeln!(s, "| 檢查 | 不通過 | 警告 | 涉及功能包 |\n|---|---|---|---|");
        for c in checks {
            let list: Vec<&Finding> = self.findings.iter().filter(|f| f.check == c).collect();
            let mut feats: Vec<&str> = list.iter().map(|f| f.feature.as_str()).collect();
            feats.sort();
            feats.dedup();
            let fails = list.iter().filter(|f| f.severity == Severity::Fail).count();
            let _ = writeln!(s, "| `{c}` | {fails} | {} | {} |", list.len() - fails, if c.starts_with("relief") || c == "real_scan" { "—".into() } else { feats.len().to_string() });
        }
        let _ = writeln!(s, "\n## 材質法線貼圖（照實際貼的大小量）\n");
        let _ = writeln!(s, "| 材質 | ×scale | 零件 | 傾斜 ° | 真實 ° | 凹凸大小 mm | 真實 mm | texel mm | |\n|---|---|---|---|---|---|---|---|---|");
        for r in &self.materials {
            let hi = |v: f32| if v > 1e6 { "∞".to_string() } else { format!("{v:.1}") };
            let _ = writeln!(
                s,
                "| {} | {} | {} | {:.1} | {:.1}–{:.1} | {:.1}（{:.1}） | {:.2}–{} | {:.2} | {} |",
                r.material,
                r.texture_scale,
                r.parts,
                r.slope_deg,
                r.real_slope[0],
                r.real_slope[1],
                r.wave_mm,
                r.wave_long_mm,
                r.real_wave_mm[0],
                hi(r.real_wave_mm[1]),
                r.texel_mm,
                if r.ok { "✓" } else { "✗" }
            );
        }
        let graded: Vec<&MaterialRow> = self.materials.iter().filter(|r| r.real.is_some()).collect();
        let _ = writeln!(s, "
## 對照真實參考（優秀圖資的判定）
");
        if graded.is_empty() {
            let _ = writeln!(s, "沒有任何材質有真實參考（`features/normal-references.json`），只能用上表的暫定範圍。");
        } else {
            let _ = writeln!(s, "每個尺寸（波長 mm）的法線傾斜，跟真實掃描／文獻比。數字是 我們 / 真實範圍（°），✗ 是超出範圍。
");
            let mut head = "| 材質 | ×scale | 判定 |".to_string();
            let mut sep = "|---|---|---|".to_string();
            for b in crate::normal_ref::BANDS_MM {
                head += &format!(" {b} mm |");
                sep += "---|";
            }
            let _ = writeln!(s, "{head} 參考 |
{sep}---|");
            for r in graded {
                let c = r.real.as_ref().unwrap();
                let mut line = format!("| {} | {} | **{}** |", r.material, r.texture_scale, c.grade.zh());
                for b in crate::normal_ref::BANDS_MM {
                    match c.bands.iter().find(|x| x.mm == b) {
                        Some(x) => line += &format!(" {:.2} / {:.2}–{:.2}{} |", x.ours_deg, x.real_deg[0], x.real_deg[1], if x.off > 1.0 + 1e-4 { " ✗" } else { "" }),
                        None => line += " · |",
                    }
                }
                let _ = writeln!(s, "{line} {} |", c.references.join("、"));
            }
            let mut none: Vec<&str> = self.materials.iter().filter(|r| r.real.is_none()).map(|r| r.material.as_str()).collect();
            none.sort();
            none.dedup();
            if !none.is_empty() {
                let _ = writeln!(s, "
還沒有真實參考（只用暫定範圍、不判優秀）：{}", none.join("、"));
            }
        }
        for c in checks {
            let list: Vec<&Finding> = self.findings.iter().filter(|f| f.check == c).collect();
            if list.is_empty() {
                continue;
            }
            let _ = writeln!(s, "\n## `{c}`（{} 筆）\n", list.len());
            let _ = writeln!(s, "要的：{}  \n怎麼修：{}\n", list[0].expected, list[0].fix);
            // Per feature: how many, then the worst examples.
            let mut by: Vec<(&str, usize)> = Vec::new();
            for f in &list {
                match by.iter_mut().find(|b| b.0 == f.feature) {
                    Some(b) => b.1 += 1,
                    None => by.push((&f.feature, 1)),
                }
            }
            by.sort_by(|a, b| b.1.cmp(&a.1));
            if !c.starts_with("relief") {
                let _ = writeln!(s, "{}\n", by.iter().map(|(f, n)| format!("`{f}` {n}")).collect::<Vec<_>>().join("、"));
            }
            for f in list.iter().take(per_check) {
                let part = f.part.map(|p| format!(" 零件 {p}")).unwrap_or_default();
                let sev = if f.severity == Severity::Fail { "✗" } else { "△" };
                let _ = writeln!(s, "- {sev} `{}` {}{part}（{}）：{}", f.feature, f.prop, f.what, f.measured);
            }
            if list.len() > per_check {
                let _ = writeln!(s, "- …還有 {} 筆（完整清單在 JSON）", list.len() - per_check);
            }
        }
        s
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::shapes::{ShapeOpts, build};

    fn opts(radius: Option<f32>, segments: Option<u32>) -> ShapeOpts {
        ShapeOpts { radius, segments, ..Default::default() }
    }

    #[test]
    fn shapes_have_sound_normals() {
        for shape in [Shape::Box, Shape::Cylinder, Shape::Sphere, Shape::RoundedBox, Shape::Capsule, Shape::Cone, Shape::Torus, Shape::Wedge, Shape::HalfSphere, Shape::Tube] {
            let m = build(shape, Vec3::new(0.2, 0.3, 0.25), &opts(Some(0.03), None));
            let s = mesh_stats(&m, 1.0);
            assert_eq!(s.bad_normals, 0, "{shape:?}");
            assert_eq!(s.flipped_corners, 0, "{shape:?}");
        }
    }

    #[test]
    fn flipped_normals_are_caught() {
        let mut m = build(Shape::Sphere, Vec3::splat(0.1), &opts(None, None));
        for n in m.nrm.iter_mut().take(10) {
            *n = [-n[0], -n[1], -n[2]];
        }
        assert!(mesh_stats(&m, 1.0).flipped_corners > 0);
    }

    #[test]
    fn coarse_spheres_show_facets_and_fine_ones_do_not() {
        let coarse = mesh_stats(&build(Shape::Sphere, Vec3::splat(0.5), &opts(None, Some(8))), 1.0);
        let fine = mesh_stats(&build(Shape::Sphere, Vec3::splat(0.05), &opts(None, Some(48))), 1.0);
        assert!(coarse.max_sagitta > MAX_SAGITTA, "{coarse:?}");
        assert!(fine.max_sagitta < MAX_SAGITTA * 0.5, "{fine:?}");
        // A circle of radius r in k segments: r (1 - cos(pi / k)); the
        // quads' diagonals cut deeper than the ring edges, up to twice.
        let expect = 0.5 * (1.0 - (std::f32::consts::PI / 8.0).cos());
        assert!(coarse.max_sagitta >= expect * 0.95 && coarse.max_sagitta < expect * 2.0, "{} vs {expect}", coarse.max_sagitta);
    }

    #[test]
    fn boxes_are_sharp_and_rounded_boxes_are_not() {
        let b = mesh_stats(&build(Shape::Box, Vec3::new(0.5, 0.25, 0.1), &opts(None, None)), 1.0);
        // 12 edges: 4 x (1 + 0.5 + 0.2).
        assert!((b.sharp_length - 6.8).abs() < 1e-3, "{b:?}");
        let r = mesh_stats(&build(Shape::RoundedBox, Vec3::new(0.5, 0.25, 0.1), &opts(Some(0.004), None)), 1.0);
        assert_eq!(r.sharp_length, 0.0, "{r:?}");
    }

    #[test]
    fn tilted_boards_side_by_side_are_fold_strips() {
        let board = |x: f32, yaw: f32| -> Part {
            serde_json::from_value(serde_json::json!({"shape": "box", "size": [0.12, 2.0, 0.008], "pos": [x, 1.0, 0.0], "rot": [0.0, yaw, 0.0]})).unwrap()
        };
        let (a, b, far) = (board(0.0, 12.0), board(0.115, -12.0), board(1.0, -12.0));
        let (na, nb) = (sheet_normal(&a, 1.0).unwrap(), sheet_normal(&b, 1.0).unwrap());
        assert!((angle_deg(na, nb) - 24.0).abs() < 0.1);
        assert!(obb_touch(&obb(&a, 1.0), &obb(&b, 1.0), 0.003));
        assert!(!obb_touch(&obb(&a, 1.0), &obb(&far, 1.0), 0.003));
    }

    #[test]
    fn relief_wavelength_of_a_sine_is_its_period() {
        // Check the slope / curvature ratio on a known wave directly.
        let n = 256usize;
        let period = 16.0f32;
        let h: Vec<f32> = (0..n * n).map(|i| 0.5 + 0.5 * (std::f32::consts::TAU * (i % n) as f32 / period).sin()).collect();
        let (mut s2, mut c2) = (0.0f64, 0.0f64);
        for y in 0..n {
            for x in 0..n {
                let at = |x: usize| h[y * n + x % n];
                let (l, c, r) = (at(x + n - 1), at(x), at(x + 1));
                s2 += (((r - l) * 0.5) as f64).powi(2);
                c2 += ((r - 2.0 * c + l) as f64).powi(2);
            }
        }
        let wave = std::f64::consts::TAU * (s2 / c2).sqrt();
        assert!((wave as f32 - period).abs() < 1.0, "{wave}");
    }
}
