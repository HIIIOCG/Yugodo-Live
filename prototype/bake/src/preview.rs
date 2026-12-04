//! Pictures for checking a bake: the lightmap atlas as a PNG, and (see
//! [`render`]) the scene drawn with the bake applied.

use std::path::Path;

use glam::Vec3;

use crate::bake::Lightmap;

/// ACES filmic fit (Narkowicz 2015), then sRGB.
pub fn tone_map(c: Vec3) -> [u8; 3] {
    let (a, b, cc, d, e) = (2.51, 0.03, 2.43, 0.59, 0.14);
    let t = (c * (c * a + b)) / (c * (c * cc + d) + e);
    let s = |x: f32| {
        let x = x.clamp(0.0, 1.0);
        let v = if x <= 0.003_130_8 { x * 12.92 } else { 1.055 * x.powf(1.0 / 2.4) - 0.055 };
        (v * 255.0 + 0.5) as u8
    };
    [s(t.x), s(t.y), s(t.z)]
}

/// The atlas with tone mapping: `exposure` scales the stored irradiance/pi
/// (use `pi / sun illuminance` so a white sunlit surface shows as 1).
/// Unused atlas space is dark blue.
pub fn lightmap_png(map: &Lightmap, exposure: f32, path: &Path) -> Result<(), String> {
    let mut img = image::RgbImage::new(map.width, map.height);
    for y in 0..map.height {
        for x in 0..map.width {
            let a = map.texels[(y * map.width + x) as usize][3];
            let px = if a == 0 { [10, 12, 40] } else { tone_map(map.get(x, y) * exposure) };
            img.put_pixel(x, y, image::Rgb(px));
        }
    }
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir).map_err(|e| e.to_string())?;
    }
    img.save(path).map_err(|e| format!("{}: {e}", path.display()))
}
