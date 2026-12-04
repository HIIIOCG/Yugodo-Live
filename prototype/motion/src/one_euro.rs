//! Causal speed-adaptive smoothing (One Euro filter) for standard motion data.
//!
//! Ported from Yugo's `addons/yugo/node/one_euro.py`, which is adapted from
//! RGB MoCap `mocap/pear/temporal_filter.py` (MIT License, Copyright (c) 2026
//! RGB MoCap contributors; see `LICENSE-RGBMOCAP.txt` in this crate). The
//! cutoff follows the 1 Euro principle (Casiez, Roussel and Vogel, CHI 2012):
//! quiet channels are smoothed strongly, fast channels follow with less delay,
//! and responsiveness is capped so noisy speed spikes cannot disable filtering.
//!
//! Rotations stay unit quaternions: speed is the angular velocity in the parent
//! frame and the filtered value moves along the shortest arc toward the input;
//! quaternion components are never averaged. Only past samples are used.
//!
//! One `smooth` value in 0..=1 drives everything (0 = off, passes input
//! through; 0.5 = RGB MoCap's default strength).

use std::collections::BTreeMap;
use std::f32::consts::PI;

use glam::{Quat, Vec3};

use crate::coords::{from_rotation_vector, rotation_vector};
use crate::{ExpressionKey, HumanoidBone, MotionFrame};

/// Gaps longer than this (seconds) restart the filter from the input.
pub const MAX_STEP: f32 = 0.25;

/// Smoothing factor of a first-order low-pass at `cutoff` Hz over `dt` seconds.
pub fn alpha(cutoff: f32, dt: f32) -> f32 {
    1.0 / (1.0 + 1.0 / (2.0 * PI * cutoff * dt))
}

/// RGB MoCap "Filter Strength" 1..=100 (default 50) to a cutoff divisor.
fn strength_scale(strength: f32) -> f32 {
    2.0f32.powf((strength.clamp(1.0, 100.0) - 50.0) / 25.0)
}

/// `(min_cutoff Hz, beta, max_cutoff Hz)` for a smooth factor above zero.
pub fn parameters(smooth: f32) -> (f32, f32, f32) {
    let strength = 1.0 + 99.0 * smooth.clamp(0.0, 1.0);
    let divisor = strength_scale(strength);
    (1.2 / divisor, 0.65 / divisor, 8.0 / divisor)
}

/// Shared speed estimate.
#[derive(Clone, Debug, Default)]
struct Cutoff {
    derivative: Vec3,
}

impl Cutoff {
    /// Update the speed estimate with `delta` (units per second) and return
    /// the smoothing factor for the value.
    fn factor(&mut self, delta: Vec3, dt: f32, smooth: f32) -> f32 {
        let (min_cutoff, beta, max_cutoff) = parameters(smooth);
        self.derivative += (delta - self.derivative) * alpha(1.0, dt);
        let speed = self.derivative.length();
        alpha((min_cutoff + beta * speed).min(max_cutoff), dt)
    }
}

/// What a filter should do with a new sample.
enum Step {
    /// Start over from the input.
    Restart,
    /// No time passed: keep the current output.
    Hold,
    /// Filter over this many seconds.
    Advance(f32),
}

fn step(dt: f32, smooth: f32) -> Step {
    if smooth <= 0.0 || !dt.is_finite() || dt < 0.0 || dt > MAX_STEP {
        Step::Restart
    } else if dt == 0.0 {
        Step::Hold
    } else {
        Step::Advance(dt)
    }
}

/// One Euro filter for a unit quaternion.
#[derive(Clone, Debug, Default)]
pub struct RotationFilter {
    raw: Option<Quat>,
    value: Quat,
    cutoff: Cutoff,
}

impl RotationFilter {
    pub fn reset(&mut self) {
        *self = Self::default();
    }

    pub fn update(&mut self, input: Quat, dt: f32, smooth: f32) -> Quat {
        let x = input.normalize();
        let Some(raw) = self.raw else {
            return self.restart(x);
        };
        match step(dt, smooth) {
            Step::Restart => self.restart(x),
            Step::Hold => self.value,
            Step::Advance(dt) => {
                // Angular velocity in the parent frame, so successive samples
                // compare in the same coordinates.
                let delta = rotation_vector(x * raw.conjugate()) / dt;
                let factor = self.cutoff.factor(delta, dt, smooth);
                let residual = rotation_vector(self.value.conjugate() * x);
                self.value = (self.value * from_rotation_vector(residual * factor)).normalize();
                self.raw = Some(x);
                self.value
            }
        }
    }

