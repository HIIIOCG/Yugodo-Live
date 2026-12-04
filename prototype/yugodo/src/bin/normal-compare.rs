//! Side-by-side swatches: each material's normal map next to the real scans
//! it is graded against, lit the same way, at the size one screen pixel
//! covers from the nearest camera ("what it looks like from there").
//!
//! ```text
//! cargo run --release --bin normal-compare -- <settings.json> --scans <dir> [--out <dir>] [--tag <name>]
//! ```
//! `--scans`: the folder holding the scan images named in
//! `references/normal.json` (`image`). Writes `<out>/<tag>/<material>.png`
//! (ours) and `<out>/scan/<asset>.png`, plus `<out>/<tag>/bands.json` (the
//! grade and per-band numbers), for a contact sheet.

use std::path::PathBuf;

use yugodo::feature::Feature;
use yugodo::normal_audit::{self, pixel};
use yugodo::normal_ref::{References, compare, drawn_bands, material_spectrum};
use yugodo::texgen::{self, Material};

/// Swatch size (px).
const N: usize = 320;
/// Supersamples per axis per swatch pixel (box filter = one screen pixel).
const SS: usize = 4;

/// A tiling slope field (texel units: slope per texel is unitless).
struct Field {
    sx: Vec<f32>,
    sy: Vec<f32>,
    w: usize,
    h: usize,
    texel_mm: f32,
}

impl Field {
    fn at(&self, x_mm: f32, y_mm: f32) -> (f32, f32) {
        let (fx, fy) = (x_mm / self.texel_mm - 0.5, y_mm / self.texel_mm - 0.5);
        let (x0, y0) = (fx.floor(), fy.floor());
        let (ax, ay) = (fx - x0, fy - y0);
        let wrap = |v: f32, n: usize| (v as i64).rem_euclid(n as i64) as usize;
        let (i0, i1, j0, j1) = (wrap(x0, self.w), wrap(x0 + 1.0, self.w), wrap(y0, self.h), wrap(y0 + 1.0, self.h));
        let l = |f: &[f32]| {
            let r0 = f[j0 * self.w + i0] * (1.0 - ax) + f[j0 * self.w + i1] * ax;
            let r1 = f[j1 * self.w + i0] * (1.0 - ax) + f[j1 * self.w + i1] * ax;
            r0 * (1.0 - ay) + r1 * ay
        };
        (l(&self.sx), l(&self.sy))
    }

    /// Lit swatch: grey card, light from upper left at 40° above the
    /// surface (raking enough to show relief, like a lamp beside a wall).
    fn swatch(&self, px_mm: f32) -> image::GrayImage {
        let l = glam::Vec3::new(-0.55, 0.45, 0.70).normalize();
        image::GrayImage::from_fn(N as u32, N as u32, |x, y| {
            let mut sum = 0.0;
            for sj in 0..SS {
                for si in 0..SS {
                    let xm = (x as f32 + (si as f32 + 0.5) / SS as f32) * px_mm;
                    let ym = (y as f32 + (sj as f32 + 0.5) / SS as f32) * px_mm;
                    let (sx, sy) = self.at(xm, ym);
                    let n = glam::Vec3::new(-sx, sy, 1.0).normalize();
                    sum += 0.12 + 0.88 * n.dot(l).max(0.0) / l.z;
                }
            }
            let v = (sum / (SS * SS) as f32 * 0.55).clamp(0.0, 1.0);
            image::Luma([(v.powf(1.0 / 2.2) * 255.0) as u8])
        })
    }
}

fn ours(m: Material, scale: f32) -> Field {
    let size = m.texture_size();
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
    Field { sx, sy, w: n, h: n, texel_mm: m.tile_metres() * 1000.0 / size as f32 / scale }
}

