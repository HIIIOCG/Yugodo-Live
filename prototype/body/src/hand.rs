//! Palm detector + 21-point hand landmarks.
//!
//! The palm detector runs on every frame (it is small); each palm gives a
//! crop rotated so the wrist-to-middle-finger direction points up, sized as
//! in OpenCV Zoo's `mp_handpose.py` (palm keypoint box shifted 0.4 towards
//! the fingers, enlarged 3 times, made square).

use std::path::Path;
use std::time::Instant;

use glam::{Vec2, Vec3};
use ort::environment::Environment;

use crate::detect::{Detection, decode, nms, sigmoid, ssd_anchors};
use crate::image_ops::{Frame, Roi, sample};
use crate::infer::{Model, Result, by_len};

pub const LANDMARKS: usize = 21;

/// One hand in one frame.
#[derive(Clone, Debug)]
pub struct HandLandmarks {
    /// Hand presence score 0..1.
    pub score: f32,
    /// Model's handedness output 0..1 (not used for left/right assignment).
    pub handedness: f32,
    /// Image pixels (x, y) and relative depth z.
    pub image: Vec<Vec3>,
    /// Metric 3D points in image-aligned axes (x right, y down, z away).
    pub world: Vec<Vec3>,
    pub roi: Roi,
}

#[derive(Clone, Copy, Debug, Default)]
pub struct HandTiming {
    pub palm_ms: f64,
    pub landmark_ms: f64,
}

pub struct HandTracker {
    palm: Model,
    landmark: Model,
    anchors: Vec<Vec2>,
    pub max_hands: usize,
    pub min_palm_score: f32,
    pub min_hand_score: f32,
    /// Smooth each hand's crop over time (matched to the nearest crop of the
    /// previous frame). The palm detector runs every frame and its boxes
    /// wobble; an unsmoothed crop makes the hand landmarks wobble with it.
    pub smooth_roi: bool,
    tracks: Vec<(Roi, crate::smooth::LandmarkSmoother)>,
}

fn ms(start: Instant) -> f64 {
    start.elapsed().as_secs_f64() * 1000.0
}

/// Hand crop from a palm detection (7 keypoints: 0 wrist, 2 middle finger base).
pub fn roi_from_palm(palm: &Detection) -> Roi {
    let wrist = palm.keypoints[0];
    let up = palm.keypoints[2] - wrist;
    let axes = Roi::rotated(wrist, 1.0, up);
    // Palm keypoints in the rotated frame, relative to the wrist.
    let (mut lo, mut hi) = (Vec2::splat(f32::INFINITY), Vec2::splat(f32::NEG_INFINITY));
    for p in &palm.keypoints {
        let d = *p - wrist;
        let q = Vec2::new(d.dot(axes.ex), d.dot(axes.ey));
        lo = lo.min(q);
        hi = hi.max(q);
    }
    let size = hi - lo;
    let mut center = (lo + hi) * 0.5;
    center.y -= 0.4 * size.y; // towards the fingers
    let side = size.x.max(size.y) * 3.0;
    Roi {
        center: wrist + axes.rotate_to_image(center),
        side,
        ..axes
    }
}

impl HandTracker {
    /// `roi` smoothed with the filter of the nearest previous crop (or a new
    /// one); the result is added to `tracks` for the next frame.
    fn smooth_crop(
        &mut self,
        roi: Roi,
        scale: f32,
        time: f64,
        tracks: &mut Vec<(Roi, crate::smooth::LandmarkSmoother)>,
    ) -> Roi {
        let nearest = self
            .tracks
            .iter()
            .enumerate()
            .map(|(i, (r, _))| (i, (r.center - roi.center).length(), r.side))
            .filter(|(_, distance, side)| *distance < side * 0.5)
            .min_by(|a, b| a.1.total_cmp(&b.1))
            .map(|(i, _, _)| i);
        let mut filter = match nearest {
            Some(i) => self.tracks.swap_remove(i).1,
            None => crate::smooth::LandmarkSmoother::new(crate::smooth::OneEuro::HAND_ROI)
                .with_snap(crate::smooth::CROP_SNAP),
        };
        // Centre and the middle of the crop's top edge: position, size and
        // angle in two points.
        let top = roi.center - roi.ey * roi.side * 0.5;
        let mut points = [roi.center.extend(0.0), top.extend(0.0)];
        filter.apply(&mut points, None, scale, time);
        let (center, up) = (points[0].truncate(), points[1].truncate() - points[0].truncate());
        let smoothed = Roi::rotated(center, 2.0 * up.length(), up);
        tracks.push((smoothed, filter));
        smoothed
    }

    pub fn load(environment: &Environment, models: &Path, threads: usize) -> Result<Self> {
        let palm = Model::load(
            environment,
            &models.join("palm_detection_mediapipe/palm_detection_mediapipe_2023feb.onnx"),
            threads,
        )?;
        let landmark = Model::load(
            environment,
            &models
                .join("handpose_estimation_mediapipe/handpose_estimation_mediapipe_2023feb.onnx"),
            threads,
        )?;
        let anchors = ssd_anchors(palm.input_size, &[8, 16, 16, 16]);
        Ok(Self {
            palm,
            landmark,
            anchors,
            max_hands: 2,
            min_palm_score: 0.5,
            min_hand_score: 0.5,
            smooth_roi: true,
            tracks: Vec::new(),
        })
    }