    fn restart(&mut self, x: Quat) -> Quat {
        *self = Self { raw: Some(x), value: x, cutoff: Cutoff::default() };
        x
    }
}

/// One Euro filter for a position; speed is the vector length.
#[derive(Clone, Debug, Default)]
pub struct VectorFilter {
    raw: Option<Vec3>,
    value: Vec3,
    cutoff: Cutoff,
}

impl VectorFilter {
    pub fn reset(&mut self) {
        *self = Self::default();
    }

    pub fn update(&mut self, x: Vec3, dt: f32, smooth: f32) -> Vec3 {
        let Some(raw) = self.raw else {
            return self.restart(x);
        };
        match step(dt, smooth) {
            Step::Restart => self.restart(x),
            Step::Hold => self.value,
            Step::Advance(dt) => {
                let factor = self.cutoff.factor((x - raw) / dt, dt, smooth);
                self.value += (x - self.value) * factor;
                self.raw = Some(x);
                self.value
            }
        }
    }

    fn restart(&mut self, x: Vec3) -> Vec3 {
        *self = Self { raw: Some(x), value: x, cutoff: Cutoff::default() };
        x
    }
}

/// One Euro filter for a single number (an expression weight).
#[derive(Clone, Debug, Default)]
pub struct ScalarFilter {
    inner: VectorFilter,
}

impl ScalarFilter {
    pub fn reset(&mut self) {
        self.inner.reset();
    }

    pub fn update(&mut self, x: f32, dt: f32, smooth: f32) -> f32 {
        self.inner.update(Vec3::new(x, 0.0, 0.0), dt, smooth).x
    }
}

/// Filters a stream of [`MotionFrame`]s: every bone, the hips position and
/// every expression has its own filter. Time steps come from the frames'
/// timestamps. A channel that disappears from the stream is reset, so it
/// starts fresh when it comes back.
#[derive(Clone, Debug)]
pub struct FrameFilter {
    /// 0 = off, 1 = strongest.
    pub smooth: f32,
    last_timestamp: Option<f64>,
    bones: Vec<RotationFilter>,
    hips: VectorFilter,
    expressions: BTreeMap<ExpressionKey, ScalarFilter>,
}

impl FrameFilter {
    pub fn new(smooth: f32) -> Self {
        Self {
            smooth,
            last_timestamp: None,
            bones: vec![RotationFilter::default(); HumanoidBone::COUNT],
            hips: VectorFilter::default(),
            expressions: BTreeMap::new(),
        }
    }

    pub fn reset(&mut self) {
        *self = Self::new(self.smooth);
    }

