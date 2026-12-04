//! Compares a material's normal map with **real measured surfaces**, size
//! band by size band, and grades it 優秀 / 合格 / 不合格.
//!
//! Why bands: a surface reads as real when it has the right amount of tilt
//! at every size that is visible — the 0.3 mm grain, the 2 mm stipple, the
//! 20 mm waviness. One average tilt cannot tell a fine roller stipple from
//! coarse lumps of the same depth, and cannot tell "detailed enough" from
//! "one blurry noise octave". So each map is split into octave bands of
//! wavelength (a Laplacian pyramid of its slope field) and every band's RMS
//! slope is compared with the same band of a reference.
//!
//! References (`features/normal-references.json`, every number with its
//! source and derivation; see `features/NORMAL_REFERENCES.md`):
//! - `scan`: a photogrammetry normal map whose real size is known (Poly
//!   Haven publishes it in mm). Measured with
//!   `normal-audit --measure-scan <img> --size-mm <mm> --material <id> ...`;
//!   only the measured numbers go into the repo, not the image.
//! - `literature`: a band profile derived from a published measurement
//!   (e.g. orange-peel amplitude), with the derivation written next to it.
//!
//! Grading, per material and per band that is visible from the nearest
//! camera (wavelength ≥ 2 pixels) and that the reference covers:
//! - the real envelope is [min, max] of the references in that band,
//!   widened to at least their geometric mean ÷/× [`SAMPLE_SPREAD`];
//! - 優秀: every visible band inside the envelope;
//! - 合格: no band farther than another [`SAMPLE_SPREAD`] outside it;
//! - 不合格: otherwise. A band the map has no detail in (finer than its
//!   texels) counts as zero — that is the "not detailed enough" case.

use serde::{Deserialize, Serialize};

use crate::texgen::{self, Material};

/// Octave band centres (wavelength, mm) every spectrum is resampled to.
pub const BANDS_MM: [f32; 12] = [0.125, 0.25, 0.5, 1.0, 2.0, 4.0, 8.0, 16.0, 32.0, 64.0, 128.0, 256.0];

/// How different two real samples of the same kind of surface are: the
/// two painted drywall samples Nanovea measured (ISO 25178, ST500 optical
/// profilometer) have Sq 0.087 mm and 0.155 mm, a ratio of 1.78. Used as
/// the width of the real envelope when only one reference exists, and as
/// the step from 合格 to 不合格 outside the envelope.
pub const SAMPLE_SPREAD: f32 = 1.78;

/// RMS slope (tangent of the tilt) per octave band of wavelength.
/// `sx`, `sy`: slope fields (w × h, tiling); `texel_mm`: size of a texel.
/// Returns [centre wavelength mm, rms slope]. `skip_finest`: drop the
/// finest pyramid level (2–4 texels) — for scans, where JPEG noise lives
/// there; our own maps are exact, so they keep it.
pub fn slope_spectrum(sx: &[f32], sy: &[f32], w: usize, h: usize, texel_mm: f32, skip_finest: bool) -> Vec<[f32; 2]> {
    let (mut x, mut y, mut w, mut h, mut t) = (sx.to_vec(), sy.to_vec(), w, h, texel_mm);
    let mut out = Vec::new();
    let mut level = 0;
    while w >= 4 && h >= 4 {
        let (lw, lh) = (w / 2, h / 2);
        let mut lx = vec![0.0f32; lw * lh];
        let mut ly = vec![0.0f32; lw * lh];
        for j in 0..lh {
            for i in 0..lw {
                let a = (2 * j) * w + 2 * i;
                let b = a + w;
                lx[j * lw + i] = 0.25 * (x[a] + x[a + 1] + x[b] + x[b + 1]);
                ly[j * lw + i] = 0.25 * (y[a] + y[a + 1] + y[b] + y[b + 1]);
            }
        }
        if level > 0 || !skip_finest {
            // Band = this level minus the coarser one, upsampled bilinearly.
            let up = |l: &[f32], fx: f32, fy: f32| {
                let (fx, fy) = (fx - 0.5, fy - 0.5);
                let (x0, y0) = (fx.floor(), fy.floor());
                let (ax, ay) = (fx - x0, fy - y0);
                let wrap = |v: f32, n: usize| (v as i64).rem_euclid(n as i64) as usize;
                let (i0, i1, j0, j1) = (wrap(x0, lw), wrap(x0 + 1.0, lw), wrap(y0, lh), wrap(y0 + 1.0, lh));
                let r0 = l[j0 * lw + i0] * (1.0 - ax) + l[j0 * lw + i1] * ax;
                let r1 = l[j1 * lw + i0] * (1.0 - ax) + l[j1 * lw + i1] * ax;
                r0 * (1.0 - ay) + r1 * ay
            };
            let mut sum = 0.0f64;
            for j in 0..lh * 2 {
                for i in 0..lw * 2 {
                    let (fx, fy) = ((i as f32 + 0.5) * 0.5, (j as f32 + 0.5) * 0.5);
                    let bx = x[j * w + i] - up(&lx, fx, fy);
                    let by = y[j * w + i] - up(&ly, fx, fy);
                    sum += (bx * bx + by * by) as f64;
                }
            }
            out.push([2.0f32.sqrt() * 2.0 * t, (sum / (lw * lh * 4) as f64).sqrt() as f32]);
        }
        x = lx;
        y = ly;
        w = lw;
        h = lh;
        t *= 2.0;
        level += 1;
    }
    out
}

