//! Roughness check: is the roughness an AI gave a scene that of real,
//! finished things, on the right material for each object?
//!
//! Four checks, each usable on its own:
//!
//! * [`REFERENCE`] / [`profile`] / [`check_preset`]: every material
//!   preset's generated map against the real surface's range, and split by
//!   world size: **fine** (< 1 cm), **grain** (1-6 cm: specks a few pixels
//!   wide from across a room) and **breakup** (> 6 cm: wear, smudges,
//!   uneven coats).
//! * [`check_feature`]: a feature pack's parts, no GPU: values no real
//!   surface has, large surfaces left one flat value, `roughness` written on
//!   a textured part (not used: the preset decides), and, for parts that
//!   say what they are (`what`), whether their `material` is one that
//!   object is made of ([`OBJECTS`]).
//! * [`check_frame`]: the rendered `roughness` and `material_id` debug
//!   views, per material region: specks and flat regions on screen.
//!
//! **Every number says where it comes from** ([`Source`]). A finding whose
//! grounds are [`Source::Unverified`] is reported, but is not a failure:
//! [`gate_failures`] counts only findings on verified grounds. Today every
//! number here is unverified (AI estimates, 2026-12-02); replacing them
//! with measured / derived / user-decided values is the open work, see
//! docs/LOG/2026-12-02_roughness-check.md.
//!
//! `cargo run --release --bin rough-check -- <feature.json|settings.json>`;
//! tests in `tests/roughness_check.rs`.

use std::collections::HashMap;

use crate::feature::{Feature, Num, Part, Shape};
use crate::texgen::{self, Material};

