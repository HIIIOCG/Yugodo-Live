//! RGB frames and rotated square crops ("regions of interest").
//!
//! A [`Roi`] is a square in the image with its own axes. Sampling it gives
//! the model's input; mapping model coordinates back through the same `Roi`
//! puts landmarks into image pixels. One mapping both ways replaces
//! crop + pad + rotate + resize.

use glam::Vec2;

/// One RGB24 frame, rows top to bottom.
#[derive(Clone, Debug)]
pub struct Frame {
    pub width: u32,
    pub height: u32,
    pub rgb: Vec<u8>,
}

impl Frame {
    /// A black frame.
    pub fn black(width: u32, height: u32) -> Self {
        Self {
            width,
            height,
            rgb: vec![0; width as usize * height as usize * 3],
        }
    }

    /// Channel `c` of pixel `(x, y)`, or 0 outside the frame.
    #[inline]
    fn at(&self, x: i64, y: i64, c: usize) -> f32 {
        if x < 0 || y < 0 || x >= self.width as i64 || y >= self.height as i64 {
            return 0.0;
        }
        self.rgb[(y as usize * self.width as usize + x as usize) * 3 + c] as f32
    }

    /// Bilinear sample at image position `p` (pixel centres at `i + 0.5`).
    /// Outside the frame counts as black.
    fn bilinear(&self, p: Vec2) -> [f32; 3] {
        let x = p.x - 0.5;
        let y = p.y - 0.5;
        let x0 = x.floor();
        let y0 = y.floor();
        let fx = x - x0;
        let fy = y - y0;
        let (x0, y0) = (x0 as i64, y0 as i64);
        let mut out = [0.0; 3];
        for (c, slot) in out.iter_mut().enumerate() {
            let top = self.at(x0, y0, c) * (1.0 - fx) + self.at(x0 + 1, y0, c) * fx;
            let bottom = self.at(x0, y0 + 1, c) * (1.0 - fx) + self.at(x0 + 1, y0 + 1, c) * fx;
            *slot = top * (1.0 - fy) + bottom * fy;
        }
        out
    }
}

/// A rotated square region of the image.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Roi {
    /// Centre in image pixels.
    pub center: Vec2,
    /// Side length in image pixels.
    pub side: f32,
    /// Image direction of the crop's +x (unit).
    pub ex: Vec2,
    /// Image direction of the crop's +y (unit, "down" in the crop).
    pub ey: Vec2,
}

impl Roi {
    /// Square aligned with the image axes.
    pub fn axis_aligned(center: Vec2, side: f32) -> Self {
        Self {
            center,
            side,
            ex: Vec2::X,
            ey: Vec2::Y,
        }
    }

    /// The whole frame, letterboxed into a square (as the detectors expect).
    pub fn letterbox(width: u32, height: u32) -> Self {
        Self::axis_aligned(
            Vec2::new(width as f32, height as f32) * 0.5,
            width.max(height) as f32,
        )
    }

    /// Square whose "up" (crop −y) points along image direction `up`.
    pub fn rotated(center: Vec2, side: f32, up: Vec2) -> Self {
        let d = up.normalize_or(Vec2::NEG_Y);
        Self {
            center,
            side,
            ex: Vec2::new(-d.y, d.x),
            ey: -d,
        }
    }

    /// Crop coordinates `(u, v)` in a crop of `n` pixels to image pixels.
    #[inline]
    pub fn to_image(&self, u: f32, v: f32, n: f32) -> Vec2 {
        self.center + self.ex * ((u / n - 0.5) * self.side) + self.ey * ((v / n - 0.5) * self.side)
    }

    /// Image pixels to crop coordinates in a crop of `n` pixels.
    pub fn to_crop(&self, p: Vec2, n: f32) -> Vec2 {
        let d = p - self.center;
        Vec2::new(
            d.dot(self.ex) / self.side + 0.5,
            d.dot(self.ey) / self.side + 0.5,
        ) * n
    }

    /// A vector given in crop axes (x right, y down), turned into image axes.
    #[inline]
    pub fn rotate_to_image(&self, v: Vec2) -> Vec2 {
        self.ex * v.x + self.ey * v.y
    }