/// The spectrum at a wavelength (log-log interpolation), `None` outside it.
pub fn at(spectrum: &[[f32; 2]], mm: f32) -> Option<f32> {
    let first = spectrum.first()?;
    let last = spectrum.last()?;
    // Half an octave past either end still counts as that end's band
    // (a level's centre falls between two fixed band centres).
    if mm < first[0] / std::f32::consts::SQRT_2 || mm > last[0] * std::f32::consts::SQRT_2 {
        return None;
    }
    if mm <= first[0] {
        return Some(first[1]);
    }
    for p in spectrum.windows(2) {
        if mm <= p[1][0] {
            let a = ((mm / p[0][0]).ln() / (p[1][0] / p[0][0]).ln()).clamp(0.0, 1.0);
            let (l0, l1) = (p[0][1].max(1e-9).ln(), p[1][1].max(1e-9).ln());
            return Some((l0 + (l1 - l0) * a).exp());
        }
    }
    Some(last[1])
}

/// Resamples a spectrum to [`BANDS_MM`] (bands it does not cover dropped).
pub fn to_bands(spectrum: &[[f32; 2]]) -> Vec<[f32; 2]> {
    BANDS_MM.iter().filter_map(|&b| at(spectrum, b).map(|v| [b, v])).collect()
}

/// A material's own normal map at scale 1: (texel mm, band spectrum).
pub fn material_spectrum(m: Material, size: u32) -> (f32, Vec<[f32; 2]>) {
    let (h, bump) = texgen::height_field(m, size);
    let n = size as usize;
    let at = |x: usize, y: usize| h[(y % n) * n + (x % n)];
    let mut sx = vec![0.0; n * n];
    let mut sy = vec![0.0; n * n];
    for y in 0..n {
        for x in 0..n {
            sx[y * n + x] = (at(x + 1, y) - at(x + n - 1, y)) * 0.5 * bump;
            sy[y * n + x] = (at(x, y + 1) - at(x, y + n - 1)) * 0.5 * bump;
        }
    }
    let texel_mm = m.tile_metres() * 1000.0 / size as f32;
    (texel_mm, slope_spectrum(&sx, &sy, n, n, texel_mm, false))
}

