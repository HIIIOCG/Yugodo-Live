//! One glTF animation sampler: key times plus values, sampled with STEP,
//! LINEAR (slerp for rotations) or CUBICSPLINE interpolation.

use crate::Res;
use crate::math::{self, Quat};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Interpolation {
    Step,
    Linear,
    CubicSpline,
}

impl Interpolation {
    pub fn parse(s: Option<&str>) -> Res<Self> {
        match s.unwrap_or("LINEAR") {
            "LINEAR" => Ok(Self::Linear),
            "STEP" => Ok(Self::Step),
            "CUBICSPLINE" => Ok(Self::CubicSpline),
            other => Err(format!("unknown interpolation {other:?}")),
        }
    }
}

/// Values are stored flat, `width` floats per key. For CUBICSPLINE each key
/// holds three elements in glTF order: in-tangent, value, out-tangent.
#[derive(Debug, Clone)]
pub struct Track {
    pub times: Vec<f32>,
    pub values: Vec<f32>,
    pub width: usize,
    pub interpolation: Interpolation,
    /// Rotation tracks are slerped / renormalised.
    pub is_rotation: bool,
}

impl Track {
    pub fn new(times: Vec<f32>, mut values: Vec<f32>, width: usize, interpolation: Interpolation, is_rotation: bool) -> Res<Self> {
        if times.is_empty() {
            return Err("animation sampler has no keyframes".into());
        }
        if times.windows(2).any(|w| w[1] < w[0]) {
            return Err("animation sampler times are not increasing".into());
        }
        let per_key = if interpolation == Interpolation::CubicSpline { 3 } else { 1 };
        if values.len() < times.len() * per_key * width {
            return Err(format!(
                "animation sampler has {} output values for {} keys (need {})",
                values.len(),
                times.len(),
                times.len() * per_key * width
            ));
        }
        values.truncate(times.len() * per_key * width);
        if is_rotation && interpolation != Interpolation::CubicSpline {
            for q in values.as_chunks_mut::<4>().0 {
                *q = math::normalize(*q);
            }
        }
        Ok(Self { times, values, width, interpolation, is_rotation })
    }

    pub fn end_time(&self) -> f32 {
        *self.times.last().unwrap_or(&0.0)
    }

    fn key(&self, i: usize, part: usize) -> &[f32] {
        let per_key = if self.interpolation == Interpolation::CubicSpline { 3 } else { 1 };
        let start = (i * per_key + part) * self.width;
        &self.values[start..start + self.width]
    }

    /// Value at time `t` (seconds). Before the first key the first value is
    /// held, after the last key the last value.
    pub fn sample(&self, t: f32, out: &mut [f32]) {
        let w = self.width;
        let value_part = if self.interpolation == Interpolation::CubicSpline { 1 } else { 0 };
        let n = self.times.len();
        if n == 1 || t <= self.times[0] {
            out[..w].copy_from_slice(self.key(0, value_part));
            return self.finish(out);
        }
        if t >= self.times[n - 1] {
            out[..w].copy_from_slice(self.key(n - 1, value_part));
            return self.finish(out);
        }
        // Last key with time <= t.
        let i = self.times.partition_point(|&k| k <= t) - 1;
        let (t0, t1) = (self.times[i], self.times[i + 1]);
        let dt = t1 - t0;
        let u = if dt > 0.0 { (t - t0) / dt } else { 0.0 };
        match self.interpolation {
            Interpolation::Step => out[..w].copy_from_slice(self.key(i, 0)),
            Interpolation::Linear => {
                let (a, b) = (self.key(i, 0), self.key(i + 1, 0));
                if self.is_rotation {
                    let q = math::slerp([a[0], a[1], a[2], a[3]], [b[0], b[1], b[2], b[3]], u);
                    out[..4].copy_from_slice(&q);
                } else {
                    for c in 0..w {
                        out[c] = a[c] + (b[c] - a[c]) * u;
                    }
                }
            }
            Interpolation::CubicSpline => {
                // glTF 2.0 Appendix C: Hermite spline with tangents scaled by dt.
                let (p0, m0) = (self.key(i, 1), self.key(i, 2));
                let (p1, m1) = (self.key(i + 1, 1), self.key(i + 1, 0));
                let (u2, u3) = (u * u, u * u * u);
                let h00 = 2.0 * u3 - 3.0 * u2 + 1.0;
                let h10 = u3 - 2.0 * u2 + u;
                let h01 = -2.0 * u3 + 3.0 * u2;
                let h11 = u3 - u2;
                for c in 0..w {
                    out[c] = h00 * p0[c] + h10 * dt * m0[c] + h01 * p1[c] + h11 * dt * m1[c];
                }
            }
        }
        self.finish(out)
    }

    fn finish(&self, out: &mut [f32]) {
        if self.is_rotation {
            let q: Quat = math::normalize([out[0], out[1], out[2], out[3]]);
            out[..4].copy_from_slice(&q);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn linear_step_and_cubic() {
        let lin = Track::new(vec![0.0, 1.0], vec![0.0, 10.0], 1, Interpolation::Linear, false).unwrap();
        let mut o = [0.0];
        lin.sample(0.25, &mut o);
        assert!((o[0] - 2.5).abs() < 1e-6);
        lin.sample(5.0, &mut o);
        assert_eq!(o[0], 10.0);
        lin.sample(-1.0, &mut o);
        assert_eq!(o[0], 0.0);

        let step = Track::new(vec![0.0, 1.0], vec![3.0, 7.0], 1, Interpolation::Step, false).unwrap();
        step.sample(0.99, &mut o);
        assert_eq!(o[0], 3.0);

        // Zero tangents: smoothstep between 0 and 1.
        let cubic = Track::new(vec![0.0, 1.0], vec![0.0, 0.0, 0.0, 0.0, 1.0, 0.0], 1, Interpolation::CubicSpline, false).unwrap();
        cubic.sample(0.5, &mut o);
        assert!((o[0] - 0.5).abs() < 1e-6);
        cubic.sample(0.25, &mut o);
        assert!((o[0] - 0.15625).abs() < 1e-6);
    }

    #[test]
    fn rejects_bad_samplers() {
        assert!(Track::new(vec![], vec![], 1, Interpolation::Linear, false).is_err());
        assert!(Track::new(vec![1.0, 0.0], vec![0.0, 1.0], 1, Interpolation::Linear, false).is_err());
        assert!(Track::new(vec![0.0, 1.0], vec![0.0], 1, Interpolation::Linear, false).is_err());
    }
}
