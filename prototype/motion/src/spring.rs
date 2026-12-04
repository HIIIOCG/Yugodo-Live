//! Critically damped spring smoothing, stepped at display rate.
//!
//! Ported from Yugo's `addons/yugo/motion_processing.py` (the "Smooth Data"
//! springs). Unlike [`crate::one_euro`], which filters each incoming sample,
//! these springs are stepped every displayed frame toward the latest target:
//! a 30 Hz stream shown at 60 Hz moves on every frame instead of holding one
//! frame and jumping the next, and uneven packet timing does not show.
//!
//! One `smooth` value in 0..=1 sets the settling time:
//! `0.04 + 1.46 * smooth²` seconds (0 = off, passes the target through).

use glam::{Quat, Vec3};

use crate::coords::{from_rotation_vector, rotation_vector};

/// Longest step taken at once (seconds), so a stall does not overshoot.
const MAX_DT: f32 = 0.1;

/// Seconds the spring takes to settle for `smooth` in 0..=1.
pub fn settling_time(smooth: f32) -> f32 {
    let s = smooth.clamp(0.0, 1.0);
    0.04 + 1.46 * s * s
}

/// Advance a critically damped spring holding `offset` (value − target) and
/// `velocity` by `dt`; returns the new offset and velocity.
fn advance(offset: Vec3, velocity: Vec3, smooth: f32, dt: f32) -> (Vec3, Vec3) {
    let omega = 4.0 / settling_time(smooth);
    let coefficient = velocity + offset * omega;
    let decay = (-omega * dt).exp();
    let offset = (offset + coefficient * dt) * decay;
    let velocity = (velocity - coefficient * (omega * dt)) * decay;
    (offset, velocity)
}

/// A position following its target.
#[derive(Clone, Debug, Default)]
pub struct Vec3Spring {
    value: Option<Vec3>,
    velocity: Vec3,
}

impl Vec3Spring {
    pub fn step(&mut self, target: Vec3, smooth: f32, dt: f32) -> Vec3 {
        let Some(value) = self.value else {
            return self.snap(target);
        };
        if smooth <= 0.0 || !dt.is_finite() || dt <= 0.0 {
            return if smooth <= 0.0 { self.snap(target) } else { value };
        }
        let (offset, velocity) = advance(value - target, self.velocity, smooth, dt.min(MAX_DT));
        self.velocity = velocity;
        let value = target + offset;
        self.value = Some(value);
        value
    }

    fn snap(&mut self, target: Vec3) -> Vec3 {
        *self = Vec3Spring { value: Some(target), velocity: Vec3::ZERO };
        target
    }
}

/// A rotation following its target along the shortest arc; the state is the
/// rotation vector from the target to the value and its angular velocity.
#[derive(Clone, Debug, Default)]
pub struct QuatSpring {
    value: Option<Quat>,
    angular_velocity: Vec3,
}

impl QuatSpring {
    pub fn step(&mut self, target: Quat, smooth: f32, dt: f32) -> Quat {
        let target = target.normalize();
        let Some(value) = self.value else {
            return self.snap(target);
        };
        if smooth <= 0.0 || !dt.is_finite() || dt <= 0.0 {
            return if smooth <= 0.0 { self.snap(target) } else { value };
        }
        let error = rotation_vector(value * target.conjugate());
        let (error, velocity) = advance(error, self.angular_velocity, smooth, dt.min(MAX_DT));
        self.angular_velocity = velocity;
        let value = (from_rotation_vector(error) * target).normalize();
        self.value = Some(value);
        value
    }

    fn snap(&mut self, target: Quat) -> Quat {
        *self = QuatSpring { value: Some(target), angular_velocity: Vec3::ZERO };
        target
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::coords::angle_between;

    /// A 30 Hz target shown at 60 Hz: the spring moves on every displayed
    /// frame (no hold-then-jump), and it settles on the target.
    #[test]
    fn moves_every_frame_and_settles() {
        let mut spring = QuatSpring::default();
        let mut shown = Vec::new();
        for frame in 0..240 {
            // Target turns 1° per received sample, a new sample every other frame.
            let sample = (frame / 2) as f32;
            let target = Quat::from_rotation_y(sample.to_radians());
            shown.push(spring.step(target, 0.3, 1.0 / 60.0));
        }
        for pair in shown[20..120].windows(2) {
            assert!(angle_between(pair[0], pair[1]) > 0.0005, "a displayed frame did not move");
        }
        let mut last = Quat::IDENTITY;
        for _ in 0..120 {
            last = spring.step(Quat::from_rotation_y(30f32.to_radians()), 0.3, 1.0 / 60.0);
        }
        assert!(angle_between(last, Quat::from_rotation_y(30f32.to_radians())) < 0.002);
    }

    /// Steps per frame at 60 Hz are steadier than the raw 30 Hz target.
    #[test]
    fn evens_out_steps() {
        let mut spring = QuatSpring::default();
        let mut raw = Vec::new();
        let mut shown = Vec::new();
        for frame in 0..300 {
            let sample = (frame / 2) as f32 * 2.0;
            let target = Quat::from_rotation_x(sample.to_radians());
            raw.push(target);
            shown.push(spring.step(target, 0.2, 1.0 / 60.0));
        }
        let spread = |v: &[Quat]| {
            let steps: Vec<f32> = v.windows(2).map(|p| angle_between(p[0], p[1])).collect();
            let mean = steps.iter().sum::<f32>() / steps.len() as f32;
            (steps.iter().map(|s| (s - mean).powi(2)).sum::<f32>() / steps.len() as f32).sqrt()
        };
        assert!(spread(&shown[60..]) < spread(&raw[60..]) * 0.2);
    }

    #[test]
    fn zero_smooth_passes_through() {
        let mut spring = QuatSpring::default();
        spring.step(Quat::IDENTITY, 0.0, 1.0 / 60.0);
        let target = Quat::from_rotation_z(1.0);
        assert!(angle_between(spring.step(target, 0.0, 1.0 / 60.0), target) < 1e-6);
        let mut v = Vec3Spring::default();
        v.step(Vec3::ZERO, 0.0, 0.016);
        assert_eq!(v.step(Vec3::X, 0.0, 0.016), Vec3::X);
    }

    #[test]
    fn position_settles() {
        let mut v = Vec3Spring::default();
        v.step(Vec3::ZERO, 0.5, 1.0 / 60.0);
        let mut last = Vec3::ZERO;
        for _ in 0..180 {
            last = v.step(Vec3::new(0.0, 1.0, 0.0), 0.5, 1.0 / 60.0);
        }
        assert!((last - Vec3::Y).length() < 0.01);
    }
}