/// A tangent-space normal map image (OpenGL or DirectX green: the sign
/// does not matter for RMS) covering `size_mm` across its width.
pub fn scan_spectrum(img: &image::RgbImage, size_mm: f32) -> Vec<[f32; 2]> {
    let (w, h) = (img.width() as usize, img.height() as usize);
    let mut sx = vec![0.0; w * h];
    let mut sy = vec![0.0; w * h];
    for (i, p) in img.pixels().enumerate() {
        let n = [p[0] as f32 / 127.5 - 1.0, p[1] as f32 / 127.5 - 1.0, p[2] as f32 / 127.5 - 1.0];
        let z = n[2].max(0.05);
        sx[i] = -n[0] / z;
        sy[i] = -n[1] / z;
    }
    slope_spectrum(&sx, &sy, w, h, size_mm / w as f32, true)
}

/// One real reference for a material.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Reference {
    /// `texgen` material id it is the reference for.
    pub material: String,
    /// Short name (scan asset name or publication).
    pub name: String,
    /// `scan` or `literature`.
    pub kind: String,
    /// Who published it, and the link.
    pub source: String,
    pub url: String,
    #[serde(default)]
    pub license: String,
    /// Scans: the real width of the image (mm) and which file was measured.
    #[serde(default)]
    pub size_mm: Option<f32>,
    #[serde(default)]
    pub image: Option<String>,
    /// How the numbers were obtained (literature: the derivation).
    pub derivation: String,
    /// Why this surface stands for the material (what it looks like).
    #[serde(default)]
    pub note: String,
    /// [wavelength mm, rms slope] on [`BANDS_MM`].
    pub bands: Vec<[f32; 2]>,
}

#[derive(Debug, Default, Serialize, Deserialize)]
pub struct References {
    pub references: Vec<Reference>,
}

impl References {
    pub fn load(path: &std::path::Path) -> References {
        std::fs::read_to_string(path).ok().and_then(|s| serde_json::from_str(&s).ok()).unwrap_or_default()
    }
    pub fn for_material(&self, id: &str) -> Vec<&Reference> {
        self.references.iter().filter(|r| r.material == id).collect()
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize)]
pub enum Grade {
    #[serde(rename = "不合格")]
    Fail,
    #[serde(rename = "合格")]
    Pass,
    #[serde(rename = "優秀")]
    Excellent,
}

impl Grade {
    pub fn zh(self) -> &'static str {
        match self {
            Grade::Excellent => "優秀",
            Grade::Pass => "合格",
            Grade::Fail => "不合格",
        }
    }
}

/// One band of a comparison.
#[derive(Debug, Clone, Serialize)]
pub struct BandCheck {
    pub mm: f32,
    /// Ours, and the real envelope (rms slope, degrees for reading).
    pub ours_deg: f32,
    pub real_deg: [f32; 2],
    /// How far outside the envelope, as a ratio (1 = inside).
    pub off: f32,
}

#[derive(Debug, Clone, Serialize)]
pub struct Comparison {
    pub grade: Grade,
    pub references: Vec<String>,
    pub bands: Vec<BandCheck>,
    /// Bands not judged because they are smaller than 2 pixels from the
    /// nearest camera (mm), or longer than half a repeat of the map.
    pub invisible_below_mm: f32,
    pub repeat_above_mm: f32,
}

