//! BlazePose: person detector + 33-point pose landmarks, with ROI tracking.
//!
//! Follows MediaPipe's pose graph: the detector gives the hip centre and a
//! full-body scale point; the crop is centred on the hip, rotated so the body
//! points up, and 2 × distance × 1.25 wide. On later frames the crop comes
//! from the previous landmarks' two alignment points (33 and 34), so the
//! detector only runs when tracking is lost.

use std::path::Path;
use std::time::Instant;

use glam::{Vec2, Vec3};
use ort::environment::Environment;

use crate::detect::{Detection, decode, nms, sigmoid, ssd_anchors};
use crate::image_ops::{Frame, Roi, sample};
use crate::infer::{Model, Result, by_len};

/// Body landmarks (MediaPipe numbering).
pub const LANDMARKS: usize = 33;
/// Landmarks including the auxiliary alignment points.
const ALL_LANDMARKS: usize = 39;
/// Crop scale around the alignment circle (MediaPipe uses 1.25).
const ROI_SCALE: f32 = 1.25;

/// One person's landmarks in one frame.
#[derive(Clone, Debug)]
pub struct PoseLandmarks {
    /// Pose presence score 0..1.
    pub score: f32,
    /// Image pixels (x, y) and relative depth z, for all 39 points.
    pub image: Vec<Vec3>,
    /// Per-landmark visibility 0..1 (first 33).
    pub visibility: Vec<f32>,
    /// Metric 3D points, hip-centred, in image-aligned axes (x right, y down,
    /// z away from the camera), first 33.
    pub world: Vec<Vec3>,
    /// The crop the landmarks came from.
    pub roi: Roi,
}

/// Timings of one call, milliseconds.
#[derive(Clone, Copy, Debug, Default)]
pub struct PoseTiming {
    pub detector_ms: Option<f64>,
    pub landmark_ms: f64,
}

pub struct PoseTracker {
    detector: Model,
    landmark: Model,
    anchors: Vec<Vec2>,
    previous: Option<Roi>,
    /// Minimum pose presence to accept landmarks.
    pub min_score: f32,
    /// Detector runs since creation.
    pub detector_runs: u64,
    /// When re-detecting, prefer the person whose face box overlaps the last
    /// tracked one (RGB MoCap's IoU lock, `mocap/pear/core.py` L107-115).
    pub identity_lock: bool,
    /// Face box of the last tracked person (image pixels, min and max).
    last_face: Option<(Vec2, Vec2)>,
    /// Smooth the alignment points the next crop is built from (MediaPipe
    /// does; without it landmark noise moves the crop, which adds noise).
    pub smooth_roi: bool,
    roi_filter: crate::smooth::LandmarkSmoother,
}

fn area((min, max): (Vec2, Vec2)) -> f32 {
    let size = (max - min).max(Vec2::ZERO);
    size.x * size.y
}

fn iou(a: (Vec2, Vec2), b: (Vec2, Vec2)) -> f32 {
    let overlap = area((a.0.max(b.0), a.1.min(b.1)));
    let union = area(a) + area(b) - overlap;
    if union <= 0.0 { 0.0 } else { overlap / union }
}

/// Which detection to track.
///
/// Without the lock: the highest score (the first version). With it, as in
/// RGB MoCap: the detection whose box overlaps the last tracked box most,
/// if that overlap is at least 0.1 IoU; otherwise (or with no history) the
/// largest box, i.e. the nearest person.
pub fn choose_person(
    candidates: &[Detection],
    last: Option<(Vec2, Vec2)>,
    lock: bool,
) -> Option<&Detection> {
    if !lock {
        return candidates.first();
    }
    if let Some(last) = last {
        let best = candidates
            .iter()
            .map(|d| (iou((d.min, d.max), last), d))
            .max_by(|a, b| a.0.total_cmp(&b.0));
        if let Some((overlap, d)) = best
            && overlap >= 0.1
        {
            return Some(d);
        }
    }
    candidates
        .iter()
        .max_by(|a, b| area((a.min, a.max)).total_cmp(&area((b.min, b.max))))
}

