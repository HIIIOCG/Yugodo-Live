//! OpenSeeFace (webcam face tracker, BSD-2-Clause) packets to standard motion
//! data.
//!
//! OpenSeeFace's `facetracker` runs on this PC, opens the webcam itself and
//! sends one UDP datagram per frame to `127.0.0.1:11573`. Our side only
//! receives: no camera, no model. Layout from `facetracker.py` and
//! `Unity/OpenSee.cs` (<https://github.com/emilianavt/OpenSeeFace>): each
//! face is a 1785-byte record in the host's byte order (little-endian on
//! every platform OpenSeeFace runs on), a datagram holds one or more:
//!
//! | Bytes | Field |
//! |---|---|
//! | 8 | `f64` time |
//! | 4 | `i32` face id |
//! | 8 | `f32` width, height |
//! | 8 | `f32` right eye open, left eye open (0 closed .. 1 open) |
//! | 1 | `u8` success (3D fit worked) |
//! | 4 | `f32` fit error |
//! | 16 | `f32` quaternion |
//! | 12 | `f32` Euler angles (degrees, `cv2.RQDecomp3x3`) |
//! | 12 | `f32` translation |
//! | 272 | 68 `f32` landmark confidences |
//! | 544 | 68 × (`f32` y, `f32` x) landmarks |
//! | 840 | 70 × 3 `f32` 3D points |
//! | 56 | 14 `f32` features: eye_l, eye_r, eyebrow steepness/updown/quirk l, r, mouth corner updown/inout l, r, mouth_open, mouth_wide |
//!
//! Conversion:
//! - head: the Euler angles as `OpenSee.cs` turns them into Unity angles
//!   (`y` negated, `z - 90`, `-(x + 180)`), then Unity to the standard frame
//!   ([`crate::coords`]); the card's calibrate button removes what is left of
//!   the camera angle;
//! - blink: `1 - eye open`, right eye first (the person's own right,
//!   landmarks 36-41);
//! - mouth: `mouth_open` and `mouth_wide` are relative to the tracker's
//!   running median, so they give `aa` and `ee` through a fixed gain. These
//!   are VRM presets, not ARKit: OpenSeeFace has no ARKit blend shapes.
//!
//! What has no primary source: the sign of yaw and roll for the person's own
//! left/right (use the card's mirror switch if the head turns the wrong way)
//! and the mouth gains (tuned guesses, documented in the constants).

use crate::coords::{unity_euler_degrees, unity_rotation};
use crate::{HumanoidBone, MotionFrame, VrmExpression};

/// Where `facetracker` sends by default.
pub const DEFAULT_PORT: u16 = 11573;
/// Bytes of one face record.
pub const RECORD_SIZE: usize = 8 + 4 + 2 * 4 + 2 * 4 + 1 + 4 + 4 * 4 + 3 * 4 + 3 * 4 + 4 * 68 + 4 * 2 * 68 + 4 * 3 * 70 + 4 * 14;
/// `mouth_open` that counts as fully open (`aa` = 1). Tuned guess.
const MOUTH_OPEN_GAIN: f32 = 2.5;
/// `mouth_wide` that counts as a full `ee`. Tuned guess.
const MOUTH_WIDE_GAIN: f32 = 2.0;

/// What one face record contained, before conversion.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Face {
    pub time: f64,
    pub id: i32,
    pub right_eye_open: f32,
    pub left_eye_open: f32,
    pub success: bool,
    pub quaternion: [f32; 4],
    pub euler: [f32; 3],
    pub translation: [f32; 3],
    /// The 14 features in sending order.
    pub features: [f32; 14],
}

/// Index of `mouth_open` in [`Face::features`].
pub const FEATURE_MOUTH_OPEN: usize = 12;
/// Index of `mouth_wide` in [`Face::features`].
pub const FEATURE_MOUTH_WIDE: usize = 13;

struct Reader<'a> {
    data: &'a [u8],
    at: usize,
}

