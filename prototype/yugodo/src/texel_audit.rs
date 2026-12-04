//! Texel density audit: are the textures of AI-made props sharp enough
//! where the cameras see them, and about equally sharp everywhere?
//!
//! Texel density is how many texture pixels (texels) cover a metre of
//! surface (texels/m, a property of the prop) and, from a camera, how many
//! texels fall on one screen pixel (texels/px, what the picture shows).
//! The `texel_density` debug view paints the second live; this audit works
//! both out from the feature packs alone, so an AI can check its props
//! before anyone looks at them:
//!
//! - **World density** of every textured part: the material's map size
//!   ([`crate::texgen::Material::texture_size`]) × `texture_scale` ÷
//!   `tile_metres` ÷ the prop's `scale`. All materials should sit near
//!   [`TARGET_TEXELS_PER_METRE`]: the spread (area-weighted standard
//!   deviation of log2 density) says how uneven the room is, in octaves.
//! - **On screen**, for each camera given (the fixed camera and the view
//!   bookmarks of a `GET /api/window/settings` dump): the parts in view
//!   and not hidden behind other parts: every face of a part's box is cut
//!   into cells (at most 0.3 m), and a cell counts when it faces the eye,
//!   is in the view cone and a ray from the eye reaches it past the other
//!   parts' boxes. texels/px = world density ÷ pixels per metre at the
//!   cell (viewport height / (2 d tan(fov / 2))). That is the density
//!   facing the camera; a surface seen at an angle is sampled along its
//!   short axis by the 8x anisotropic filter, which keeps about the same
//!   figure, so the frontal one is what decides sharpness. Each cell
//!   weighs by its share of the screen (area × cos / distance²).
//!   - under [`BLURRY`] texels/px the texture is magnified and blurs;
//!   - [`BLURRY`]..[`SOFT`] slightly soft;
//!   - over [`OVER`] the GPU reads a smaller mip: no harm to the picture,
//!     only memory, and the procedural maps are shared by every part of a
//!     material, so it is reported but never fails.
//!
//! It passes when no camera shows more than [`MAX_BLURRY_SHARE`] of its
//! textured screen blurry and no material's own map is under
//! [`MIN_TEXELS_PER_METRE`]. Models (`shape: model`) and characters bring
//! their own textures and are not measured here (the debug view shows
//! them). Run it with
//! `cargo run --release --bin texel-audit -- <settings.json | feature.json | dir> [--height <px>]`.

use glam::{Mat4, Quat, Vec3};
use serde::Serialize;

use crate::feature::{Feature, Part, Shape};
use crate::texgen::Material;

/// Texels per metre a material should have on its surface: about one
/// texel per screen pixel for a surface 3 m away with the window's 30°
/// lens on a 1080-1800 px tall picture (~650-1100 px/m there).
pub const TARGET_TEXELS_PER_METRE: f32 = 1024.0;
/// The least a material's own map may have (`texture_size` doubles the
/// map until it gets this much).
pub const MIN_TEXELS_PER_METRE: f32 = 768.0;
/// Texels per pixel under which a texture is magnified and blurs.
pub const BLURRY: f32 = 0.5;
/// Under this, slightly soft.
pub const SOFT: f32 = 0.85;
/// Over this, the picture uses a smaller mip (memory only).
pub const OVER: f32 = 4.0;
/// Share of a camera's textured screen that may be blurry.
pub const MAX_BLURRY_SHARE: f32 = 0.05;

/// Words for a texels-per-pixel figure (the debug view's number under the
/// mouse and the report).
pub fn verdict(texels_per_px: f32, zh: bool) -> String {
    let (z, e) = if texels_per_px < BLURRY {
        ("太糊（貼圖被放大）", "blurry (texture magnified)")
    } else if texels_per_px < SOFT {
        ("略軟", "a bit soft")
    } else if texels_per_px <= OVER {
        ("剛好", "right")
    } else {
        ("過密（只多用記憶體）", "over-dense (memory only)")
    };
    if zh { z.to_owned() } else { e.to_owned() }
}