/// Compares `ours` (on [`BANDS_MM`], already at the size it is drawn) with
/// the references; bands below `min_visible_mm` are not judged, nor bands
/// above `max_mm` (half of one repeat of the map: waves that long cannot
/// be in a tiling map; on a real object they come from its shape).
pub fn compare(ours: &[[f32; 2]], refs: &[&Reference], min_visible_mm: f32, max_mm: f32) -> Option<Comparison> {
    if refs.is_empty() {
        return None;
    }
    let deg = |s: f32| s.atan().to_degrees();
    let mut bands = Vec::new();
    for &b in BANDS_MM.iter().filter(|&&b| b >= min_visible_mm && b <= max_mm) {
        let vals: Vec<f32> = refs.iter().filter_map(|r| r.bands.iter().find(|p| (p[0] - b).abs() < 1e-3 * b).map(|p| p[1])).collect();
        if vals.is_empty() {
            continue;
        }
        // At least as wide as one sample's spread around their geometric
        // mean: two scans of near-identical boards are not the whole range
        // of real boards.
        let g = (vals.iter().map(|v| v.max(1e-9).ln()).sum::<f32>() / vals.len() as f32).exp();
        let lo = vals.iter().cloned().fold(f32::MAX, f32::min).min(g / SAMPLE_SPREAD);
        let hi = vals.iter().cloned().fold(0.0, f32::max).max(g * SAMPLE_SPREAD);
        // No detail at this size in our map: finer than its texels.
        let o = ours.iter().find(|p| (p[0] - b).abs() < 1e-3 * b).map(|p| p[1]).unwrap_or(0.0);
        let off = if o > hi { o / hi } else if o < lo { lo / o.max(1e-9) } else { 1.0 };
        bands.push(BandCheck { mm: b, ours_deg: deg(o), real_deg: [deg(lo), deg(hi)], off });
    }
    if bands.is_empty() {
        return None;
    }
    let worst = bands.iter().map(|b| b.off).fold(1.0, f32::max);
    let grade = if worst <= 1.0 + 1e-4 {
        Grade::Excellent
    } else if worst <= SAMPLE_SPREAD {
        Grade::Pass
    } else {
        Grade::Fail
    };
    Some(Comparison { grade, references: refs.iter().map(|r| format!("{}（{}）", r.name, r.kind)).collect(), bands, invisible_below_mm: min_visible_mm, repeat_above_mm: max_mm })
}

/// Shifts a scale-1 spectrum to the size it is drawn at (`texture_scale`
/// shrinks the pattern; slopes are unchanged) and resamples to bands.
pub fn drawn_bands(spectrum: &[[f32; 2]], texture_scale: f32) -> Vec<[f32; 2]> {
    let s: Vec<[f32; 2]> = spectrum.iter().map(|p| [p[0] / texture_scale, p[1]]).collect();
    to_bands(&s)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A sine of wavelength L texels puts its energy in the band at L.
    #[test]
    fn a_sine_lands_in_its_band() {
        let n = 256;
        for period in [8.0f32, 16.0, 32.0] {
            let k = std::f32::consts::TAU / period;
            let a = 0.1;
            let mut sx = vec![0.0; n * n];
            let sy = vec![0.0; n * n];
            for y in 0..n {
                for x in 0..n {
                    sx[y * n + x] = a * (k * x as f32).cos();
                }
            }
            let s = slope_spectrum(&sx, &sy, n, n, 1.0, true);
            let peak = s.iter().cloned().fold([0.0, 0.0], |m, p| if p[1] > m[1] { p } else { m });
            let ratio = peak[0] / period;
            assert!((0.6..1.7).contains(&ratio), "period {period}: peak at {:?} in {s:?}", peak);
            // Most of the sine's rms (a/√2) is in that band.
            assert!(peak[1] > 0.5 * a / 2f32.sqrt(), "{s:?}");
        }
    }

    #[test]
    fn grading_envelope() {
        let r = Reference {
            material: "plaster".into(),
            name: "t".into(),
            kind: "scan".into(),
            source: String::new(),
            url: String::new(),
            license: String::new(),
            size_mm: None,
            image: None,
            derivation: String::new(),
            note: String::new(),
            bands: vec![[1.0, 0.1], [2.0, 0.1]],
        };
        let refs = [&r];
        let g = |a: f32, b: f32| compare(&[[1.0, a], [2.0, b]], &refs, 0.0, 1e9).unwrap().grade;
        assert_eq!(g(0.1, 0.12), Grade::Excellent);
        assert_eq!(g(0.1, 0.25), Grade::Pass);
        assert_eq!(g(0.1, 0.5), Grade::Fail);
        // No detail at 1 mm at all: not detailed enough.
        assert_eq!(compare(&[[2.0, 0.1]], &refs, 0.0, 1e9).unwrap().grade, Grade::Fail);
        // Too small to see from the camera: only 2 mm judged.
        assert_eq!(compare(&[[2.0, 0.1]], &refs, 1.5, 1e9).unwrap().grade, Grade::Excellent);
    }
}