impl Reader<'_> {
    fn take<const N: usize>(&mut self) -> [u8; N] {
        let mut out = [0; N];
        out.copy_from_slice(&self.data[self.at..self.at + N]);
        self.at += N;
        out
    }
    fn f32(&mut self) -> f32 {
        f32::from_le_bytes(self.take())
    }
    fn skip(&mut self, n: usize) {
        self.at += n;
    }
}

/// Parse every whole face record in a datagram. Trailing partial records are
/// ignored; never panics.
pub fn parse_packet(data: &[u8]) -> Vec<Face> {
    data.chunks_exact(RECORD_SIZE)
        .map(|record| {
            let mut r = Reader { data: record, at: 0 };
            let time = f64::from_le_bytes(r.take());
            let id = i32::from_le_bytes(r.take());
            r.skip(8); // width, height
            let right_eye_open = r.f32();
            let left_eye_open = r.f32();
            let success = r.take::<1>()[0] != 0;
            r.skip(4); // fit error
            let quaternion = [r.f32(), r.f32(), r.f32(), r.f32()];
            let euler = [r.f32(), r.f32(), r.f32()];
            let translation = [r.f32(), r.f32(), r.f32()];
            r.skip(4 * 68 + 4 * 2 * 68 + 4 * 3 * 70);
            let mut features = [0.0; 14];
            features.iter_mut().for_each(|f| *f = r.f32());
            Face { time, id, right_eye_open, left_eye_open, success, quaternion, euler, translation, features }
        })
        .collect()
}

/// `OpenSee.cs`'s raw Euler angles to Unity Euler degrees.
pub fn unity_degrees(euler: [f32; 3]) -> [f32; 3] {
    // readVector3 negates y; then z - 90 and -(x + 180), both `% 360`.
    let (x, y, z) = (euler[0], -euler[1], euler[2]);
    [-((x + 180.0) % 360.0), y, (z - 90.0) % 360.0]
}

fn unit(value: f32) -> f32 {
    if value.is_finite() { value.clamp(0.0, 1.0) } else { 0.0 }
}

/// One face as standard data stamped with `timestamp` seconds.
pub fn to_motion_frame(face: &Face, timestamp: f64) -> MotionFrame {
    let mut frame = MotionFrame::new(timestamp);
    let [x, y, z] = unity_degrees(face.euler);
    if let Some(head) = unity_rotation(unity_euler_degrees(x, y, z).to_array()) {
        frame.pose.set(HumanoidBone::Head, head);
    }
    let e = &mut frame.expressions;
    e.set(VrmExpression::BlinkRight, unit(1.0 - face.right_eye_open));
    e.set(VrmExpression::BlinkLeft, unit(1.0 - face.left_eye_open));
    e.set(VrmExpression::Aa, unit(face.features[FEATURE_MOUTH_OPEN] * MOUTH_OPEN_GAIN));
    e.set(VrmExpression::Ee, unit(face.features[FEATURE_MOUTH_WIDE] * MOUTH_WIDE_GAIN));
    frame
}

/// The first successfully tracked face of a datagram, converted.
pub fn convert(data: &[u8], timestamp: f64) -> Option<MotionFrame> {
    parse_packet(data).iter().find(|face| face.success).map(|face| to_motion_frame(face, timestamp))
}