/// A camera: eye, target (metres, world) and vertical field of view.
#[derive(Debug, Clone, Serialize)]
pub struct Camera {
    pub name: String,
    pub eye: [f32; 3],
    pub target: [f32; 3],
    pub fov_deg: f32,
}

/// The fixed camera and the view bookmarks of a settings dump
/// (`camera.fixed`, `camera.views`).
pub fn cameras_from_settings(value: &serde_json::Value) -> Vec<Camera> {
    let mut out = Vec::new();
    let mut push = |name: &str, v: &serde_json::Value| {
        let vec3 = |k: &str| -> Option<[f32; 3]> {
            let a = v.get(k)?.as_array()?;
            Some([a.first()?.as_f64()? as f32, a.get(1)?.as_f64()? as f32, a.get(2)?.as_f64()? as f32])
        };
        if let (Some(eye), Some(target)) = (vec3("eye"), vec3("target")) {
            let fov_deg = v.get("fov").and_then(|f| f.as_f64()).unwrap_or(30.0) as f32;
            out.push(Camera { name: name.to_owned(), eye, target, fov_deg });
        }
    };
    let Some(cam) = value.get("camera") else { return out };
    if let Some(fixed) = cam.get("fixed") {
        push("fixed", fixed);
    }
    if let Some(views) = cam.get("views").and_then(|v| v.as_object()) {
        for (name, v) in views {
            push(name, v);
        }
    }
    out
}

/// One textured part as placed in the world.
#[derive(Debug, Clone, Serialize)]
pub struct Sample {
    pub feature: String,
    pub prop: String,
    pub part: usize,
    pub material: Material,
    pub texture_scale: f32,
    /// Texels per metre on its surface.
    pub density: f32,
    /// Surface area (m², its box's).
    pub area: f32,
    #[serde(skip)]
    centre: Vec3,
    #[serde(skip)]
    rot: Quat,
    #[serde(skip)]
    half: Vec3,
    #[serde(skip)]
    occluder: bool,
}

impl Sample {
    /// Distance along the ray (`dir` unit) where it enters the box, if it
    /// does before `max`.
    fn hit(&self, origin: Vec3, dir: Vec3, max: f32) -> Option<f32> {
        let inv = self.rot.inverse();
        let o = inv * (origin - self.centre);
        let d = inv * dir;
        let (mut t0, mut t1) = (0.0f32, max);
        for k in 0..3 {
            if d[k].abs() < 1e-9 {
                if o[k].abs() > self.half[k] {
                    return None;
                }
                continue;
            }
            let a = (-self.half[k] - o[k]) / d[k];
            let b = (self.half[k] - o[k]) / d[k];
            t0 = t0.max(a.min(b));
            t1 = t1.min(a.max(b));
            if t0 > t1 {
                return None;
            }
        }
        Some(t0)
    }
}