    /// Corners in image pixels, clockwise from the crop's top-left.
    pub fn corners(&self) -> [Vec2; 4] {
        [(0.0, 0.0), (1.0, 0.0), (1.0, 1.0), (0.0, 1.0)].map(|(u, v)| self.to_image(u, v, 1.0))
    }
}

/// Tensor memory layout of a model input.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Layout {
    /// `[1, height, width, 3]`
    Nhwc,
    /// `[1, 3, height, width]`
    Nchw,
}

/// Sample `roi` into an `n`×`n` RGB tensor, each channel mapped as
/// `value / 255 * scale + offset`. When the crop shrinks the image, several
/// bilinear samples are averaged per output pixel (up to 4×4) to limit
/// aliasing.
pub fn sample(
    frame: &Frame,
    roi: &Roi,
    n: usize,
    layout: Layout,
    scale: f32,
    offset: f32,
) -> Vec<f32> {
    let per_pixel = roi.side / n as f32;
    let k = (per_pixel.ceil() as usize).clamp(1, 4);
    let weight = 1.0 / (k * k) as f32;
    let nf = n as f32;
    let plane = n * n;
    let mut out = vec![0.0f32; plane * 3];
    for v in 0..n {
        for u in 0..n {
            let mut sum = [0.0f32; 3];
            for sy in 0..k {
                for sx in 0..k {
                    let cu = u as f32 + (sx as f32 + 0.5) / k as f32;
                    let cv = v as f32 + (sy as f32 + 0.5) / k as f32;
                    let px = frame.bilinear(roi.to_image(cu, cv, nf));
                    for c in 0..3 {
                        sum[c] += px[c];
                    }
                }
            }
            for (c, total) in sum.iter().enumerate() {
                let value = total * weight / 255.0 * scale + offset;
                let index = match layout {
                    Layout::Nhwc => (v * n + u) * 3 + c,
                    Layout::Nchw => c * plane + v * n + u,
                };
                out[index] = value;
            }
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn roi_maps_both_ways() {
        let roi = Roi::rotated(Vec2::new(100.0, 80.0), 50.0, Vec2::new(1.0, -1.0));
        for p in [
            Vec2::new(0.0, 0.0),
            Vec2::new(256.0, 17.0),
            Vec2::new(128.0, 128.0),
        ] {
            let back = roi.to_crop(roi.to_image(p.x, p.y, 256.0), 256.0);
            assert!((back - p).length() < 1e-3, "{p} -> {back}");
        }
        // The crop centre is the ROI centre; crop "up" is the requested direction.
        assert!((roi.to_image(128.0, 128.0, 256.0) - roi.center).length() < 1e-4);
        let up = roi.to_image(128.0, 0.0, 256.0) - roi.center;
        assert!(up.normalize().dot(Vec2::new(1.0, -1.0).normalize()) > 0.9999);
    }

    #[test]
    fn upright_roi_is_axis_aligned() {
        let roi = Roi::rotated(Vec2::ZERO, 10.0, Vec2::NEG_Y);
        assert_eq!(roi.ex, Vec2::X);
        assert_eq!(roi.ey, Vec2::Y);
    }

    #[test]
    fn sampling_layouts_and_padding() {
        // 2x1 frame: red pixel, green pixel.
        let frame = Frame {
            width: 2,
            height: 1,
            rgb: vec![255, 0, 0, 0, 255, 0],
        };
        let roi = Roi::letterbox(2, 1); // side 2, centred: top and bottom rows padded black
        let nhwc = sample(&frame, &roi, 2, Layout::Nhwc, 1.0, 0.0);
        let nchw = sample(&frame, &roi, 2, Layout::Nchw, 2.0, -1.0);
        assert_eq!(nhwc.len(), 12);
        // Row 0 covers y in [-0.5, 0.5]: half black, half the image row.
        assert!(nhwc[0] > 0.2 && nhwc[0] < 0.8, "{}", nhwc[0]);
        // Same pixel, other layout and range.
        assert!((nchw[0] - (nhwc[0] * 2.0 - 1.0)).abs() < 1e-6);
        // Green channel of the left pixel is darker than of the right pixel.
        assert!(nhwc[1] < nhwc[4]);
    }
}
