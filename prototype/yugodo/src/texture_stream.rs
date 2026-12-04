//! Texture streaming for the generated `material` maps (texgen), the way
//! Unreal's texture streamer works: the GPU reports what resolution every
//! pixel on screen needs, and the maps are made at the size that covers it,
//! within a memory budget.
//!
//! * **Feedback (GPU)**: the window draws the scene offscreen, small (1/4 of
//!   the 3D view on each side, like Unreal's feedback buffer), in the
//!   internal debug view `texel_feedback` (debug_view_mesh.wgsl
//!   `DBG_TEXEL_FEEDBACK`). Every pixel of a generated material stores the
//!   map size it needs for one texel per pixel (as the 8x anisotropic
//!   sampler reads it) and the material.
//! * **Decision (CPU)**: per material a histogram of the needed size,
//!   weighted by pixels. The wanted size is the power of two that covers
//!   [`PERCENTILE`] of its pixels, [`MIN_SIZE`]..[`MAX_SIZE`]. Above the
//!   budget, the material whose halving takes detail from the fewest
//!   pixels (those that would get under one texel per pixel, or already
//!   are and get half as much) per byte saved is halved first, again and
//!   again. (Counting only pixels that newly get blurry halved a wall that
//!   was still blurry at 4096 first: it lost "nothing", yet looked twice
//!   as soft.) A map grows as soon as it is wanted bigger,
//!   and shrinks only when a quarter of it would do (no remaking back and
//!   forth while the camera moves a little).
//! * **Use**: [`set_sizes`] makes `texgen::Material::texture_size` return
//!   the streamed size; the window makes the maps on a worker thread and
//!   then rebuilds the props that use them.
//!
//! Materials not on screen keep their size; see-through ones (glass, sheer)
//! are not measured (the blend would mix two codes).

use std::collections::BTreeMap;
use std::sync::Mutex;

use serde::Serialize;

use crate::render::Frame;
use crate::texgen::Material;

/// Smallest and largest map the streamer makes.
pub const MIN_SIZE: u32 = 256;
pub const MAX_SIZE: u32 = 4096;
/// Share of a material's pixels its map must make sharp (one texel per
/// pixel or more).
pub const PERCENTILE: f32 = 0.95;
/// The feedback picture is the 3D view divided by this on each side.
pub const FEEDBACK_DIVISOR: u32 = 4;
/// Memory the generated maps may take on the GPU by default (MiB).
pub const DEFAULT_BUDGET_MB: u64 = 768;
/// A material with fewer feedback pixels than this is left as it is (a
/// few pixels at the edge of an object are no reason to remake a map).
pub const MIN_PIXELS: u64 = 24;
/// Range of the stored log2 size (debug_view_mesh.wgsl): 4 + 12 × r.
const LOG2_LOW: f32 = 4.0;
const LOG2_SPAN: f32 = 12.0;

const N: usize = Material::ALL.len();

/// Streamed sizes (0: not streamed, the material's own rule).
static SIZES: Mutex<[u32; N]> = Mutex::new([0; N]);

fn slot(m: Material) -> usize {
    Material::ALL.iter().position(|x| *x == m).unwrap_or(0)
}

/// The streamed size of `m`, if the streamer set one.
pub fn size_of(m: Material) -> Option<u32> {
    let s = SIZES.lock().unwrap_or_else(|p| p.into_inner())[slot(m)];
    (s > 0).then_some(s)
}

/// Use these sizes from now on (others keep theirs).
pub fn set_sizes(sizes: &[(Material, u32)]) {
    let mut table = SIZES.lock().unwrap_or_else(|p| p.into_inner());
    for &(m, s) in sizes {
        table[slot(m)] = s.clamp(MIN_SIZE, MAX_SIZE).next_power_of_two();
    }
}

/// Back to every material's own rule.
pub fn reset() {
    *SIZES.lock().unwrap_or_else(|p| p.into_inner()) = [0; N];
}

/// GPU bytes of one material's maps at `size` (base, metallic-roughness,
/// normal; RGBA8 with mips).
pub fn bytes(size: u32) -> u64 {
    size as u64 * size as u64 * 4 * 3 * 4 / 3
}

/// Bins of the histogram: one per stored step of r (8 bits).
const BINS: usize = 256;