/// Every placed part of the features (models left out), textured or not:
/// the textured ones are measured, the opaque ones also hide what is behind.
pub fn samples(features: &[Feature]) -> Vec<Sample> {
    let mut out = Vec::new();
    for f in features {
        let params = f.values(None);
        for prop in &f.props {
            let scale = prop.scale.get(&params).abs().max(1e-6);
            let parts: Vec<&Part> = prop.parts.iter().collect();
            let expanded = crate::prefab::expand_parts(&parts);
            let mut source = Vec::with_capacity(expanded.len());
            for (i, part) in prop.parts.iter().enumerate() {
                let k = if part.shape == Shape::Prefab { crate::prefab::expand_parts(&[part]).len() } else { 1 };
                source.extend(std::iter::repeat_n(i, k));
            }
            for (k, (part, _)) in expanded.iter().enumerate() {
                if part.shape == Shape::Model || !part.camera {
                    continue;
                }
                let matrix: Mat4 = crate::feature::group_matrix(prop, &part.group, &params, None, |_| None)
                    * Mat4::from_rotation_translation(crate::feature::euler_quat(Vec3::from_array(part.rot)), Vec3::from_array(part.pos));
                let (s, rot, centre) = matrix.to_scale_rotation_translation();
                let half = (Vec3::from_array(part.size) * 0.5 * s).abs();
                let d = half * 2.0;
                let area = 2.0 * (d.x * d.y + d.y * d.z + d.x * d.z);
                let density = if part.material.is_plain() { 0.0 } else { part.material.texels_per_metre() * part.texture_scale / scale };
                out.push(Sample {
                    feature: f.id.clone(),
                    prop: prop.id.clone(),
                    part: source.get(k).copied().unwrap_or(k),
                    material: part.material,
                    texture_scale: part.texture_scale,
                    density,
                    area,
                    centre,
                    rot,
                    half,
                    occluder: !part.material.translucent() && part.screen.is_none() && d.min_element() > 0.004,
                });
            }
        }
    }
    out
}

#[derive(Debug, Clone, Serialize)]
pub struct MaterialRow {
    pub material: Material,
    pub texture_size: u32,
    /// At `texture_scale` 1 and prop scale 1.
    pub texels_per_metre: f32,
    pub parts: usize,
    pub area: f32,
    /// Over its parts (area-weighted percentiles).
    pub density_min: f32,
    pub density_median: f32,
    pub density_max: f32,
}

/// A part a camera sees too blurry (or soft).
#[derive(Debug, Clone, Serialize)]
pub struct Blurry {
    pub feature: String,
    pub prop: String,
    pub part: usize,
    pub material: Material,
    pub texture_scale: f32,
    pub density: f32,
    pub distance: f32,
    pub texels_per_px: f32,
    /// Its share of the camera's textured screen.
    pub share: f32,
    pub fix: String,
}

#[derive(Debug, Clone, Serialize)]
pub struct CameraRow {
    pub camera: Camera,
    /// Textured parts in view and not hidden.
    pub parts: usize,
    /// Shares of the textured screen (by area / distance²).
    pub blurry: f32,
    pub soft: f32,
    pub right: f32,
    pub over: f32,
    /// Screen-weighted median texels per pixel.
    pub median_texels_per_px: f32,
    /// Worst first.
    pub worst: Vec<Blurry>,
    pub passed: bool,
}

#[derive(Debug, Clone, Default, Serialize)]
pub struct Report {
    pub viewport_height: f32,
    pub textured_parts: usize,
    pub textured_area: f32,
    /// Area-weighted median texels per metre and the spread (standard
    /// deviation of log2 density, octaves).
    pub median_density: f32,
    pub spread_octaves: f32,
    pub materials: Vec<MaterialRow>,
    pub cameras: Vec<CameraRow>,
    /// Materials whose own map is under [`MIN_TEXELS_PER_METRE`].
    pub coarse_materials: Vec<Material>,
}

impl Report {
    pub fn passed(&self) -> bool {
        self.coarse_materials.is_empty() && self.cameras.iter().all(|c| c.passed)
    }
}

/// Weighted percentile `q` (0..1) of (value, weight) pairs.
fn percentile(mut v: Vec<(f32, f32)>, q: f32) -> f32 {
    v.sort_by(|a, b| a.0.total_cmp(&b.0));
    let total: f32 = v.iter().map(|p| p.1).sum();
    let mut acc = 0.0;
    for (x, w) in &v {
        acc += w;
        if acc >= q * total {
            return *x;
        }
    }
    v.last().map_or(0.0, |p| p.0)
}