    pub fn update(&mut self, frame: &MotionFrame) -> MotionFrame {
        let dt = match self.last_timestamp {
            Some(last) => (frame.timestamp - last) as f32,
            None => 0.0,
        };
        self.last_timestamp = Some(frame.timestamp);
        let smooth = self.smooth;

        let mut out = MotionFrame::new(frame.timestamp);
        for bone in HumanoidBone::ALL {
            let filter = &mut self.bones[bone.index()];
            match frame.pose.get(*bone) {
                Some(q) => {
                    out.pose.set(*bone, filter.update(q, dt, smooth));
                }
                None => filter.reset(),
            }
        }
        match frame.pose.hips_position {
            Some(p) => out.pose.hips_position = Some(self.hips.update(p, dt, smooth)),
            None => self.hips.reset(),
        }

        self.expressions.retain(|key, _| frame.expressions.get(key).is_some());
        for (key, weight) in frame.expressions.iter() {
            let filter = self.expressions.entry(key.clone()).or_default();
            out.expressions.set(key.clone(), filter.update(weight, dt, smooth));
        }
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::coords::angle_between;

    #[test]
    fn parameters_match_rgb_mocap_default() {
        let (min_cutoff, beta, max_cutoff) = parameters(0.5);
        // smooth 0.5 is strength 50.5, a divisor of 2^(0.5/25).
        let divisor = 2.0f32.powf(0.02);
        assert!((min_cutoff - 1.2 / divisor).abs() < 1e-6);
        assert!((beta - 0.65 / divisor).abs() < 1e-6);
        assert!((max_cutoff - 8.0 / divisor).abs() < 1e-6);
        // Stronger smoothing lowers every cutoff.
        assert!(parameters(1.0).0 < parameters(0.0).0);
    }

    #[test]
    fn smooth_zero_passes_through() {
        let mut filter = RotationFilter::default();
        for i in 0..10 {
            let q = Quat::from_rotation_y(i as f32 * 0.3);
            assert_eq!(filter.update(q, 1.0 / 60.0, 0.0), q.normalize());
        }
    }

    #[test]
    fn rotation_jitter_is_reduced_and_unit_length_kept() {
        let mut filter = RotationFilter::default();
        let mut raw_spread = 0.0f32;
        let mut filtered_spread = 0.0f32;
        for i in 0..240 {
            // Alternating ±2 degrees of noise around a fixed pose.
            let noise = if i % 2 == 0 { 2.0f32 } else { -2.0 }.to_radians();
            let q = Quat::from_rotation_x(0.5) * Quat::from_rotation_z(noise);
            let out = filter.update(q, 1.0 / 60.0, 0.5);
            assert!((out.length() - 1.0).abs() < 1e-5);
            if i > 120 {
                raw_spread = raw_spread.max(angle_between(q, Quat::from_rotation_x(0.5)));
                filtered_spread = filtered_spread.max(angle_between(out, Quat::from_rotation_x(0.5)));
            }
        }
        assert!(filtered_spread < raw_spread * 0.5, "{filtered_spread} vs {raw_spread}");
    }

    #[test]
    fn rotation_follows_the_short_arc_across_sign_flips() {
        let mut filter = RotationFilter::default();
        let target = Quat::from_rotation_y(0.4);
        filter.update(Quat::IDENTITY, 1.0 / 60.0, 0.5);
        let mut out = Quat::IDENTITY;
        for _ in 0..300 {
            // Same rotation sent with the opposite sign every time.
            out = filter.update(-target, 1.0 / 60.0, 0.5);
        }
        assert!(angle_between(out, target) < 1e-3);
    }

    #[test]
    fn long_gaps_and_zero_steps() {
        let mut filter = VectorFilter::default();
        filter.update(Vec3::ZERO, 0.0, 0.5);
        let moved = filter.update(Vec3::X, 1.0 / 60.0, 0.5);
        assert!(moved.x > 0.0 && moved.x < 1.0);
        assert_eq!(filter.update(Vec3::Y, 0.0, 0.5), moved, "no time passed: hold");
        assert_eq!(filter.update(Vec3::Y, 1.0, 0.5), Vec3::Y, "long gap: restart");
        assert_eq!(filter.update(Vec3::Z, -0.1, 0.5), Vec3::Z, "time went backwards: restart");
    }

    #[test]
    fn frame_filter_resets_vanished_channels() {
        use crate::ArkitBlendShape;
        let mut filter = FrameFilter::new(0.8);
        let mut a = MotionFrame::new(0.0);
        a.pose.set(HumanoidBone::Head, Quat::IDENTITY);
        a.expressions.set(ArkitBlendShape::JawOpen, 0.0);
        filter.update(&a);

        let mut b = MotionFrame::new(1.0 / 60.0);
        b.pose.set(HumanoidBone::Head, Quat::from_rotation_y(1.0));
        b.expressions.set(ArkitBlendShape::JawOpen, 1.0);
        let out = filter.update(&b);
        let head = out.pose.get(HumanoidBone::Head).unwrap();
        assert!(angle_between(head, Quat::IDENTITY) < 1.0, "smoothed, not jumped");
        let jaw = out.expressions.get(&ArkitBlendShape::JawOpen.into()).unwrap();
        assert!(jaw < 1.0);

        // Head and jaw vanish, then come back: they start from the new input.
        filter.update(&MotionFrame::new(2.0 / 60.0));
        let mut c = MotionFrame::new(3.0 / 60.0);
        c.pose.set(HumanoidBone::Head, Quat::from_rotation_y(1.0));
        c.expressions.set(ArkitBlendShape::JawOpen, 1.0);
        let out = filter.update(&c);
        assert!(angle_between(out.pose.get(HumanoidBone::Head).unwrap(), Quat::from_rotation_y(1.0)) < 1e-5);
        assert_eq!(out.expressions.get(&ArkitBlendShape::JawOpen.into()), Some(1.0));
    }
}
