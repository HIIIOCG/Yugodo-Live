//! SSD anchors, detection decoding and non-maximum suppression for the
//! MediaPipe person and palm detectors.

use glam::Vec2;

use crate::image_ops::Roi;

/// MediaPipe SSD anchor centres (normalised 0..1, `fixed_anchor_size`).
///
/// Consecutive layers with the same stride share one feature map; each layer
/// adds two anchors per location (aspect ratio 1 plus the interpolated
/// scale). Row-major, y outer, x inner.
pub fn ssd_anchors(input_size: usize, strides: &[usize]) -> Vec<Vec2> {
    let mut anchors = Vec::new();
    let mut layer = 0;
    while layer < strides.len() {
        let stride = strides[layer];
        let mut same = 0;
        while layer + same < strides.len() && strides[layer + same] == stride {
            same += 1;
        }
        let map = input_size.div_ceil(stride);
        for y in 0..map {
            for x in 0..map {
                let center =
                    Vec2::new((x as f32 + 0.5) / map as f32, (y as f32 + 0.5) / map as f32);
                anchors.extend(std::iter::repeat_n(center, 2 * same));
            }
        }
        layer += same;
    }
    anchors
}

/// One detection in image pixels.
#[derive(Clone, Debug, PartialEq)]
pub struct Detection {
    pub score: f32,
    /// Top-left and bottom-right corners.
    pub min: Vec2,
    pub max: Vec2,
    pub keypoints: Vec<Vec2>,
}

impl Detection {
    fn area(&self) -> f32 {
        let size = (self.max - self.min).max(Vec2::ZERO);
        size.x * size.y
    }

    fn iou(&self, other: &Detection) -> f32 {
        let size = (self.max.min(other.max) - self.min.max(other.min)).max(Vec2::ZERO);
        let overlap = size.x * size.y;
        let union = self.area() + other.area() - overlap;
        if union <= 0.0 { 0.0 } else { overlap / union }
    }
}

pub fn sigmoid(x: f32) -> f32 {
    1.0 / (1.0 + (-x.clamp(-100.0, 100.0)).exp())
}

/// Decode raw detector outputs.
///
/// `regressors` holds, per anchor, `cx cy w h` then `keypoints` pairs, in
/// input pixels relative to the anchor; `scores` holds one logit per anchor.
/// `letterbox` is the region that was fed to the detector.
pub fn decode(
    regressors: &[f32],
    scores: &[f32],
    anchors: &[Vec2],
    keypoints: usize,
    input_size: f32,
    letterbox: &Roi,
    min_score: f32,
) -> Vec<Detection> {
    let stride = 4 + 2 * keypoints;
    let mut out = Vec::new();
    for (i, anchor) in anchors.iter().enumerate() {
        let (Some(raw_score), Some(r)) =
            (scores.get(i), regressors.get(i * stride..(i + 1) * stride))
        else {
            break;
        };
        let score = sigmoid(*raw_score);
        if score < min_score || !score.is_finite() {
            continue;
        }
        let to_image =
            |nx: f32, ny: f32| letterbox.to_image(nx * input_size, ny * input_size, input_size);
        let center = Vec2::new(r[0], r[1]) / input_size + *anchor;
        let half = Vec2::new(r[2], r[3]) / input_size * 0.5;
        let a = to_image(center.x - half.x, center.y - half.y);
        let b = to_image(center.x + half.x, center.y + half.y);
        let keypoints = (0..keypoints)
            .map(|k| {
                let p = Vec2::new(r[4 + 2 * k], r[5 + 2 * k]) / input_size + *anchor;
                to_image(p.x, p.y)
            })
            .collect();
        out.push(Detection {
            score,
            min: a.min(b),
            max: a.max(b),
            keypoints,
        });
    }
    out
}

/// Greedy non-maximum suppression, highest score first.
pub fn nms(mut detections: Vec<Detection>, max_iou: f32) -> Vec<Detection> {
    detections.sort_by(|a, b| b.score.total_cmp(&a.score));
    let mut kept: Vec<Detection> = Vec::new();
    for detection in detections {
        if kept.iter().all(|k| k.iou(&detection) <= max_iou) {
            kept.push(detection);
        }
    }
    kept
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn anchor_counts_match_the_reference_tables() {
        // OpenCV Zoo's mp_persondet.py / mp_palmdet.py ship 2254 / 2016 anchors.
        let person = ssd_anchors(224, &[8, 16, 32, 32, 32]);
        assert_eq!(person.len(), 2254);
        assert_eq!(person[0], Vec2::splat(0.5 / 28.0));
        assert_eq!(person[1], Vec2::splat(0.5 / 28.0));
        assert_eq!(person[2], Vec2::new(1.5 / 28.0, 0.5 / 28.0));
        assert_eq!(*person.last().unwrap(), Vec2::splat(6.5 / 7.0));

        let palm = ssd_anchors(192, &[8, 16, 16, 16]);
        assert_eq!(palm.len(), 2016);
        assert!((palm[0].x - 0.020_833_33).abs() < 1e-6);
        assert!((palm.last().unwrap().x - 0.958_333_3).abs() < 1e-6);
    }

    #[test]
    fn decode_and_suppress() {
        let anchors = vec![Vec2::splat(0.5), Vec2::splat(0.5), Vec2::new(0.1, 0.1)];
        // 1 keypoint: stride 6.
        let regressors = vec![
            0.0, 0.0, 50.0, 50.0, 10.0, 0.0, // centred box, keypoint 10 px right
            2.0, 0.0, 50.0, 50.0, 0.0, 0.0, // nearly the same box
            0.0, 0.0, 10.0, 10.0, 0.0, 0.0, // small box elsewhere
        ];
        let scores = vec![3.0, 1.0, -5.0];
        let letterbox = Roi::letterbox(200, 100); // side 200, centre (100, 50)
        let found = decode(&regressors, &scores, &anchors, 1, 100.0, &letterbox, 0.5);
        assert_eq!(found.len(), 2, "third is below the threshold");
        let first = &found[0];
        assert!(
            (first.min - Vec2::new(50.0, 0.0)).length() < 1e-3,
            "{:?}",
            first.min
        );
        assert!((first.max - Vec2::new(150.0, 100.0)).length() < 1e-3);
        assert!((first.keypoints[0] - Vec2::new(120.0, 50.0)).length() < 1e-3);

        let kept = nms(found, 0.3);
        assert_eq!(kept.len(), 1);
        assert!((kept[0].score - sigmoid(3.0)).abs() < 1e-6);
    }
}