fn fix_for(s: &Sample) -> String {
    if s.texture_scale < 1.0 {
        format!(
            "`texture_scale` {:.2} 把一次重複拉到 {:.1} m、密度掉到 {:.0}/m：調回 ≥ 1（花紋變小）；要大花紋就得在 texgen 加大這個材質的貼圖",
            s.texture_scale,
            s.material.tile_metres() / s.texture_scale,
            s.density
        )
    } else {
        format!("離鏡頭太近：`texture_scale` 提高（花紋變細），或在 texgen 加大 `{}` 的貼圖（`texture_size`）", s.material.id())
    }
}

/// Audit the features from `cameras` on a picture `viewport_height` pixels tall.
pub fn audit(features: &[Feature], cameras: &[Camera], viewport_height: f32) -> Report {
    let all = samples(features);
    let textured: Vec<&Sample> = all.iter().filter(|s| s.density > 0.0).collect();
    let mut report = Report { viewport_height, textured_parts: textured.len(), ..Default::default() };
    report.textured_area = textured.iter().map(|s| s.area).sum();
    let pairs: Vec<(f32, f32)> = textured.iter().map(|s| (s.density, s.area)).collect();
    report.median_density = percentile(pairs.clone(), 0.5);
    if report.textured_area > 0.0 {
        let mean = textured.iter().map(|s| s.density.log2() * s.area).sum::<f32>() / report.textured_area;
        let var = textured.iter().map(|s| (s.density.log2() - mean).powi(2) * s.area).sum::<f32>() / report.textured_area;
        report.spread_octaves = var.sqrt();
    }
    let mut materials: Vec<Material> = textured.iter().map(|s| s.material).collect();
    materials.sort_by_key(|m| m.id());
    materials.dedup();
    for m in materials {
        let mine: Vec<(f32, f32)> = textured.iter().filter(|s| s.material == m).map(|s| (s.density, s.area)).collect();
        report.materials.push(MaterialRow {
            material: m,
            texture_size: m.texture_size(),
            texels_per_metre: m.texels_per_metre(),
            parts: mine.len(),
            area: mine.iter().map(|p| p.1).sum(),
            density_min: percentile(mine.clone(), 0.0),
            density_median: percentile(mine.clone(), 0.5),
            density_max: percentile(mine, 1.0),
        });
        if m.texels_per_metre() < MIN_TEXELS_PER_METRE {
            report.coarse_materials.push(m);
        }
    }
    report.materials.sort_by(|a, b| b.area.total_cmp(&a.area));
    let occluders: Vec<&Sample> = all.iter().filter(|s| s.occluder).collect();
    for cam in cameras {
        report.cameras.push(camera_row(cam, &textured, &occluders, viewport_height));
    }
    report
}

/// One piece of a part's surface a camera sees: (distance, texels per
/// pixel, screen weight = area × cos / distance²).
struct Cell {
    distance: f32,
    texels_per_px: f32,
    weight: f32,
}

/// The cells of `s` that `eye` sees: each face of its box cut into a grid
/// (cells of at most 0.3 m, at most 12 a side), facing the eye, in the
/// view cone and not hidden behind another opaque part.
fn cells(s: &Sample, eye: Vec3, forward: Vec3, cone_cos: f32, occluders: &[&Sample], px_scale: f32) -> Vec<Cell> {
    let mut out = Vec::new();
    for k in 0..3 {
        let (a, b) = ((k + 1) % 3, (k + 2) % 3);
        for sign in [-1.0f32, 1.0] {
            let mut axis = Vec3::ZERO;
            axis[k] = sign;
            let normal = s.rot * axis;
            let (ha, hb) = (s.half[a], s.half[b]);
            let na = ((2.0 * ha / 0.3).ceil() as usize).clamp(1, 12);
            let nb = ((2.0 * hb / 0.3).ceil() as usize).clamp(1, 12);
            let cell_area = 4.0 * ha * hb / (na * nb) as f32;
            for i in 0..na {
                for j in 0..nb {
                    let mut local = Vec3::ZERO;
                    local[k] = sign * s.half[k];
                    local[a] = -ha + 2.0 * ha * (i as f32 + 0.5) / na as f32;
                    local[b] = -hb + 2.0 * hb * (j as f32 + 0.5) / nb as f32;
                    let p = s.centre + s.rot * local;
                    let to = p - eye;
                    let d = to.length();
                    if d < 0.05 {
                        continue;
                    }
                    let dir = to / d;
                    let cos = -dir.dot(normal);
                    if cos <= 0.02 || dir.dot(forward) < cone_cos {
                        continue;
                    }
                    let hidden = occluders.iter().any(|o| !std::ptr::eq(*o, s) && o.hit(eye, dir, d - 0.003).is_some_and(|t| t > 0.0));
                    if hidden {
                        continue;
                    }
                    out.push(Cell { distance: d, texels_per_px: s.density * d / px_scale, weight: cell_area * cos / (d * d) });
                }
            }
        }
    }
    out
}

