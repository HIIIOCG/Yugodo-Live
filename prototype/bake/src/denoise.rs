//! Lightmap clean-up on the CPU: an edge-aware a-trous filter in atlas
//! space, and dilation into the gutters so bilinear filtering and mips do
//! not pull in black at chart edges (seams).

use glam::Vec3;

use crate::raster::{Atlas, EMPTY};

/// Filter strength for one kind of light.
#[derive(Clone, Copy, Debug)]
pub struct Filter {
    /// Tap spacing per iteration (texels).
    pub steps: &'static [u32],
    /// Relative luminance difference that halves a tap's weight. Large
    /// values blur freely (smooth indirect light); small values keep edges
    /// (shadow borders).
    pub luminance: f32,
    /// World distance (meters) at which a tap's weight falls to 1/e^0.5:
    /// keeps the blur from spreading small light pools at low texel
    /// densities.
    pub reach: f32,
}

pub const INDIRECT: Filter = Filter { steps: &[1, 2, 4, 8], luminance: 1.5, reach: 0.15 };
pub const DIRECT: Filter = Filter { steps: &[1], luminance: 0.35, reach: 0.03 };

const KERNEL: [f32; 5] = [1.0 / 16.0, 1.0 / 4.0, 3.0 / 8.0, 1.0 / 4.0, 1.0 / 16.0];

fn luminance(c: Vec3) -> f32 {
    c.dot(Vec3::new(0.2126, 0.7152, 0.0722))
}

fn rows<T: Send>(height: u32, f: impl Fn(u32) -> T + Sync) -> Vec<T> {
    let threads = std::thread::available_parallelism().map(|n| n.get()).unwrap_or(4).min(32);
    let next = std::sync::atomic::AtomicU32::new(0);
    let mut out: Vec<(u32, T)> = std::thread::scope(|s| {
        let handles: Vec<_> = (0..threads)
            .map(|_| {
                let (next, f) = (&next, &f);
                s.spawn(move || {
                    let mut mine = Vec::new();
                    loop {
                        let y = next.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                        if y >= height {
                            break;
                        }
                        mine.push((y, f(y)));
                    }
                    mine
                })
            })
            .collect();
        handles.into_iter().flat_map(|h| h.join().expect("filter thread")).collect()
    });
    out.sort_by_key(|(y, _)| *y);
    out.into_iter().map(|(_, v)| v).collect()
}

/// Filters `values` (one per atlas texel) where `use_texel` is set. Taps
/// must be in the same chart, face the same way and lie on the same plane.
pub fn atrous(values: &mut [Vec3], atlas: &Atlas, use_texel: &[bool], filter: Filter) {
    let (w, h) = (atlas.width as i64, atlas.height as i64);
    // World size of a texel, estimated per texel from its neighbours is
    // overkill; the plane test uses a fixed tolerance relative to the
    // tap distance instead.
    for &step in filter.steps {
        let src = values.to_vec();
        let new_rows = rows(atlas.height, |y| {
            let mut row = Vec::with_capacity(w as usize);
            for x in 0..w {
                let i = (y as i64 * w + x) as usize;
                if !use_texel[i] {
                    row.push(src[i]);
                    continue;
                }
                let (pi, ni, ci) = (atlas.position[i], atlas.normal[i], atlas.chart[i]);
                let li = luminance(src[i]);
                let (mut sum, mut total) = (Vec3::ZERO, 0.0f32);
                for (ky, wy) in KERNEL.iter().enumerate() {
                    let yy = y as i64 + (ky as i64 - 2) * step as i64;
                    if yy < 0 || yy >= h {
                        continue;
                    }
                    for (kx, wx) in KERNEL.iter().enumerate() {
                        let xx = x + (kx as i64 - 2) * step as i64;
                        if xx < 0 || xx >= w {
                            continue;
                        }
                        let j = (yy * w + xx) as usize;
                        if !use_texel[j] || atlas.chart[j] != ci {
                            continue;
                        }
                        let nd = ni.dot(atlas.normal[j]).max(0.0);
                        let wn = nd.powi(16);
                        let d = atlas.position[j] - pi;
                        let plane = ni.dot(d).abs();
                        let dist2 = d.length_squared();
                        let wp = (-plane / (0.05 * dist2.sqrt() + 0.005)).exp() * (-0.5 * dist2 / (filter.reach * filter.reach)).exp();
                        let lj = luminance(src[j]);
                        let wl = (-(li - lj).abs() / (filter.luminance * 0.5 * (li + lj) + 1e-4)).exp();
                        let weight = wx * wy * wn * wp * wl;
                        sum += src[j] * weight;
                        total += weight;
                    }
                }
                row.push(if total > 1e-8 { sum / total } else { src[i] });
            }
            row
        });
        for (y, row) in new_rows.into_iter().enumerate() {
            values[y * w as usize..(y + 1) * w as usize].copy_from_slice(&row);
        }
    }
}

/// Fills texels without data (`known` false) from known neighbours, ring by
/// ring, `iterations` times. Updates `known`.
pub fn dilate(values: &mut [Vec3], known: &mut [bool], width: u32, height: u32, iterations: u32) {
    let (w, h) = (width as i64, height as i64);
    for _ in 0..iterations {
        let snapshot = known.to_vec();
        let mut changed = false;
        for y in 0..h {
            for x in 0..w {
                let i = (y * w + x) as usize;
                if snapshot[i] {
                    continue;
                }
                let (mut sum, mut n) = (Vec3::ZERO, 0.0);
                for dy in -1..=1 {
                    for dx in -1..=1 {
                        let (xx, yy) = (x + dx, y + dy);
                        if (dx, dy) == (0, 0) || xx < 0 || yy < 0 || xx >= w || yy >= h {
                            continue;
                        }
                        let j = (yy * w + xx) as usize;
                        if snapshot[j] {
                            // Edge neighbours count more than corners.
                            let wgt = if dx == 0 || dy == 0 { 2.0 } else { 1.0 };
                            sum += values[j] * wgt;
                            n += wgt;
                        }
                    }
                }
                if n > 0.0 {
                    values[i] = sum / n;
                    known[i] = true;
                    changed = true;
                }
            }
        }
        if !changed {
            break;
        }
    }
}

/// Texels that hold surface data.
pub fn covered(atlas: &Atlas) -> Vec<bool> {
    atlas.chart.iter().map(|&c| c != EMPTY).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dilation_fills_a_gutter() {
        let mut v = vec![Vec3::ZERO; 9];
        let mut known = vec![false; 9];
        v[4] = Vec3::ONE;
        known[4] = true;
        dilate(&mut v, &mut known, 3, 3, 1);
        assert!(known.iter().all(|k| *k));
        assert!(v.iter().all(|c| *c == Vec3::ONE));
    }
}
