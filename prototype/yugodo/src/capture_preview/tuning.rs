//! Preview-only adaptation of VMCFacial ChannelTuning and MonotoneCurve.
pub(crate) const LINE: [f32; 5] = [0.0, 0.25, 0.5, 0.75, 1.0];

#[derive(Clone, Copy)]
pub(crate) struct Channel {
    pub gain: f32,
    pub smoothing: f32,
    pub curve: Option<[f32; 5]>,
}
impl Default for Channel {
    fn default() -> Self {
        Self {
            gain: 1.0,
            smoothing: 0.0,
            curve: None,
        }
    }
}
impl Channel {
    pub fn output(&self, input: f32) -> f32 {
        let x = (input * self.gain).clamp(0.0, 1.0);
        self.curve.map_or(x, |points| response(&points, x))
    }
}

pub(crate) fn response(y: &[f32; 5], x: f32) -> f32 {
    let x = x.clamp(0.0, 1.0) * 4.0;
    let i = (x as usize).min(3);
    let t = x - i as f32;
    let slopes: [f32; 4] = std::array::from_fn(|k| y[k + 1] - y[k]);
    let mut tangent = [0.0; 5];
    tangent[0] = slopes[0];
    tangent[4] = slopes[3];
    for k in 1..4 {
        if slopes[k - 1] * slopes[k] > 0.0 {
            tangent[k] = (slopes[k - 1] + slopes[k]) * 0.5;
        }
    }
    for (k, &slope) in slopes.iter().enumerate() {
        if slope == 0.0 {
            tangent[k] = 0.0;
            tangent[k + 1] = 0.0;
        } else {
            let length = (tangent[k] / slope).hypot(tangent[k + 1] / slope);
            if length > 3.0 {
                tangent[k] *= 3.0 / length;
                tangent[k + 1] *= 3.0 / length;
            }
        }
    }
    let tt = t * t;
    let ttt = tt * t;
    ((2.0 * ttt - 3.0 * tt + 1.0) * y[i]
        + (ttt - 2.0 * tt + t) * tangent[i]
        + (-2.0 * ttt + 3.0 * tt) * y[i + 1]
        + (ttt - tt) * tangent[i + 1])
        .clamp(0.0, 1.0)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn curve_matches_its_knots_and_stays_inside_each_segment() {
        let points = [0.1, 0.9, 0.3, 0.3, 0.8];
        for (i, &y) in points.iter().enumerate() {
            assert!((response(&points, i as f32 / 4.0) - y).abs() < 1e-5);
        }
        for i in 0..100 {
            let k = i / 25;
            let y = response(&points, i as f32 / 100.0);
            assert!(
                y >= points[k].min(points[k + 1]) - 1e-6
                    && y <= points[k].max(points[k + 1]) + 1e-6
            );
        }
    }
}