/// Face box from the pose's face landmarks (0-10), scaled to roughly the
/// size of the detector's face box.
fn face_box(landmarks: &PoseLandmarks) -> (Vec2, Vec2) {
    let points = landmarks.image[..11].iter().map(|p| p.truncate());
    let (min, max) = points.fold(
        (Vec2::splat(f32::INFINITY), Vec2::splat(f32::NEG_INFINITY)),
        |(lo, hi), p| (lo.min(p), hi.max(p)),
    );
    let center = (min + max) * 0.5;
    let half = (max - min).max_element() * 0.75;
    (center - half, center + half)
}

fn ms(start: Instant) -> f64 {
    start.elapsed().as_secs_f64() * 1000.0
}

/// Crop around `center` reaching `scale_point`, body pointing that way.
fn roi_from_alignment(center: Vec2, scale_point: Vec2) -> Roi {
    let offset = scale_point - center;
    Roi::rotated(center, 2.0 * offset.length() * ROI_SCALE, offset)
}

impl PoseTracker {
    pub fn load(environment: &Environment, models: &Path, threads: usize) -> Result<Self> {
        let detector = Model::load(
            environment,
            &models.join("person_detection_mediapipe/person_detection_mediapipe_2023mar.onnx"),
            threads,
        )?;
        let landmark = Model::load(
            environment,
            &models.join("pose_estimation_mediapipe/pose_estimation_mediapipe_2023mar.onnx"),
            threads,
        )?;
        let anchors = ssd_anchors(detector.input_size, &[8, 16, 32, 32, 32]);
        Ok(Self {
            detector,
            landmark,
            anchors,
            previous: None,
            min_score: 0.5,
            detector_runs: 0,
            identity_lock: true,
            last_face: None,
            smooth_roi: true,
            roi_filter: crate::smooth::LandmarkSmoother::new(crate::smooth::OneEuro::ROI)
                .with_snap(crate::smooth::CROP_SNAP),
        })
    }

    pub fn reset(&mut self) {
        self.previous = None;
        self.roi_filter.reset();
    }

    fn detect(&mut self, frame: &Frame) -> Result<Option<Roi>> {
        self.detector_runs += 1;
        let n = self.detector.input_size;
        let letterbox = Roi::letterbox(frame.width, frame.height);
        // Detector input is RGB in [-1, 1].
        let input = sample(frame, &letterbox, n, self.detector.layout, 2.0, -1.0);
        let outputs = self.detector.run(input)?;
        let count = self.anchors.len();
        let regressors = by_len(&outputs, count * 12, "person detector boxes")?;
        let scores = by_len(&outputs, count, "person detector scores")?;
        let found = decode(
            &regressors.data,
            &scores.data,
            &self.anchors,
            4,
            n as f32,
            &letterbox,
            0.5,
        );
        let candidates = nms(found, 0.3);
        let chosen = choose_person(&candidates, self.last_face, self.identity_lock);
        Ok(chosen.map(|d| roi_from_alignment(d.keypoints[0], d.keypoints[1])))
    }

    fn landmarks(&mut self, frame: &Frame, roi: Roi) -> Result<Option<PoseLandmarks>> {
        let n = self.landmark.input_size;
        let input = sample(frame, &roi, n, self.landmark.layout, 1.0, 0.0);
        let outputs = self.landmark.run(input)?;
        let raw = by_len(&outputs, ALL_LANDMARKS * 5, "pose landmarks")?;
        let world_raw = by_len(&outputs, ALL_LANDMARKS * 3, "pose world landmarks")?;
        let score = by_len(&outputs, 1, "pose score")?.data[0];
        // The presence score is already a probability in this export; guard
        // against a logit anyway.
        let score = if (0.0..=1.0).contains(&score) {
            score
        } else {
            sigmoid(score)
        };
        if score < self.min_score {
            return Ok(None);
        }
        let nf = n as f32;
        let mut image = Vec::with_capacity(ALL_LANDMARKS);
        let mut visibility = Vec::with_capacity(LANDMARKS);
        for i in 0..ALL_LANDMARKS {
            let r = &raw.data[i * 5..i * 5 + 5];
            let p = roi.to_image(r[0], r[1], nf);
            image.push(Vec3::new(p.x, p.y, r[2] * roi.side / nf));
            if i < LANDMARKS {
                visibility.push(sigmoid(r[3]));
            }
        }
        let world = (0..LANDMARKS)
            .map(|i| {
                let w = &world_raw.data[i * 3..i * 3 + 3];
                let xy = roi.rotate_to_image(Vec2::new(w[0], w[1]));
                Vec3::new(xy.x, xy.y, w[2])
            })
            .collect();
        Ok(Some(PoseLandmarks {
            score,
            image,
            visibility,
            world,
            roi,
        }))
    }

