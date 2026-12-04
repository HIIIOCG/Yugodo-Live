//! Measuring how much the tracked bones shake.
//!
//! Two measurements, both per bone:
//! - **angular velocity RMS** (degrees per second): for a person standing
//!   still this is all jitter;
//! - **high-frequency residual RMS** (degrees): how far each frame lies from
//!   the midpoint of its two neighbours. Smooth motion leaves it near zero,
//!   frame-to-frame shaking does not, so it can be measured on a moving video.
//!
//! [`still_clip`] makes the "person standing still" input from one frame of a
//! video: the same picture repeated with fresh sensor-like noise per frame,
//! in memory only.

use std::collections::BTreeMap;

use connect_motion::coords::angle_between;
use connect_motion::{HumanoidBone, HumanoidPose};
use glam::Quat;

use crate::image_ops::Frame;

/// Statistics of one bone over a clip.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct BoneJitter {
    /// Frames where the bone was present (pairs/triples need neighbours too).
    pub frames: usize,
    /// RMS of the angle between consecutive frames, divided by the time step.
    pub velocity_rms: f32,
    /// RMS of the angle between a frame and the midpoint of its neighbours.
    pub residual_rms: f32,
    /// Largest angle between consecutive frames.
    pub max_step: f32,
    /// Frames where the bone appeared or vanished.
    pub toggles: usize,
}

/// Per-bone statistics of `poses`, sampled every `dt` seconds. Angles in
/// degrees.
pub fn measure(poses: &[HumanoidPose], dt: f32) -> BTreeMap<HumanoidBone, BoneJitter> {
    let mut out = BTreeMap::new();
    for bone in HumanoidBone::ALL {
        let track: Vec<Option<Quat>> = poses.iter().map(|p| p.get(*bone)).collect();
        if track.iter().all(Option::is_none) {
            continue;
        }
        let mut stats = BoneJitter::default();
        let (mut velocity, mut velocity_n, mut residual, mut residual_n) = (0.0f64, 0usize, 0.0f64, 0usize);
        for (i, q) in track.iter().enumerate() {
            if q.is_some() {
                stats.frames += 1;
            }
            if i > 0 && track[i - 1].is_some() != q.is_some() {
                stats.toggles += 1;
            }
            if let (Some(a), Some(b)) = (i.checked_sub(1).and_then(|j| track[j]), *q) {
                let step = angle_between(a, b).to_degrees();
                stats.max_step = stats.max_step.max(step);
                velocity += (step / dt).powi(2) as f64;
                velocity_n += 1;
            }
            if let (Some(a), Some(b), Some(c)) =
                (i.checked_sub(1).and_then(|j| track[j]), *q, track.get(i + 1).copied().flatten())
            {
                let c = if a.dot(c) < 0.0 { -c } else { c };
                let mid = a.slerp(c, 0.5);
                residual += (angle_between(mid, b).to_degrees() as f64).powi(2);
                residual_n += 1;
            }
        }
        stats.velocity_rms = (velocity / velocity_n.max(1) as f64).sqrt() as f32;
        stats.residual_rms = (residual / residual_n.max(1) as f64).sqrt() as f32;
        out.insert(*bone, stats);
    }
    out
}

/// Mean of `field` over the bones of `parts` (bones missing from `stats` are
/// skipped).
pub fn mean_over(
    stats: &BTreeMap<HumanoidBone, BoneJitter>,
    bones: &[HumanoidBone],
    field: impl Fn(&BoneJitter) -> f32,
) -> f32 {
    let values: Vec<f32> = bones.iter().filter_map(|b| stats.get(b)).map(&field).collect();
    if values.is_empty() { 0.0 } else { values.iter().sum::<f32>() / values.len() as f32 }
}

/// Delay of `output` behind `reference` (upper-body bones): the time shift,
/// in milliseconds, with the smallest mean angle between them (parabola
/// through the best whole-frame shift and its neighbours).
pub fn lag(reference: &[HumanoidPose], output: &[HumanoidPose], dt: f32) -> (f32, f32) {
    let error = |shift: usize| {
        let (mut sum, mut n) = (0.0f32, 0usize);
        for t in shift..output.len() {
            for bone in UPPER_BODY {
                if let (Some(a), Some(b)) = (reference[t - shift].get(bone), output[t].get(bone)) {
                    sum += angle_between(a, b).to_degrees();
                    n += 1;
                }
            }
        }
        sum / n.max(1) as f32
    };
    let errors: Vec<f32> = (0..10).map(error).collect();
    let best = (0..errors.len()).min_by(|a, b| errors[*a].total_cmp(&errors[*b])).unwrap_or(0);
    let mut shift = best as f32;
    if best > 0 && best + 1 < errors.len() {
        let (a, b, c) = (errors[best - 1], errors[best], errors[best + 1]);
        let denominator = a - 2.0 * b + c;
        if denominator.abs() > 1e-6 {
            shift += 0.5 * (a - c) / denominator;
        }
    }
    (shift * dt * 1000.0, errors[best])
}