/// What the GPU reported: per material, pixels by needed size.
#[derive(Clone)]
pub struct Feedback {
    /// Feedback pixels in all (covered or not).
    pub pixels: u64,
    /// log2 of the factor from the feedback picture to the 3D view (the
    /// view's pixels are smaller: they need that much more).
    pub scale_log2: f32,
    hist: Vec<[u64; BINS]>,
}

impl Feedback {
    pub fn empty(pixels: u64, scale_log2: f32) -> Feedback {
        Feedback { pixels, scale_log2, hist: vec![[0; BINS]; N] }
    }

    /// Decode the feedback picture (`texel_feedback` view, drawn at
    /// `1 / 2^scale_log2` of the view's size).
    pub fn read(frame: &Frame, scale_log2: f32) -> Feedback {
        let mut f = Feedback::empty(frame.rgb.len() as u64 / 3, scale_log2);
        for p in frame.rgb.chunks_exact(3) {
            if p[2] < 128 {
                continue;
            }
            let code = ((p[1] as f32 - 4.0) / 8.0).round();
            if code < 1.0 || code as usize >= N {
                continue;
            }
            f.hist[code as usize][p[0] as usize] += 1;
        }
        f
    }

    /// Add one pixel (tests): `m` needs a map of `need` texels across.
    pub fn add(&mut self, m: Material, need: f32, count: u64) {
        let r = ((need.max(1.0).log2() - self.scale_log2 - LOG2_LOW) / LOG2_SPAN * 255.0).round().clamp(0.0, 255.0);
        self.hist[slot(m)][r as usize] += count;
    }

    pub fn pixels_of(&self, m: Material) -> u64 {
        self.hist[slot(m)].iter().sum()
    }

    /// log2 of the map size the view needs at bin `b`.
    fn need_log2(&self, b: usize) -> f32 {
        LOG2_LOW + LOG2_SPAN * b as f32 / 255.0 + self.scale_log2
    }

    /// The map size (texels across) that gives `share` of `m`'s pixels one
    /// texel per pixel or more.
    pub fn need(&self, m: Material, share: f32) -> Option<f32> {
        let h = &self.hist[slot(m)];
        let total: u64 = h.iter().sum();
        if total == 0 {
            return None;
        }
        let want = (total as f64 * share as f64).ceil() as u64;
        let mut seen = 0;
        for (b, &n) in h.iter().enumerate() {
            seen += n;
            if seen >= want {
                return Some(self.need_log2(b).exp2());
            }
        }
        Some(self.need_log2(BINS - 1).exp2())
    }

    /// Pixels of `m` under 0.5 texel per pixel with a map of `size`.
    pub fn blurry(&self, m: Material, size: u32) -> u64 {
        self.needing_more_than(m, 2.0 * size as f32)
    }

    /// Pixels of `m` under one texel per pixel with a map of `size`: the
    /// ones a smaller map would show less of.
    pub fn short_of(&self, m: Material, size: u32) -> u64 {
        self.needing_more_than(m, size as f32)
    }

    fn needing_more_than(&self, m: Material, texels: f32) -> u64 {
        let limit = texels.log2();
        self.hist[slot(m)].iter().enumerate().filter(|(b, _)| self.need_log2(*b) > limit + 1e-4).map(|(_, n)| n).sum()
    }
}

/// One material's decision.
#[derive(Clone, Debug, Serialize, PartialEq)]
pub struct Decision {
    pub material: &'static str,
    /// Its pixels in the feedback picture and their share of it.
    pub pixels: u64,
    pub share: f32,
    /// Map size (texels across) that makes [`PERCENTILE`] of them sharp.
    pub need: f32,
    pub current: u32,
    /// What the material asks for, and what it gets (budget, hysteresis).
    pub wanted: u32,
    pub size: u32,
    /// Its pixels under 0.5 texel/px at `current` and at `size`.
    pub blurry_before: u64,
    pub blurry_after: u64,
}