fn camera_row(cam: &Camera, textured: &[&Sample], occluders: &[&Sample], viewport_height: f32) -> CameraRow {
    let eye = Vec3::from_array(cam.eye);
    let forward = (Vec3::from_array(cam.target) - eye).normalize_or(Vec3::NEG_Z);
    let tan_half = (cam.fov_deg.to_radians() * 0.5).tan();
    // A 16:9 picture's half diagonal, as an angle (a cone: generous at
    // the top and bottom).
    let cone_cos = (tan_half * (1.0f32 + (16.0f32 / 9.0).powi(2)).sqrt()).atan().cos();
    // Pixels per metre at distance d = viewport_height / (2 d tan_half):
    // texels per pixel = density × d / px_scale.
    let px_scale = viewport_height / (2.0 * tan_half);
    let threads = std::thread::available_parallelism().map(|t| t.get()).unwrap_or(4).clamp(1, 32);
    let chunk = textured.len().div_ceil(threads).max(1);
    // Per part: its visible cells.
    let seen: Vec<(&Sample, Vec<Cell>)> = std::thread::scope(|scope| {
        let handles: Vec<_> = textured
            .chunks(chunk)
            .map(|list| {
                scope.spawn(move || {
                    list.iter()
                        .filter_map(|&s| {
                            // Whole part outside the cone: skip early.
                            let to = s.centre - eye;
                            let dc = to.length().max(1e-4);
                            let r = s.half.length();
                            if r < dc && (to / dc).dot(forward) < (cone_cos.acos() + (r / dc).asin()).min(std::f32::consts::PI).cos() {
                                return None;
                            }
                            let c = cells(s, eye, forward, cone_cos, occluders, px_scale);
                            (!c.is_empty()).then_some((s, c))
                        })
                        .collect::<Vec<_>>()
                })
            })
            .collect();
        handles.into_iter().flat_map(|h| h.join().unwrap_or_default()).collect()
    });
    let all: Vec<(f32, f32)> = seen.iter().flat_map(|(_, c)| c.iter().map(|c| (c.texels_per_px, c.weight))).collect();
    let total: f32 = all.iter().map(|c| c.1).sum::<f32>().max(1e-12);
    let share = |f: &dyn Fn(f32) -> bool| all.iter().filter(|c| f(c.0)).map(|c| c.1).sum::<f32>() / total;
    let blurry = share(&|t| t < BLURRY);
    let soft = share(&|t| (BLURRY..SOFT).contains(&t));
    let over = share(&|t| t > OVER);
    let mut worst: Vec<Blurry> = seen
        .iter()
        .filter_map(|(s, cells)| {
            let bad: Vec<&Cell> = cells.iter().filter(|c| c.texels_per_px < SOFT).collect();
            if bad.is_empty() {
                return None;
            }
            let nearest = bad.iter().min_by(|a, b| a.texels_per_px.total_cmp(&b.texels_per_px))?;
            Some(Blurry {
                feature: s.feature.clone(),
                prop: s.prop.clone(),
                part: s.part,
                material: s.material,
                texture_scale: s.texture_scale,
                density: s.density,
                distance: nearest.distance,
                texels_per_px: nearest.texels_per_px,
                share: bad.iter().map(|c| c.weight).sum::<f32>() / total,
                fix: fix_for(s),
            })
        })
        .collect();
    worst.sort_by(|a, b| (b.share * (SOFT - b.texels_per_px)).total_cmp(&(a.share * (SOFT - a.texels_per_px))));
    CameraRow {
        camera: cam.clone(),
        parts: seen.len(),
        blurry,
        soft,
        right: (1.0 - blurry - soft - over).max(0.0),
        over,
        median_texels_per_px: percentile(all, 0.5),
        worst,
        passed: blurry <= MAX_BLURRY_SHARE,
    }
}