    /// Track one frame.
    /// Landmarks of the person in `frame`, taken at `time` seconds (used to
    /// smooth the crop).
    pub fn process(&mut self, frame: &Frame, time: f64) -> Result<(Option<PoseLandmarks>, PoseTiming)> {
        let mut timing = PoseTiming::default();
        let tracked = self.previous.is_some();
        let roi = match self.previous {
            Some(roi) => Some(roi),
            None => {
                let start = Instant::now();
                let roi = self.detect(frame)?;
                timing.detector_ms = Some(ms(start));
                roi
            }
        };
        let Some(roi) = roi else {
            return Ok((None, timing));
        };
        let start = Instant::now();
        let mut result = self.landmarks(frame, roi)?;
        timing.landmark_ms = ms(start);
        if result.is_none() && tracked {
            // Lost track: look for the person again in this same frame.
            self.previous = None;
            let start = Instant::now();
            let roi = self.detect(frame)?;
            timing.detector_ms = Some(ms(start));
            if let Some(roi) = roi {
                let start = Instant::now();
                result = self.landmarks(frame, roi)?;
                timing.landmark_ms += ms(start);
            }
        }
        if let Some(r) = &result {
            self.last_face = Some(face_box(r));
        }
        let scale = frame.width.max(frame.height).max(1) as f32;
        self.previous = match &result {
            Some(r) => {
                let mut alignment = [r.image[33], r.image[34]];
                if self.smooth_roi {
                    self.roi_filter.apply(&mut alignment, None, scale, time);
                }
                Some(roi_from_alignment(alignment[0].truncate(), alignment[1].truncate()))
            }
            None => {
                self.roi_filter.reset();
                None
            }
        };
        Ok((result, timing))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn det(score: f32, x: f32, size: f32) -> Detection {
        Detection {
            score,
            min: Vec2::new(x, 0.0),
            max: Vec2::new(x + size, size),
            keypoints: vec![],
        }
    }

    #[test]
    fn lock_prefers_the_same_person() {
        // Sorted by score as NMS returns them: a passer-by scores higher.
        let candidates = [det(0.95, 500.0, 60.0), det(0.80, 100.0, 50.0)];
        let last = Some((Vec2::new(105.0, 0.0), Vec2::new(155.0, 50.0)));
        assert_eq!(choose_person(&candidates, last, false).unwrap().score, 0.95);
        assert_eq!(choose_person(&candidates, last, true).unwrap().score, 0.80);
    }

    #[test]
    fn without_overlap_the_largest_person_wins() {
        let candidates = [det(0.95, 500.0, 40.0), det(0.80, 100.0, 70.0)];
        let far = Some((Vec2::new(300.0, 300.0), Vec2::new(350.0, 350.0)));
        assert_eq!(choose_person(&candidates, far, true).unwrap().score, 0.80);
        assert_eq!(choose_person(&candidates, None, true).unwrap().score, 0.80);
        assert!(choose_person(&[], None, true).is_none());
        assert!((iou((Vec2::ZERO, Vec2::ONE), (Vec2::ZERO, Vec2::ONE)) - 1.0).abs() < 1e-6);
    }
}