/// Where a number (or a rule) comes from.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Source {
    /// Measured: the dataset / file and how it was measured.
    Measured(&'static str),
    /// Computed from measured values or camera parameters: the formula.
    Derived(&'static str),
    /// Decided by the user: date and log.
    Decided(&'static str),
    /// Nobody has checked it (an estimate): who wrote it, when. Reported,
    /// never grounds for a failure.
    Unverified(&'static str),
}

impl Source {
    pub fn verified(&self) -> bool {
        !matches!(self, Source::Unverified(_))
    }

    pub fn label(&self) -> String {
        match self {
            Source::Measured(s) => format!("measured: {s}"),
            Source::Derived(s) => format!("derived: {s}"),
            Source::Decided(s) => format!("decided: {s}"),
            Source::Unverified(s) => format!("UNVERIFIED: {s}"),
        }
    }
}

const AI_ESTIMATE: Source = Source::Unverified("AI estimate, 2026-12-02, roughness-check log");

/// What the real surface measures (roughness, glTF perceptual 0-1): the
/// range a preset's median must sit in and its texels may span.
pub struct Reference {
    pub material: Material,
    /// What the preset stands for.
    pub what: &'static str,
    /// Median of the surface's roughness.
    pub median: (f32, f32),
    /// Where its texels may go (2nd-98th percentile).
    pub span: (f32, f32),
    pub source: Source,
}

const fn r(material: Material, what: &'static str, median: (f32, f32), span: (f32, f32)) -> Reference {
    Reference { material, what, median, span, source: AI_ESTIMATE }
}

pub const REFERENCE: [Reference; 21] = [
    r(Material::Wood, "varnished wood floor", (0.25, 0.45), (0.2, 0.55)),
    r(Material::WoodDark, "lacquered dark wood furniture", (0.15, 0.35), (0.1, 0.45)),
    r(Material::Fabric, "cotton / linen cloth", (0.78, 0.95), (0.7, 0.98)),
    r(Material::Leather, "finished leather", (0.35, 0.55), (0.28, 0.65)),
    r(Material::MetalBrushed, "brushed steel / aluminium", (0.22, 0.4), (0.15, 0.5)),
    r(Material::MetalPainted, "enamel / powder-coated metal", (0.3, 0.5), (0.22, 0.6)),
    r(Material::Concrete, "cast concrete", (0.7, 0.92), (0.6, 0.97)),
    r(Material::Plaster, "painted plaster wall (matte / eggshell)", (0.62, 0.85), (0.55, 0.9)),
    r(Material::Marble, "polished marble", (0.06, 0.2), (0.03, 0.3)),
    r(Material::PlasticGlossy, "glossy moulded plastic", (0.1, 0.25), (0.06, 0.35)),
    r(Material::Rubber, "rubber", (0.75, 0.92), (0.65, 0.97)),
    r(Material::GlassFrosted, "frosted glass", (0.35, 0.55), (0.25, 0.65)),
    r(Material::Carpet, "carpet pile", (0.85, 0.99), (0.78, 1.0)),
    r(Material::Paper, "paper / cardboard", (0.7, 0.9), (0.62, 0.95)),
    r(Material::Chrome, "chrome plating", (0.02, 0.08), (0.0, 0.12)),
    r(Material::MetalPolished, "polished stainless / brass", (0.1, 0.22), (0.06, 0.3)),
    r(Material::Mirror, "mirror", (0.0, 0.05), (0.0, 0.08)),
    r(Material::GlassClear, "clear glass", (0.0, 0.06), (0.0, 0.1)),
    r(Material::CeramicGlossy, "glazed ceramic", (0.05, 0.16), (0.03, 0.22)),
    r(Material::Lacquer, "lacquered / glossy painted wood", (0.15, 0.3), (0.1, 0.38)),
    r(Material::Sheer, "sheer voile curtain", (0.7, 0.88), (0.62, 0.92)),
];

pub fn reference(m: Material) -> Option<&'static Reference> {
    REFERENCE.iter().find(|r| r.material == m)
}

/// Thresholds (roughness units, standard deviations, metres).
pub struct Limits {
    /// Most grain (1-6 cm) a surface may show.
    pub grain_max: f32,
    /// Least breakup (6 cm and up) of a matte surface (median ≥ 0.5).
    pub breakup_min_matte: f32,
    /// Most breakup asked of a glossy one (see [`breakup_needed`]).
    pub breakup_min_glossy: f32,
    /// Glossy breakup wanted, as a share of the median, and its floor.
    pub breakup_glossy_share: f32,
    pub breakup_glossy_floor: f32,
    /// Band edges (m): fine below the first, grain between, breakup above.
    pub band_fine: f32,
    pub band_grain: f32,
    /// A plain part this large (m², camera-facing area) and one flat value
    /// is a surface without detail.
    pub flat_area: f32,
    /// `plain` parts: a non-metal under this is a perfect mirror.
    pub plain_min_dielectric: f32,
    /// Nothing real is rougher than this.
    pub plain_max: f32,
    /// Bare metal rougher than this is rare.
    pub bare_metal_max: f32,
    /// `metallic` this far from 0 or 1 is "in between".
    pub metallic_tolerance: f32,
    /// A `roughness` written on a textured part this far from its preset's
    /// median was meant to change it.
    pub ignored_gap: f32,
    /// On screen: most pixel-scale noise (value minus its 5x5 mean) inside
    /// one material.
    pub screen_speck_max: f32,
    /// On screen: a material region this share of the picture with less
    /// variation than this (9x9 means) is one flat value.
    pub screen_flat_share: f32,
    pub screen_flat_std: f32,
    /// Where these numbers come from (all of them, for now).
    pub source: Source,
}

pub const LIMITS: Limits = Limits {
    // (0.02: the plaster preset at 0.030 read as TV snow in the window on
    // 2026-12-02; 0.02 itself was picked by the AI.)
    grain_max: 0.02,
    breakup_min_matte: 0.008,
    breakup_min_glossy: 0.015,
    breakup_glossy_share: 0.08,
    breakup_glossy_floor: 0.003,
    band_fine: 0.01,
    band_grain: 0.06,
    flat_area: 0.05,
    plain_min_dielectric: 0.04,
    plain_max: 0.97,
    bare_metal_max: 0.6,
    metallic_tolerance: 0.05,
    ignored_gap: 0.2,
    screen_speck_max: 0.035,
    screen_flat_share: 0.02,
    screen_flat_std: 0.004,
    source: AI_ESTIMATE,
};

/// What an object (a part's `what`) may be made of. Categories, not
/// numbers: the roughness then comes from the material's [`REFERENCE`].
pub struct ObjectSpec {
    pub what: &'static str,
    pub description: &'static str,
    pub materials: &'static [Material],
    pub source: Source,
}

const PROPOSED: Source = Source::Unverified("AI proposal 2026-12-02, waiting for the user to confirm");

const fn o(what: &'static str, description: &'static str, materials: &'static [Material]) -> ObjectSpec {
    ObjectSpec { what, description, materials, source: PROPOSED }
}

use Material as M;

pub const OBJECTS: &[ObjectSpec] = &[
    o("wall", "painted interior wall", &[M::Plaster, M::Concrete]),
    o("ceiling", "painted ceiling", &[M::Plaster]),
    o("wall_panel", "wall board / wainscot panel", &[M::Plaster, M::Lacquer, M::Wood, M::WoodDark]),
    o("acoustic_panel", "fabric-covered sound panel", &[M::Fabric]),
    o("floor_boards", "wooden floor", &[M::Wood, M::WoodDark]),
    o("rug", "rug / carpet", &[M::Carpet, M::Fabric]),
    o("curtain", "curtain cloth", &[M::Fabric, M::Sheer]),
    o("curtain_rod", "curtain rod / track", &[M::MetalBrushed, M::MetalPainted, M::MetalPolished, M::Wood, M::WoodDark]),
    o("window_frame", "window frame", &[M::MetalPainted, M::Wood, M::Lacquer]),
    o("window_glass", "window pane", &[M::GlassClear, M::GlassFrosted]),
    o("chair_frame", "chair / armchair frame", &[M::Wood, M::WoodDark, M::Lacquer, M::MetalPainted, M::MetalBrushed]),
    o("cushion", "seat / back cushion, pouf, pillow", &[M::Fabric, M::Leather]),
    o("table_top", "table top", &[M::Wood, M::WoodDark, M::Lacquer, M::Marble, M::GlassClear]),
    o("table_leg", "table leg / base", &[M::Wood, M::WoodDark, M::MetalPainted, M::MetalBrushed]),
    o("lamp_shade", "lamp shade / globe", &[M::Paper, M::Fabric, M::GlassFrosted, M::MetalPainted]),
    o("lamp_body", "lamp stem, arm, canopy", &[M::MetalBrushed, M::MetalPainted, M::MetalPolished]),
    o("cord", "electric cord", &[M::Rubber]),
    o("book_cover", "book cover", &[M::Paper, M::Fabric, M::Leather]),
    o("book_pages", "page block", &[M::Paper]),
    o("furniture_glide", "glide / foot cap under a chair or table leg", &[M::MetalBrushed, M::MetalPolished, M::Rubber, M::PlasticGlossy]),
    o("fastener", "screw head, bolt, small fixing", &[M::MetalBrushed, M::MetalPainted, M::MetalPolished, M::Chrome]),
];

pub fn object(what: &str) -> Option<&'static ObjectSpec> {
    OBJECTS.iter().find(|o| o.what == what)
}

/// A preset's generated roughness map, measured.
#[derive(Debug, Clone, Copy)]
pub struct Profile {
    pub p2: f32,
    pub median: f32,
    pub p98: f32,
    /// Std of the variation finer than [`Limits::band_fine`] (weave,
    /// pores: averages out past a metre or two, adds detail up close).
    pub fine: f32,
    /// Std of the variation between the two band edges.
    pub grain: f32,
    /// Std of the variation from [`Limits::band_grain`] to one repeat.
    pub breakup: f32,
    /// Metres one repeat covers: nothing varies over more than this.
    pub tile: f32,
}

/// Mean over a (2r+1)² window, wrapping (the maps tile).
fn blur_wrap(src: &[f32], n: usize, r: usize) -> Vec<f32> {
    if r == 0 {
        return src.to_vec();
    }
    let r = r.min(n / 2);
    let w = (2 * r + 1) as f32;
    let pass = |src: &[f32], horizontal: bool| {
        let mut out = vec![0.0f32; n * n];
        for line in 0..n {
            let at = |i: usize| if horizontal { line * n + i % n } else { (i % n) * n + line };
            let mut sum: f32 = (0..=2 * r).map(|k| src[at(n - r + k)]).sum();
            for i in 0..n {
                out[at(i)] = sum / w;
                sum += src[at(i + r + 1)] - src[at(n + i - r)];
            }
        }
        out
    };
    pass(&pass(src, true), false)
}

fn std_of(v: impl Iterator<Item = f32> + Clone) -> f32 {
    let (n, sum) = v.clone().fold((0.0f64, 0.0f64), |(n, s), x| (n + 1.0, s + x as f64));
    if n == 0.0 {
        return 0.0;
    }
    let mean = sum / n;
    (v.map(|x| (x as f64 - mean).powi(2)).sum::<f64>() / n).sqrt() as f32
}

/// Measure `m`'s roughness map at `size` texels (the bands are in metres,
/// so any size whose texel is under [`Limits::band_fine`] gives the same).
pub fn profile(m: Material, size: u32) -> Profile {
    let n = size as usize;
    let (_, mr, _) = texgen::generate(m, size);
    let rough: Vec<f32> = mr.chunks_exact(4).map(|p| p[1] as f32 / 255.0).collect();
    let mut sorted = rough.clone();
    sorted.sort_by(|a, b| a.total_cmp(b));
    let at = |p: f32| sorted[((sorted.len() - 1) as f32 * p) as usize];
    let tile = m.tile_metres();
    let texel = tile / n as f32;
    // Box radius (texels) for a window `metres` across.
    let radius = |metres: f32| ((metres / texel - 1.0) * 0.5).round().max(0.0) as usize;
    let fine_mean = blur_wrap(&rough, n, radius(LIMITS.band_fine));
    let grain_mean = blur_wrap(&rough, n, radius(LIMITS.band_grain));
    let mean = rough.iter().sum::<f32>() / rough.len() as f32;
    let fine = std_of(rough.iter().zip(&fine_mean).map(|(a, b)| a - b));
    let grain = std_of(fine_mean.iter().zip(&grain_mean).map(|(a, b)| a - b));
    // (A repeat no bigger than the grain band has no breakup at all.)
    let breakup = if tile <= LIMITS.band_grain { 0.0 } else { std_of(grain_mean.iter().map(|v| v - mean)) };
    Profile { p2: at(0.02), median: at(0.5), p98: at(0.98), fine, grain, breakup, tile }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Level {
    /// Nothing real looks like this: fix before showing it.
    Error,
    /// Reads as unfinished / CG, or the wrong material: fix when working
    /// on the look.
    Warn,
}

#[derive(Debug, Clone)]
pub struct Finding {
    pub level: Level,
    /// Short code (`flat`, `wrong_material`...), for counting.
    pub code: &'static str,
    /// `feature / prop / part n (slot)` or the preset id.
    pub at: String,
    pub message: String,
    /// Surface area involved (m², 0 when not about a part).
    pub area: f32,
    /// What the rule's numbers rest on.
    pub basis: Source,
}

/// Findings that fail a gate: errors on verified grounds only.
pub fn gate_failures(findings: &[Finding]) -> usize {
    findings.iter().filter(|f| f.level == Level::Error && f.basis.verified()).count()
}

/// Least breakup a surface of this median roughness should have. Glossy
/// ones show it in reflections, the more the nearer to a mirror (a
/// highlight's width goes with roughness²).
pub fn breakup_needed(median: f32) -> f32 {
    if median >= 0.5 {
        LIMITS.breakup_min_matte
    } else {
        (LIMITS.breakup_glossy_share * median).clamp(LIMITS.breakup_glossy_floor, LIMITS.breakup_min_glossy)
    }
}

/// What a preset's map does against [`REFERENCE`] and [`LIMITS`].
pub fn check_preset(m: Material, p: &Profile) -> Vec<Finding> {
    let mut out = Vec::new();
    let Some(r) = reference(m) else { return out };
    let at = format!("material {}", m.id());
    let mut push = |level, code, basis, message: String| out.push(Finding { level, code, at: at.clone(), message, area: 0.0, basis });
    // (Half a step of the 8-bit map either side.)
    let step = 0.5 / 255.0;
    if p.median < r.median.0 - step || p.median > r.median.1 + step {
        push(Level::Error, "preset_range", r.source, format!(
            "median roughness {:.2}; a real {} measures {:.2}-{:.2}", p.median, r.what, r.median.0, r.median.1));
    }
    if p.p2 < r.span.0 - step || p.p98 > r.span.1 + step {
        push(Level::Warn, "preset_span", r.source, format!(
            "texels span {:.2}-{:.2}; a real {} stays within {:.2}-{:.2}", p.p2, p.p98, r.what, r.span.0, r.span.1));
    }
    if p.grain > LIMITS.grain_max {
        push(Level::Warn, "preset_grain", LIMITS.source, format!(
            "1-6 cm variation {:.3} (max {:.3}): shows as specks from across a room", p.grain, LIMITS.grain_max));
    }
    let need = breakup_needed(p.median);
    if p.breakup < need {
        push(Level::Warn, "preset_flat", LIMITS.source, format!(
            "variation over 6 cm only {:.3} (want ≥ {need:.3}): reads as one flat value at a distance", p.breakup));
    }
    out
}

/// Every preset's median roughness, measured from its map: what a part
/// with that `material` gets whatever its `roughness` says.
pub struct Medians(HashMap<Material, f32>);

impl Medians {
    pub fn measure() -> Self {
        Medians(Material::ALL.into_iter().filter(|m| !m.is_plain()).map(|m| (m, profile(m, 128).median)).collect())
    }

    pub fn get(&self, m: Material) -> f32 {
        self.0.get(&m).copied().unwrap_or(0.5)
    }
}

/// Camera-facing area of a mesh (m², half of the total surface: a thin
/// panel shows one side at a time).
fn mesh_area(m: &crate::shapes::Mesh, scale: f32) -> f32 {
    let p = |i: u32| glam::Vec3::from_array(m.pos[i as usize]) * scale;
    let total: f32 = m.idx.chunks_exact(3).map(|t| (p(t[1]) - p(t[0])).cross(p(t[2]) - p(t[0])).length() * 0.5).sum();
    total * 0.5
}

fn is_metal_preset(m: Material) -> bool {
    matches!(m, Material::MetalBrushed | Material::Chrome | Material::MetalPolished | Material::Mirror)
}

/// A preset other than `not` whose real median range holds `roughness`.
fn preset_that_rough(roughness: f32, metal: bool, not: Material) -> Option<Material> {
    REFERENCE
        .iter()
        .filter(|r| is_metal_preset(r.material) == metal && !r.material.translucent() && r.material != not)
        .find(|r| roughness >= r.median.0 && roughness <= r.median.1)
        .map(|r| r.material)
}

/// (level, code, grounds, message) of one part.
type Issue = (Level, &'static str, Source, String);

/// A `plain` part's own values.
fn check_plain(part: &Part, area: f32) -> Vec<Issue> {
    let (r, m) = (part.roughness, part.metallic);
    let metal = m >= 0.5;
    let s = LIMITS.source;
    let mut out = Vec::new();
    if m > LIMITS.metallic_tolerance && m < 1.0 - LIMITS.metallic_tolerance {
        out.push((Level::Error, "metal_between", s, format!("metallic {m:.2}: a surface is metal (1) or not (0)")));
    }
    if !metal && r < LIMITS.plain_min_dielectric {
        out.push((Level::Error, "dielectric_mirror", s, format!(
            "roughness {r:.2} on a non-metal is a perfect mirror; only glass, water and mirrors are (glass_clear / mirror)")));
    }
    if r > LIMITS.plain_max {
        out.push((Level::Error, "over_matte", s, format!("roughness {r:.2}: rougher than any real surface")));
    }
    if metal && r > LIMITS.bare_metal_max {
        out.push((Level::Warn, "rough_metal", s, format!(
            "bare metal at roughness {r:.2} is rare (cast iron, heavy oxide); painted metal is metal_painted")));
    }
    if area >= LIMITS.flat_area {
        let hint = preset_that_rough(r, metal, Material::Plain).map_or(String::new(), |p| format!(" ({} is about that rough)", p.id()));
        out.push((Level::Warn, "flat", s, format!(
            "{area:.2} m² of one flat roughness {r:.2}: real surfaces vary; give it the `material` of what it is{hint}")));
    }
    out
}

/// A textured part: its written `roughness` is not used (0.5 is the
/// default, so only a value that was chosen counts).
fn check_textured(part: &Part, medians: &Medians) -> Vec<Issue> {
    let r = part.roughness;
    let median = medians.get(part.material);
    if (r - 0.5).abs() < 1e-3 || (r - median).abs() <= LIMITS.ignored_gap {
        return Vec::new();
    }
    let hint = preset_that_rough(r, is_metal_preset(part.material), part.material).map_or(String::new(), |p| format!("; {} is about that rough", p.id()));
    vec![(Level::Warn, "ignored_roughness", LIMITS.source, format!(
        "roughness {r:.2} is not used: {} is always about {median:.2}{hint}", part.material.id()))]
}

/// A part against what it says it is.
fn check_object(part: &Part) -> Vec<Issue> {
    let Some(what) = part.what.as_deref() else {
        // (The maker writes what it made. A part nobody can name, not even
        // the AI that built it, is a defect, not a question for the user.)
        return vec![(Level::Error, "unlabelled", Source::Decided("user, 2026-12-02: a part nobody can identify is a defect"),
            "no `what`: nobody can tell what this is; name it, or rebuild it as something that can be named".into())];
    };
    let Some(spec) = object(what) else {
        return vec![(Level::Warn, "unknown_object", PROPOSED, format!("`what: {what}` is not in the object table (rough_check::OBJECTS)"))];
    };
    if spec.materials.contains(&part.material) {
        return Vec::new();
    }
    let allowed: Vec<&str> = spec.materials.iter().map(|m| m.id()).collect();
    vec![(Level::Warn, "wrong_material", spec.source, format!(
        "a {} ({what}) is not {}: it is one of {}", spec.description, part.material.id(), allowed.join(", ")))]
}

/// Static check of one feature pack's parts (prefabs expanded to their
/// slots; a slot's part keeps the prefab part's `what`).
pub fn check_feature(f: &Feature, medians: &Medians) -> Vec<Finding> {
    let mut out = Vec::new();
    for prop in &f.props {
        let scale = match prop.scale {
            Num::Value(v) => v.abs(),
            Num::Param(_) => 1.0,
        };
        let expanded = prop.parts.iter().enumerate().flat_map(|(i, p): (usize, &Part)| {
            crate::prefab::expand_parts(&[p]).into_iter().map(move |e| (i, p, e))
        });
        for (i, written, (part, mesh)) in expanded {
            // Not seen, a model file's own materials, or read by its light
            // (bulbs, signs, screens).
            if !part.camera || part.shape == Shape::Model || part.emissive.is_some() || part.screen.is_some() {
                continue;
            }
            let area = match &mesh {
                Some(m) => mesh_area(m, scale),
                None => mesh_area(&crate::shapes::build(part.shape, glam::Vec3::from_array(part.size) * 0.5, &part.geom), scale),
            };
            let slot = written.prefab.as_deref().map_or(String::new(), |p| format!(" ({p} slot)"));
            let at = format!("{} / {} / part {i}{slot}", f.id, prop.id);
            let mut issues = if part.material.is_plain() { check_plain(&part, area) } else { check_textured(&part, medians) };
            issues.extend(check_object(&part));
            out.extend(issues.into_iter().map(|(level, code, basis, message)| Finding { level, code, at: at.clone(), message, area, basis }));
        }
    }
    out
}

/// One material region of a rendered roughness view.
#[derive(Debug, Clone)]
pub struct Region {
    /// Its colour in the `material_id` view.
    pub id: [u8; 3],
    /// Share of the picture's pixels (all, not only the interior).
    pub share: f32,
    pub mean: f32,
    /// Std of value minus its 5x5 mean: specks.
    pub speck: f32,
    /// Std of the 9x9 means: variation across the region.
    pub spread: f32,
    /// A pixel inside it (x, y), for pointing at it.
    pub at: (u32, u32),
}

/// Per material region of a frame: `rough` the roughness view (0-1 per
/// pixel), `ids` the material_id view's colour per pixel. Only pixels whose
/// 9x9 neighbourhood is all one material are measured (no edges).
pub fn regions(width: u32, height: u32, rough: &[f32], ids: &[[u8; 3]]) -> Vec<Region> {
    let (w, h) = (width as usize, height as usize);
    // Summed-area table of the values for the box means.
    let mut s1 = vec![0.0f64; (w + 1) * (h + 1)];
    for y in 0..h {
        let mut row = 0.0;
        for x in 0..w {
            row += rough[y * w + x] as f64;
            s1[(y + 1) * (w + 1) + x + 1] = s1[y * (w + 1) + x + 1] + row;
        }
    }
    let mean_at = |x: usize, y: usize, r: usize| {
        let (x0, y0, x1, y1) = (x - r, y - r, x + r + 1, y + r + 1);
        let sum = s1[y1 * (w + 1) + x1] - s1[y0 * (w + 1) + x1] - s1[y1 * (w + 1) + x0] + s1[y0 * (w + 1) + x0];
        (sum / ((2 * r + 1) * (2 * r + 1)) as f64) as f32
    };
    let mut by_id: HashMap<[u8; 3], (usize, Vec<(usize, usize)>)> = HashMap::new();
    for id in ids {
        by_id.entry(*id).or_default().0 += 1;
    }
    let r = 4usize;
    for y in r..h.saturating_sub(r) {
        for x in r..w.saturating_sub(r) {
            let id = ids[y * w + x];
            // Corners and edge midpoints first (cheap reject), then all.
            let same = |dx: isize, dy: isize| ids[(y as isize + dy) as usize * w + (x as isize + dx) as usize] == id;
            let r = r as isize;
            if !(same(-r, -r) && same(r, r) && same(-r, r) && same(r, -r) && same(0, r) && same(r, 0) && same(0, -r) && same(-r, 0)) {
                continue;
            }
            if !(-r..=r).all(|dy| (-r..=r).all(|dx| same(dx, dy))) {
                continue;
            }
            if let Some(entry) = by_id.get_mut(&id) {
                entry.1.push((x, y));
            }
        }
    }
    let total = (w * h).max(1) as f32;
    let mut out: Vec<Region> = by_id
        .into_iter()
        .filter(|(_, (_, inner))| inner.len() >= 64)
        .map(|(id, (count, inner))| {
            let speck = std_of(inner.iter().map(|&(x, y)| rough[y * w + x] - mean_at(x, y, 2)));
            let spread = std_of(inner.iter().map(|&(x, y)| mean_at(x, y, 4)));
            let mean = inner.iter().map(|&(x, y)| rough[y * w + x]).sum::<f32>() / inner.len() as f32;
            let at = inner[inner.len() / 2];
            Region { id, share: count as f32 / total, mean, speck, spread, at: (at.0 as u32, at.1 as u32) }
        })
        .collect();
    out.sort_by(|a, b| b.share.total_cmp(&a.share));
    out
}

/// A region that is one flat value (see [`Limits::screen_flat_std`]).
pub fn is_flat(g: &Region) -> bool {
    g.share >= LIMITS.screen_flat_share && g.spread < LIMITS.screen_flat_std && g.speck < LIMITS.screen_flat_std
}

/// What [`regions`] finds against [`LIMITS`]. `skip`: material colours
/// not to judge (the backdrop, characters).
pub fn check_frame(width: u32, height: u32, rough: &[f32], ids: &[[u8; 3]], skip: &[[u8; 3]]) -> (Vec<Region>, Vec<Finding>) {
    let regions = regions(width, height, rough, ids);
    let mut out = Vec::new();
    for g in regions.iter().filter(|g| !skip.contains(&g.id)) {
        let at = format!("material #{:02X}{:02X}{:02X} at pixel {:?} ({:.1} % of the picture)", g.id[0], g.id[1], g.id[2], g.at, g.share * 100.0);
        let mut push = |code, message| out.push(Finding { level: Level::Warn, code, at: at.clone(), area: 0.0, message, basis: LIMITS.source });
        if g.speck > LIMITS.screen_speck_max {
            push("screen_speck", format!(
                "pixel-scale noise {:.3} (max {:.3}) around roughness {:.2}: reads as snow, not a surface", g.speck, LIMITS.screen_speck_max, g.mean));
        }
        if is_flat(g) {
            push("screen_flat", format!("one flat roughness {:.2} over {:.1} % of the picture", g.mean, g.share * 100.0));
        }
    }
    (regions, out)
}

/// Text report: findings grouped by code, worst first, area summed; codes
/// whose grounds are unverified say so.
pub fn report(findings: &[Finding], limit_per_code: usize) -> String {
    use std::fmt::Write;
    let mut codes: Vec<(&'static str, Level)> = Vec::new();
    for f in findings {
        if !codes.iter().any(|c| c.0 == f.code) {
            codes.push((f.code, f.level));
        }
    }
    codes.sort_by_key(|c| c.1);
    let mut s = String::new();
    for (code, level) in codes {
        let list: Vec<&Finding> = findings.iter().filter(|f| f.code == code).collect();
        let area: f32 = list.iter().map(|f| f.area).sum();
        let unverified = list.iter().filter(|f| !f.basis.verified()).count();
        let grounds = if unverified == 0 { String::new() } else { format!(" [grounds unverified: {unverified}, not a failure]") };
        let _ = writeln!(s, "{level:?} {code}: {} ({area:.1} m²){grounds}", list.len());
        for f in list.iter().take(limit_per_code) {
            let _ = writeln!(s, "  {}: {}", f.at, f.message);
        }
        if list.len() > limit_per_code {
            let _ = writeln!(s, "  ... {} more", list.len() - limit_per_code);
        }
    }
    s
}