impl Report {
    /// The report as Markdown (Chinese, like the other audits), with at
    /// most `examples` worst parts per camera.
    pub fn to_markdown(&self, examples: usize) -> String {
        use std::fmt::Write;
        let mut s = String::new();
        let pct = |x: f32| format!("{:.1} %", (x * 100.0).max(0.0));
        let _ = writeln!(s, "# 貼圖密度稽核（texel density）\n");
        let _ = writeln!(
            s,
            "結果：**{}**。目標 {:.0} texels/m（材質自己的貼圖至少 {:.0}）；畫面上 < {BLURRY} texel/px 算糊，每個鏡頭糊的面積最多 {}。畫面高 {:.0} px。\n",
            if self.passed() { "通過" } else { "沒通過" },
            TARGET_TEXELS_PER_METRE,
            MIN_TEXELS_PER_METRE,
            pct(MAX_BLURRY_SHARE),
            self.viewport_height
        );
        let _ = writeln!(
            s,
            "有貼圖的零件 {} 個、{:.0} m²；密度中位數 {:.0} texels/m，離散 {:.2} 個八度（面積加權的 log2 標準差；越小越一致，1 = 差兩倍）。\n",
            self.textured_parts, self.textured_area, self.median_density, self.spread_octaves
        );
        if !self.coarse_materials.is_empty() {
            let names: Vec<&str> = self.coarse_materials.iter().map(|m| m.id()).collect();
            let _ = writeln!(s, "材質本身太粗（貼圖不夠大）：{}\n", names.join("、"));
        }
        let _ = writeln!(s, "## 材質\n\n| 材質 | 貼圖 | texels/m（scale 1） | 零件 | 面積 m² | 實際最低／中位／最高 |\n|---|---|---|---|---|---|");
        for m in &self.materials {
            let _ = writeln!(
                s,
                "| {} | {} | {:.0} | {} | {:.1} | {:.0} / {:.0} / {:.0} |",
                m.material.id(),
                m.texture_size,
                m.texels_per_metre,
                m.parts,
                m.area,
                m.density_min,
                m.density_median,
                m.density_max
            );
        }
        let _ = writeln!(s, "\n## 鏡頭\n\n| 鏡頭 | 看到的零件 | 糊 | 略軟 | 剛好 | 過密 | texel/px 中位 | 結果 |\n|---|---|---|---|---|---|---|---|");
        for c in &self.cameras {
            let _ = writeln!(
                s,
                "| {} | {} | {} | {} | {} | {} | {:.2} | {} |",
                c.camera.name,
                c.parts,
                pct(c.blurry),
                pct(c.soft),
                pct(c.right),
                pct(c.over),
                c.median_texels_per_px,
                if c.passed { "通過" } else { "沒通過" }
            );
        }
        for c in &self.cameras {
            if c.worst.is_empty() {
                continue;
            }
            let _ = writeln!(s, "\n### {}：最糊的零件\n\n| 功能包 / 物件 / 零件 | 材質 | texels/m | 距離 | texel/px | 佔畫面 | 修法 |\n|---|---|---|---|---|---|---|", c.camera.name);
            for b in c.worst.iter().take(examples) {
                let _ = writeln!(
                    s,
                    "| {} / {} / {} | {} ×{:.2} | {:.0} | {:.1} m | {:.2} | {} | {} |",
                    b.feature,
                    b.prop,
                    b.part,
                    b.material.id(),
                    b.texture_scale,
                    b.density,
                    b.distance,
                    b.texels_per_px,
                    pct(b.share),
                    b.fix
                );
            }
        }
        s
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn feature(json: &str) -> Feature {
        serde_json::from_str(json).unwrap()
    }

    #[test]
    fn every_material_map_reaches_the_minimum() {
        for m in Material::ALL.into_iter().filter(|m| !m.is_plain()) {
            assert!(m.texels_per_metre() >= MIN_TEXELS_PER_METRE, "{}: {:.0} texels/m at {}", m.id(), m.texels_per_metre(), m.texture_size());
            assert!(m.texture_size().is_power_of_two() && m.texture_size() <= 2048, "{}", m.id());
        }
        // A big repeat gets a bigger map; a fine one keeps the base size.
        assert!(Material::Plaster.texture_size() > crate::texgen::SIZE);
        assert_eq!(Material::Fabric.texture_size(), crate::texgen::SIZE);
    }

    #[test]
    fn verdict_bands() {
        assert_eq!(verdict(0.3, false), "blurry (texture magnified)");
        assert_eq!(verdict(0.7, false), "a bit soft");
        assert_eq!(verdict(1.0, false), "right");
        assert_eq!(verdict(9.0, false), "over-dense (memory only)");
    }

    #[test]
    fn near_wall_is_sharp_stretched_one_blurs_and_hidden_parts_do_not_count() {
        // A plaster wall 3 m in front of the camera, a second one with its
        // texture stretched 5x, and a third hidden behind the first.
        let f = feature(
            r##"{"id":"t","title":"t","props":[{"id":"walls","parts":[
                {"shape":"box","size":[2,2,0.1],"pos":[-1.2,1,0],"material":"plaster"},
                {"shape":"box","size":[2,2,0.1],"pos":[1.2,1,0],"material":"plaster","texture_scale":0.2},
                {"shape":"box","size":[1,1,0.1],"pos":[-1.2,1,-1],"material":"concrete","texture_scale":0.1}
            ]}]}"##,
        );
        let cam = Camera { name: "front".into(), eye: [0.0, 1.0, 3.0], target: [0.0, 1.0, 0.0], fov_deg: 30.0 };
        let r = audit(&[f], &[cam], 1080.0);
        assert_eq!(r.textured_parts, 3);
        let c = &r.cameras[0];
        assert_eq!(c.parts, 2, "the hidden concrete must not count");
        // Sharp wall: 1365 texels/m against ~670 px/m at 3 m.
        assert!(c.worst.iter().all(|b| b.part == 1), "{:?}", c.worst);
        assert!(c.blurry > 0.3 && c.blurry < 0.7, "{}", c.blurry);
        assert!(!c.passed);
        assert!(c.worst[0].fix.contains("texture_scale"));
        assert!(r.spread_octaves > 1.0);
        let md = r.to_markdown(5);
        assert!(md.contains("沒通過") && md.contains("plaster"));
    }

    #[test]
    fn cameras_come_from_a_settings_dump() {
        let v: serde_json::Value = serde_json::from_str(
            r#"{"camera":{"fixed":{"eye":[0,1.6,3],"target":[0,1,0],"fov":30},"views":{"wide":{"eye":[1,2,9],"target":[0,1,0],"fov":35}}}}"#,
        )
        .unwrap();
        let c = cameras_from_settings(&v);
        assert_eq!(c.len(), 2);
        assert_eq!(c[1].name, "wide");
        assert_eq!(c[1].fov_deg, 35.0);
    }
}