fn scan(img: &image::RgbImage, size_mm: f32) -> Field {
    let (w, h) = (img.width() as usize, img.height() as usize);
    let mut sx = vec![0.0; w * h];
    let mut sy = vec![0.0; w * h];
    for (i, p) in img.pixels().enumerate() {
        let n = [p[0] as f32 / 127.5 - 1.0, p[1] as f32 / 127.5 - 1.0, p[2] as f32 / 127.5 - 1.0];
        let z = n[2].max(0.05);
        sx[i] = -n[0] / z;
        // OpenGL green is +v up; image rows go down.
        sy[i] = n[1] / z;
    }
    Field { sx, sy, w, h, texel_mm: size_mm / w as f32 }
}

fn main() {
    let mut args = std::env::args().skip(1);
    let (mut input, mut scans, mut tag) = (None, None, "now".to_string());
    let mut out = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("target").join("out").join("normal-compare");
    let refs_path = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("references").join("normal.json");
    while let Some(a) = args.next() {
        match a.as_str() {
            "--scans" => scans = args.next().map(PathBuf::from),
            "--out" => out = PathBuf::from(args.next().unwrap()),
            "--tag" => tag = args.next().unwrap(),
            _ => input = Some(PathBuf::from(a)),
        }
    }
    let (Some(input), Some(scans)) = (input, scans) else {
        eprintln!("usage: normal-compare <settings.json> --scans <dir> [--out <dir>] [--tag <name>]");
        std::process::exit(2);
    };
    let v: serde_json::Value = serde_json::from_str(&std::fs::read_to_string(&input).unwrap()).unwrap();
    let features: Vec<Feature> = v["features"].as_array().unwrap().iter().filter_map(|f| serde_json::from_value(f.clone()).ok()).collect();
    let view = normal_audit::View::from_settings(&v);
    let refs = References::load(&refs_path);
    let report = normal_audit::audit_with(&features, &view, &refs);
    std::fs::create_dir_all(out.join(&tag)).unwrap();
    std::fs::create_dir_all(out.join("scan")).unwrap();
    let mut rows = Vec::new();
    for m in Material::ALL {
        // The use with the most parts: what the scene mostly shows.
        let Some(row) = report.materials.iter().filter(|r| r.material == m.id()).max_by_key(|r| r.parts) else { continue };
        let scan_refs: Vec<_> = refs.for_material(m.id()).into_iter().filter(|r| r.kind == "scan").collect();
        if scan_refs.is_empty() {
            continue;
        }
        let px_mm = pixel(row.nearest_m) * 1000.0;
        let field = ours(m, row.texture_scale);
        field.swatch(px_mm).save(out.join(&tag).join(format!("{}.png", m.id()))).unwrap();
        let mut names = Vec::new();
        for r in &scan_refs {
            let (Some(file), Some(size)) = (&r.image, r.size_mm) else { continue };
            let img = image::open(scans.join(file)).unwrap().to_rgb8();
            scan(&img, size).swatch(px_mm).save(out.join("scan").join(format!("{}__{}.png", m.id(), r.name))).unwrap();
            names.push(r.name.clone());
        }
        // Grade over all bands visible at this distance.
        let spec = material_spectrum(m, m.texture_size()).1;
        let all = refs.for_material(m.id());
        let c = compare(&drawn_bands(&spec, row.texture_scale), &all, 2.0 * px_mm, m.tile_metres() * 1000.0 / row.texture_scale / 2.0);
        rows.push(serde_json::json!({
            "material": m.id(),
            "texture_scale": row.texture_scale,
            "parts": row.parts,
            "nearest_m": row.nearest_m,
            "px_mm": px_mm,
            "swatch_mm": px_mm * N as f32,
            "scans": names,
            "grade": c.as_ref().map(|c| c.grade.zh()),
            "bands": c.map(|c| c.bands),
        }));
        eprintln!("{}: ×{} {} px {:.2} mm", m.id(), row.texture_scale, rows.last().unwrap()["grade"], px_mm);
    }
    std::fs::write(out.join(&tag).join("bands.json"), serde_json::to_string_pretty(&rows).unwrap()).unwrap();
    eprintln!("{}", out.display());
}