    fn palms(&mut self, frame: &Frame) -> Result<Vec<Detection>> {
        let n = self.palm.input_size;
        let letterbox = Roi::letterbox(frame.width, frame.height);
        let input = sample(frame, &letterbox, n, self.palm.layout, 1.0, 0.0);
        let outputs = self.palm.run(input)?;
        let count = self.anchors.len();
        let regressors = by_len(&outputs, count * 18, "palm boxes")?;
        let scores = by_len(&outputs, count, "palm scores")?;
        let found = decode(
            &regressors.data,
            &scores.data,
            &self.anchors,
            7,
            n as f32,
            &letterbox,
            self.min_palm_score,
        );
        let mut kept = nms(found, 0.3);
        kept.truncate(self.max_hands);
        Ok(kept)
    }

    fn landmarks(&mut self, frame: &Frame, roi: Roi) -> Result<Option<HandLandmarks>> {
        let n = self.landmark.input_size;
        let input = sample(frame, &roi, n, self.landmark.layout, 1.0, 0.0);
        let outputs = self.landmark.run(input)?;
        // Two outputs have 63 values: screen landmarks (pixels, large values)
        // and world landmarks (metres, small values). Tell them apart by size.
        let mut triples: Vec<_> = outputs
            .iter()
            .filter(|o| o.data.len() == LANDMARKS * 3)
            .collect();
        if triples.len() != 2 {
            return Err(format!(
                "hand model: expected two 63-value outputs, found {}",
                triples.len()
            )
            .into());
        }
        let magnitude =
            |o: &crate::infer::Output| o.data.iter().map(|v| v.abs()).fold(0.0f32, f32::max);
        triples.sort_by(|a, b| magnitude(b).total_cmp(&magnitude(a)));
        let (screen, world) = (triples[0], triples[1]);
        let singles: Vec<_> = outputs.iter().filter(|o| o.data.len() == 1).collect();
        if singles.len() != 2 {
            return Err("hand model: expected two single-value outputs".into());
        }
        // Output order in the graph: score before handedness (checked by name
        // when available).
        let (score_out, hand_out) = match singles
            .iter()
            .position(|o| o.name.to_ascii_lowercase().contains("handed"))
        {
            Some(1) | None => (singles[0], singles[1]),
            Some(_) => (singles[1], singles[0]),
        };
        let to_probability = |v: f32| {
            if (0.0..=1.0).contains(&v) {
                v
            } else {
                sigmoid(v)
            }
        };
        let score = to_probability(score_out.data[0]);
        if score < self.min_hand_score {
            return Ok(None);
        }
        let nf = n as f32;
        let image = (0..LANDMARKS)
            .map(|i| {
                let r = &screen.data[i * 3..i * 3 + 3];
                let p = roi.to_image(r[0], r[1], nf);
                Vec3::new(p.x, p.y, r[2] * roi.side / nf)
            })
            .collect();
        let world = (0..LANDMARKS)
            .map(|i| {
                let w = &world.data[i * 3..i * 3 + 3];
                let xy = roi.rotate_to_image(Vec2::new(w[0], w[1]));
                Vec3::new(xy.x, xy.y, w[2])
            })
            .collect();
        Ok(Some(HandLandmarks {
            score,
            handedness: to_probability(hand_out.data[0]),
            image,
            world,
            roi,
        }))
    }

    /// Find up to `max_hands` hands in one frame.
    pub fn process(&mut self, frame: &Frame, time: f64) -> Result<(Vec<HandLandmarks>, HandTiming)> {
        let mut timing = HandTiming::default();
        let start = Instant::now();
        let palms = self.palms(frame)?;
        timing.palm_ms = ms(start);
        let start = Instant::now();
        let mut hands = Vec::new();
        let scale = frame.width.max(frame.height).max(1) as f32;
        let mut tracks = Vec::new();
        for palm in &palms {
            let mut roi = roi_from_palm(palm);
            if self.smooth_roi {
                roi = self.smooth_crop(roi, scale, time, &mut tracks);
            }
            if let Some(hand) = self.landmarks(frame, roi)? {
                hands.push(hand);
            }
        }
        self.tracks = tracks;
        timing.landmark_ms = ms(start);
        Ok((hands, timing))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn upright_palm_crop_reaches_above_the_fingers() {
        // Wrist at (100, 200), finger bases 40 px above, palm 40 px wide.
        let keypoints = vec![
            Vec2::new(100.0, 200.0),
            Vec2::new(85.0, 165.0),
            Vec2::new(100.0, 160.0),
            Vec2::new(115.0, 165.0),
            Vec2::new(120.0, 170.0),
            Vec2::new(80.0, 190.0),
            Vec2::new(82.0, 180.0),
        ];
        let palm = Detection {
            score: 1.0,
            min: Vec2::ZERO,
            max: Vec2::ZERO,
            keypoints,
        };
        let roi = roi_from_palm(&palm);
        assert!((roi.ex - Vec2::X).length() < 1e-5);
        assert!((roi.ey - Vec2::Y).length() < 1e-5);
        assert!((roi.side - 120.0).abs() < 1e-3, "{}", roi.side);
        // Centre moved from the keypoint box centre (y 180) towards the fingers.
        assert!(
            roi.center.y < 180.0 && roi.center.y > 150.0,
            "{}",
            roi.center
        );
    }
}