/// The decisions for every material on screen. `current(m)` is the size
/// it has now; `budget` the bytes all the generated maps may take
/// (`in_use`: every material in the scene and its size now; the ones not
/// on screen keep theirs and count against it).
pub fn plan(feedback: &Feedback, in_use: &[(Material, u32)], budget: u64) -> Vec<Decision> {
    let mut out: Vec<Decision> = Vec::new();
    for &(m, current) in in_use {
        let pixels = feedback.pixels_of(m);
        let Some(need) = feedback.need(m, PERCENTILE).filter(|_| pixels >= MIN_PIXELS && !m.translucent()) else {
            continue;
        };
        let wanted = (need.ceil() as u32).clamp(MIN_SIZE, MAX_SIZE).next_power_of_two();
        // Grow at once; shrink only to half of what a quarter would do
        // (keeps a step of margin; no remaking for small moves).
        let size = if wanted >= current {
            wanted
        } else if wanted * 4 <= current {
            (wanted * 2).min(current)
        } else {
            current
        };
        out.push(Decision {
            material: m.id(),
            pixels,
            share: pixels as f32 / feedback.pixels.max(1) as f32,
            need,
            current,
            wanted,
            size,
            blurry_before: feedback.blurry(m, current),
            blurry_after: 0,
        });
    }
    // Over the budget: halve the map whose halving takes detail from the
    // fewest pixels per byte saved, until it fits (or all are at MIN_SIZE).
    let fixed: u64 = in_use
        .iter()
        .filter(|(m, _)| !out.iter().any(|d| d.material == m.id()))
        .map(|(_, s)| bytes(*s))
        .sum();
    let total = |out: &[Decision]| fixed + out.iter().map(|d| bytes(d.size)).sum::<u64>();
    while total(&out) > budget {
        let pick = out
            .iter()
            .enumerate()
            .filter(|(_, d)| d.size > MIN_SIZE)
            .map(|(i, d)| {
                let m = material(d.material);
                let lost = feedback.short_of(m, d.size / 2);
                let saved = bytes(d.size) - bytes(d.size / 2);
                (i, lost as f64 / saved as f64)
            })
            .min_by(|a, b| a.1.total_cmp(&b.1));
        let Some((i, _)) = pick else { break };
        out[i].size /= 2;
    }
    for d in &mut out {
        d.blurry_after = feedback.blurry(material(d.material), d.size);
    }
    out
}

fn material(id: &str) -> Material {
    Material::ALL.iter().copied().find(|m| m.id() == id).unwrap_or(Material::Plain)
}

/// The decisions that change a size.
pub fn changes(decisions: &[Decision]) -> Vec<(Material, u32)> {
    decisions.iter().filter(|d| d.size != d.current).map(|d| (material(d.material), d.size)).collect()
}