/// Encode a face record the way `facetracker.py` does (for tests and tools).
pub fn encode_face(face: &Face) -> Vec<u8> {
    let mut out = Vec::with_capacity(RECORD_SIZE);
    out.extend_from_slice(&face.time.to_le_bytes());
    out.extend_from_slice(&face.id.to_le_bytes());
    let floats = |out: &mut Vec<u8>, values: &[f32]| values.iter().for_each(|v| out.extend_from_slice(&v.to_le_bytes()));
    floats(&mut out, &[640.0, 480.0, face.right_eye_open, face.left_eye_open]);
    out.push(face.success as u8);
    floats(&mut out, &[0.0]);
    floats(&mut out, &face.quaternion);
    floats(&mut out, &face.euler);
    floats(&mut out, &face.translation);
    floats(&mut out, &[1.0; 68]);
    floats(&mut out, &[0.0; 2 * 68]);
    floats(&mut out, &[0.0; 3 * 70]);
    floats(&mut out, &face.features);
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ExpressionKey;

    fn straight() -> Face {
        // Facing the camera: what facetracker reports for a level head.
        Face {
            time: 12.5,
            id: 0,
            right_eye_open: 1.0,
            left_eye_open: 1.0,
            success: true,
            quaternion: [0.0, 0.0, 0.0, 1.0],
            euler: [-180.0, 0.0, 90.0],
            translation: [0.0, 0.0, 50.0],
            features: [0.0; 14],
        }
    }

    fn weight(frame: &MotionFrame, preset: VrmExpression) -> f32 {
        frame.expressions.get(&ExpressionKey::Vrm(preset)).unwrap()
    }

    #[test]
    fn record_size_matches_openseeface() {
        assert_eq!(RECORD_SIZE, 1785);
        assert_eq!(encode_face(&straight()).len(), RECORD_SIZE);
    }

    #[test]
    fn round_trip_and_two_faces_per_datagram() {
        let mut second = straight();
        second.id = 1;
        second.features[FEATURE_MOUTH_OPEN] = 0.3;
        let mut packet = encode_face(&straight());
        packet.extend(encode_face(&second));
        packet.extend_from_slice(&[1, 2, 3]); // partial trailing record
        let faces = parse_packet(&packet);
        assert_eq!(faces.len(), 2);
        assert_eq!(faces[0], straight());
        assert_eq!(faces[1].id, 1);
        assert!((faces[1].features[FEATURE_MOUTH_OPEN] - 0.3).abs() < 1e-6);
    }

    #[test]
    fn level_head_is_identity_and_open_eyes_do_not_blink() {
        let frame = convert(&encode_face(&straight()), 1.0).unwrap();
        let head = frame.pose.get(HumanoidBone::Head).unwrap();
        assert!(head.angle_between(crate::Quat::IDENTITY) < 1e-3, "{head:?}");
        assert_eq!(weight(&frame, VrmExpression::BlinkLeft), 0.0);
        assert_eq!(weight(&frame, VrmExpression::Aa), 0.0);
    }

    #[test]
    fn closed_eye_and_open_mouth() {
        let mut face = straight();
        face.right_eye_open = 0.1;
        face.left_eye_open = 0.8;
        face.features[FEATURE_MOUTH_OPEN] = 1.0;
        face.features[FEATURE_MOUTH_WIDE] = -0.5;
        let frame = to_motion_frame(&face, 0.0);
        assert!((weight(&frame, VrmExpression::BlinkRight) - 0.9).abs() < 1e-6);
        assert!((weight(&frame, VrmExpression::BlinkLeft) - 0.2).abs() < 1e-6);
        assert_eq!(weight(&frame, VrmExpression::Aa), 1.0);
        assert_eq!(weight(&frame, VrmExpression::Ee), 0.0);
    }

    #[test]
    fn pitch_moves_the_head() {
        let mut face = straight();
        face.euler[0] = -160.0; // 20 degrees away from level
        let frame = to_motion_frame(&face, 0.0);
        let angle = frame.pose.get(HumanoidBone::Head).unwrap().angle_between(crate::Quat::IDENTITY);
        assert!((angle.to_degrees() - 20.0).abs() < 0.1, "{}", angle.to_degrees());
    }

    #[test]
    fn failed_fits_and_garbage_give_nothing() {
        let mut face = straight();
        face.success = false;
        assert!(convert(&encode_face(&face), 0.0).is_none());
        assert!(convert(&[0u8; 100], 0.0).is_none());
        assert!(convert(&[], 0.0).is_none());
        let mut nan = straight();
        nan.right_eye_open = f32::NAN;
        let frame = to_motion_frame(&nan, 0.0);
        assert_eq!(weight(&frame, VrmExpression::BlinkRight), 0.0);
    }
}