/// The bones the body card drives in upper-body mode, without fingers.
pub const UPPER_BODY: [HumanoidBone; 11] = [
    HumanoidBone::Spine,
    HumanoidBone::Chest,
    HumanoidBone::UpperChest,
    HumanoidBone::LeftShoulder,
    HumanoidBone::RightShoulder,
    HumanoidBone::LeftUpperArm,
    HumanoidBone::RightUpperArm,
    HumanoidBone::LeftLowerArm,
    HumanoidBone::RightLowerArm,
    HumanoidBone::LeftHand,
    HumanoidBone::RightHand,
];

/// Small deterministic random numbers (xorshift), so the clips are the same
/// on every run.
struct Noise(u64);

impl Noise {
    fn next(&mut self) -> u64 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        self.0
    }
    /// Roughly Gaussian, standard deviation `sigma` (sum of four uniforms).
    fn gauss(&mut self, sigma: f32) -> f32 {
        let sum: f32 = (0..4).map(|_| (self.next() & 0xffff) as f32 / 65535.0).sum();
        (sum - 2.0) * sigma * 3.0f32.sqrt()
    }
}

/// `count` copies of `frame`, each with independent pixel noise of standard
/// deviation `sigma` (0..255 levels), like a webcam pointed at someone who
/// does not move. Kept in memory; nothing is written.
pub fn still_clip(frame: &Frame, count: usize, sigma: f32, seed: u64) -> Vec<Frame> {
    let mut noise = Noise(seed.max(1));
    (0..count)
        .map(|_| {
            let rgb = frame
                .rgb
                .iter()
                .map(|v| (*v as f32 + noise.gauss(sigma)).round().clamp(0.0, 255.0) as u8)
                .collect();
            Frame { width: frame.width, height: frame.height, rgb }
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn still_track_has_no_jitter_and_noise_is_measured() {
        let still: Vec<HumanoidPose> = (0..10)
            .map(|_| {
                let mut p = HumanoidPose::new();
                p.set(HumanoidBone::Spine, Quat::from_rotation_y(0.3));
                p
            })
            .collect();
        let s = measure(&still, 1.0 / 30.0)[&HumanoidBone::Spine];
        assert_eq!(s.frames, 10);
        assert!(s.velocity_rms < 1e-2 && s.residual_rms < 1e-2, "{s:?}");

        // Alternating +-1 degree: 2 degrees per step at 30 fps = 60 deg/s,
        // and both neighbours sit at the other extreme, 2 degrees away.
        let shaky: Vec<HumanoidPose> = (0..10)
            .map(|i| {
                let mut p = HumanoidPose::new();
                let a = if i % 2 == 0 { 1.0f32 } else { -1.0 };
                p.set(HumanoidBone::Spine, Quat::from_rotation_y(a.to_radians()));
                p
            })
            .collect();
        let s = measure(&shaky, 1.0 / 30.0)[&HumanoidBone::Spine];
        assert!((s.velocity_rms - 60.0).abs() < 0.5, "{s:?}");
        assert!((s.residual_rms - 2.0).abs() < 0.05, "{s:?}");

        // Smooth turning: fast but no residual.
        let turning: Vec<HumanoidPose> = (0..10)
            .map(|i| {
                let mut p = HumanoidPose::new();
                p.set(HumanoidBone::Spine, Quat::from_rotation_y(i as f32 * 0.05));
                p
            })
            .collect();
        let s = measure(&turning, 1.0 / 30.0)[&HumanoidBone::Spine];
        assert!(s.velocity_rms > 80.0 && s.residual_rms < 0.01, "{s:?}");
    }

    #[test]
    fn still_clip_adds_noise_of_the_asked_size() {
        let frame = Frame { width: 64, height: 64, rgb: vec![128; 64 * 64 * 3] };
        let clip = still_clip(&frame, 3, 4.0, 7);
        assert_eq!(clip.len(), 3);
        assert_ne!(clip[0].rgb, clip[1].rgb);
        let var: f32 =
            clip[0].rgb.iter().map(|v| (*v as f32 - 128.0).powi(2)).sum::<f32>() / clip[0].rgb.len() as f32;
        assert!((var.sqrt() - 4.0).abs() < 0.5, "{}", var.sqrt());
    }
}