/// Materials the props use and their size now (from the props' JSON:
/// `"material":"<id>"`).
pub fn in_use<'a>(described: impl Iterator<Item = &'a str>) -> Vec<(Material, u32)> {
    let mut found: BTreeMap<usize, Material> = BTreeMap::new();
    for text in described {
        for (i, m) in Material::ALL.iter().enumerate() {
            if !m.is_plain() && !found.contains_key(&i) && text.contains(&format!("\"material\":\"{}\"", m.id())) {
                found.insert(i, *m);
            }
        }
    }
    found.into_values().map(|m| (m, m.texture_size())).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn needed_size_is_the_percentile_and_round_trips_through_the_bins() {
        let mut f = Feedback::empty(10_000, 2.0);
        // 900 pixels need 600 texels, 100 need 3000.
        f.add(Material::Plaster, 600.0, 900);
        f.add(Material::Plaster, 3000.0, 100);
        let n = f.need(Material::Plaster, 0.5).unwrap();
        assert!((n / 600.0 - 1.0).abs() < 0.05, "{n}");
        let n = f.need(Material::Plaster, 0.95).unwrap();
        assert!((n / 3000.0 - 1.0).abs() < 0.05, "{n}");
        assert_eq!(f.pixels_of(Material::Plaster), 1000);
        // At 1024 the 3000s are blurry (under 0.5 texel/px), at 2048 not.
        assert_eq!(f.blurry(Material::Plaster, 1024), 100);
        assert_eq!(f.blurry(Material::Plaster, 2048), 0);
    }

    #[test]
    fn grows_at_once_and_shrinks_only_with_margin() {
        let mut f = Feedback::empty(100_000, 2.0);
        f.add(Material::Plaster, 3000.0, 5000); // wants 4096
        f.add(Material::Wood, 700.0, 5000); // wants 1024, has 1024
        f.add(Material::Fabric, 200.0, 5000); // wants 256, has 512: kept
        f.add(Material::Concrete, 100.0, 5000); // wants 256, has 2048: 512
        f.add(Material::Leather, 3000.0, 3); // too few pixels: left alone
        let in_use = [
            (Material::Plaster, 2048),
            (Material::Wood, 1024),
            (Material::Fabric, 512),
            (Material::Concrete, 2048),
            (Material::Leather, 512),
        ];
        let d = plan(&f, &in_use, u64::MAX);
        let size = |id: &str| d.iter().find(|d| d.material == id).map(|d| d.size);
        assert_eq!(size("plaster"), Some(4096));
        assert_eq!(size("wood"), Some(1024));
        assert_eq!(size("fabric"), Some(512));
        assert_eq!(size("concrete"), Some(512));
        assert_eq!(size("leather"), None);
        assert_eq!(changes(&d), vec![(Material::Plaster, 4096), (Material::Concrete, 512)]);
    }

    #[test]
    fn over_budget_halves_what_takes_detail_from_the_fewest_pixels() {
        let mut f = Feedback::empty(100_000, 2.0);
        // Both want 4096; at 2048 every plaster pixel shows less (needs
        // 6000), of the wood's only the 2000 that need 2100.
        f.add(Material::Plaster, 6000.0, 20_000);
        f.add(Material::Wood, 1000.0, 18_000);
        f.add(Material::Wood, 2100.0, 2_000);
        let in_use = [(Material::Plaster, 1024), (Material::Wood, 1024)];
        let budget = bytes(4096) + bytes(2048);
        let d = plan(&f, &in_use, budget);
        let get = |id: &str| d.iter().find(|d| d.material == id).unwrap().clone();
        assert_eq!(get("plaster").size, 4096);
        assert_eq!(get("wood").size, 2048);
        assert_eq!(get("wood").blurry_after, 0, "2100 at 2048 is still over 0.5 texel/px");
        // Still short at the largest map is no reason to halve it first.
        let mut g = Feedback::empty(100_000, 2.0);
        g.add(Material::Plaster, 13_000.0, 20_000);
        g.add(Material::MetalPainted, 3000.0, 10_000);
        let d2 = plan(&g, &[(Material::Plaster, 2048), (Material::MetalPainted, 1024)], bytes(4096) + bytes(2048));
        let size = |id: &str| d2.iter().find(|d| d.material == id).unwrap().size;
        assert_eq!((size("plaster"), size("metal_painted")), (4096, 2048));
        // A budget nothing fits in: all go down to the smallest, no loop.
        let d = plan(&f, &in_use, 1);
        assert!(d.iter().all(|d| d.size == MIN_SIZE));
    }

    #[test]
    fn decodes_the_feedback_bytes() {
        // r: log2 need 4 + 12 r; g: code × 8 + 4; b: covered.
        let code = Material::ALL.iter().position(|m| *m == Material::Wood).unwrap() as u8;
        let r = ((10.0f32 - 4.0) / 12.0 * 255.0).round() as u8; // 1024 at the feedback size
        let frame = Frame {
            width: 3,
            height: 1,
            rgb: vec![r, code * 8 + 4 + 2, 255, r, code * 8 + 4 - 2, 255, 200, 50, 0],
            alpha: vec![255; 3],
            transparent: false,
        };
        let f = Feedback::read(&frame, 2.0);
        assert_eq!(f.pixels, 3);
        assert_eq!(f.pixels_of(Material::Wood), 2);
        let n = f.need(Material::Wood, 1.0).unwrap();
        assert!((n / 4096.0 - 1.0).abs() < 0.05, "{n}");
    }

    #[test]
    fn finds_the_materials_props_use() {
        let a = r#"{"parts":[{"material":"wood"},{"material":"plaster"}]}"#;
        let b = r#"{"parts":[{"material":"wood_dark"}]}"#;
        let found: Vec<&str> = in_use([a, b].into_iter()).iter().map(|(m, _)| m.id()).collect();
        assert_eq!(found, ["wood", "wood_dark", "plaster"]);
    }
}
