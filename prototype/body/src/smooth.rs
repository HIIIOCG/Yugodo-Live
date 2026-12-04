//! Landmark smoothing before the solver, as MediaPipe's own pose and hand
//! graphs do it: a One Euro filter per point (Casiez, Roussel and Vogel,
//! CHI 2012). Filtering positions is cheaper and better behaved than
//! filtering the rotations solved from them: a 2 cm wobble of the elbow is a
//! 2 cm wobble here, but up to 10 degrees on a short upper arm once solved.
//!
//! Parameters follow MediaPipe's `pose_landmark` graph:
//! - alignment points for the next crop ("auxiliary landmarks"): min cutoff
//!   0.01 Hz, beta 10, derivative cutoff 1 Hz, in coordinates normalised by
//!   the picture size (`LandmarksSmoothingCalculator`, `one_euro_filter`);
//! - world landmarks (metres): min cutoff 0.1 Hz, beta 40, derivative cutoff
//!   1 Hz.
//!
//! Visibility lowers a point's cutoff (a half-visible elbow is smoothed
//! harder), and a gap in time restarts the filter.

use glam::Vec3;

/// One Euro parameters.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct OneEuro {
    /// Cutoff (Hz) when the point is still.
    pub min_cutoff: f32,
    /// How much speed (units per second) raises the cutoff.
    pub beta: f32,
    /// Cutoff (Hz) of the speed estimate.
    pub derivative_cutoff: f32,
}

impl OneEuro {
    /// Alignment points of the pose crop (normalised picture coordinates).
    pub const ROI: OneEuro = OneEuro { min_cutoff: 0.01, beta: 10.0, derivative_cutoff: 1.0 };
    /// Pose world landmarks (metres).
    pub const POSE_WORLD: OneEuro = OneEuro { min_cutoff: 0.1, beta: 40.0, derivative_cutoff: 1.0 };
    /// Pose picture landmarks (normalised picture coordinates).
    pub const POSE_IMAGE: OneEuro = OneEuro { min_cutoff: 0.05, beta: 80.0, derivative_cutoff: 1.0 };
    /// Hand crops (normalised picture coordinates). Hands move faster than
    /// the body, so a higher cutoff when still than the pose crop.
    pub const HAND_ROI: OneEuro = OneEuro { min_cutoff: 0.05, beta: 10.0, derivative_cutoff: 1.0 };
    /// Hand world landmarks (metres, a hand is ~20 cm).
    pub const HAND_WORLD: OneEuro = OneEuro { min_cutoff: 0.1, beta: 40.0, derivative_cutoff: 1.0 };
    /// Hand picture landmarks.
    pub const HAND_IMAGE: OneEuro = OneEuro { min_cutoff: 0.05, beta: 80.0, derivative_cutoff: 1.0 };
}

/// Crop snap distance: 4% of the picture's larger side (~29 px at 720).
/// Still-person crop noise stays well below it.
pub const CROP_SNAP: f32 = 0.04;

/// Gaps longer than this (seconds) restart the filters.
const MAX_GAP: f64 = 0.25;

fn alpha(cutoff: f32, dt: f32) -> f32 {
    let tau = 1.0 / (2.0 * std::f32::consts::PI * cutoff.max(1e-4));
    1.0 / (1.0 + tau / dt)
}

#[derive(Clone, Copy, Debug)]
struct Point {
    value: Vec3,
    derivative: Vec3,
}

/// One Euro filters for a fixed set of points.
#[derive(Clone, Debug)]
pub struct LandmarkSmoother {
    pub params: OneEuro,
    /// A point that lands farther than this from its smoothed value (in
    /// units of `scale`) jumps there instead of being filtered. For crops:
    /// noise stays filtered, a fast real movement is not held back (a crop
    /// that lags a fast arm swing makes the landmark model guess wrong).
    pub snap: Option<f32>,
    points: Vec<Option<Point>>,
    last_time: Option<f64>,
}

impl LandmarkSmoother {
    pub fn new(params: OneEuro) -> Self {
        Self { params, snap: None, points: Vec::new(), last_time: None }
    }

    pub fn with_snap(mut self, distance: f32) -> Self {
        self.snap = Some(distance);
        self
    }

    pub fn reset(&mut self) {
        self.points.clear();
        self.last_time = None;
    }

    /// Smooth `points` in place. Speeds are measured after dividing by
    /// `scale` (the picture's larger side for pixel coordinates, 1 for
    /// metres). `visibility[i]` in 0..1, when given, scales point `i`'s
    /// cutoffs by 0.25..1.
    pub fn apply(&mut self, points: &mut [Vec3], visibility: Option<&[f32]>, scale: f32, time: f64) {
        let dt = self.last_time.map(|last| time - last);
        self.last_time = Some(time);
        let restart = !matches!(dt, Some(dt) if dt > 0.0 && dt <= MAX_GAP);
        if restart || self.points.len() != points.len() {
            self.points = points.iter().map(|p| Some(Point { value: *p / scale, derivative: Vec3::ZERO })).collect();
            return;
        }
        let dt = dt.unwrap_or_default() as f32;
        let p = self.params;
        for (i, (point, state)) in points.iter_mut().zip(self.points.iter_mut()).enumerate() {
            let x = *point / scale;
            let Some(s) = state else {
                *state = Some(Point { value: x, derivative: Vec3::ZERO });
                continue;
            };
            if self.snap.is_some_and(|snap| (x - s.value).length() > snap) {
                *s = Point { value: x, derivative: Vec3::ZERO };
                continue;
            }
            let confidence = visibility.and_then(|v| v.get(i)).map_or(1.0, |v| 0.25 + 0.75 * v.clamp(0.0, 1.0));
            let speed = (x - s.value) / dt;
            s.derivative += (speed - s.derivative) * alpha(p.derivative_cutoff, dt);
            let cutoff = (p.min_cutoff + p.beta * s.derivative.length()) * confidence;
            s.value += (x - s.value) * alpha(cutoff, dt);
            *point = s.value * scale;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn noisy(i: usize) -> f32 {
        // Deterministic +-1 cm alternating noise.
        if i.is_multiple_of(2) { 0.01 } else { -0.01 }
    }

    #[test]
    fn still_noise_is_removed_and_motion_followed() {
        let mut f = LandmarkSmoother::new(OneEuro::POSE_WORLD);
        let mut last = Vec3::ZERO;
        for i in 0..60 {
            let mut p = [Vec3::new(noisy(i), 0.0, 0.0)];
            f.apply(&mut p, None, 1.0, i as f64 / 30.0);
            last = p[0];
        }
        assert!(last.x.abs() < 0.002, "still noise left: {}", last.x);

        // A hand moving at 1 m/s is followed within a few centimetres.
        for i in 60..90 {
            let x = (i - 60) as f32 / 30.0;
            let mut p = [Vec3::new(x, 0.0, 0.0)];
            f.apply(&mut p, None, 1.0, i as f64 / 30.0);
            last = p[0] - Vec3::new(x, 0.0, 0.0);
        }
        assert!(last.x.abs() < 0.05, "lag at 1 m/s: {} m", last.x);
    }

    #[test]
    fn far_points_snap() {
        let mut f = LandmarkSmoother::new(OneEuro::ROI).with_snap(CROP_SNAP);
        let mut p = [Vec3::ZERO];
        f.apply(&mut p, None, 1.0, 0.0);
        let mut p = [Vec3::new(0.01, 0.0, 0.0)];
        f.apply(&mut p, None, 1.0, 1.0 / 30.0);
        assert!(p[0].x < 0.005, "small move filtered: {}", p[0].x);
        let mut p = [Vec3::new(0.2, 0.0, 0.0)];
        f.apply(&mut p, None, 1.0, 2.0 / 30.0);
        assert_eq!(p[0].x, 0.2, "large move followed at once");
    }

    #[test]
    fn low_visibility_is_smoothed_harder_and_gaps_restart() {
        let run = |visibility: f32| {
            let mut f = LandmarkSmoother::new(OneEuro::POSE_WORLD);
            let mut out = 0.0;
            for i in 0..30 {
                let mut p = [Vec3::new(noisy(i), 0.0, 0.0)];
                f.apply(&mut p, Some(&[visibility]), 1.0, i as f64 / 30.0);
                out = p[0].x.abs();
            }
            out
        };
        assert!(run(0.1) < run(1.0));

        let mut f = LandmarkSmoother::new(OneEuro::POSE_WORLD);
        let mut p = [Vec3::ZERO];
        f.apply(&mut p, None, 1.0, 0.0);
        let mut p = [Vec3::X];
        f.apply(&mut p, None, 1.0, 1.0); // a second later: restart
        assert_eq!(p[0], Vec3::X);
    }
}
