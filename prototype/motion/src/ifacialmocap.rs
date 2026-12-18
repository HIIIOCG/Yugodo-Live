//! iFacialMocap text frames to standard motion data.
//!
//! One frame looks like
//!
//! ```text
//! eyeBlink_L-5|jawOpen-2|...|=head#rx,ry,rz,px,py,pz|rightEye#x,y,z|leftEye#x,y,z|
//! ```
//!
//! Blend shapes are `name-value` (v1) or `name&value` (v2), values 0..100.
//! Head and eye angles are Euler angles in degrees, composed in Unity's
//! order but turning the standard (right-handed) way: `+x` looks down, `+y`
//! turns towards the person's own left, `+z` tilts the top of the head
//! towards their right shoulder.
//!
//! Conversion rules (the same as Yugo's iFacialMocap receiver):
//!
//! - blend shape names become ARKit names (`eyeBlink_L` to `eyeBlinkLeft`),
//!   values are divided by 100 and clamped to 0..=1; names that are not ARKit
//!   shapes are kept as custom expressions;
//! - the head rotation becomes the `head` bone, the eye rotations the
//!   `leftEye` / `rightEye` bones: Euler angles composed in Unity's order
//!   (Z, then X, then Y) and used as they are, with no Unity-to-standard
//!   flip. The official sample proves it: both eyes look in
//!   (`eyeLookIn_R`, `eyeLookIn_L`) while `rightEye` has `y = +2.4` and
//!   `leftEye` `y = -1.7`, so `+y` turns towards the person's left, which is
//!   `+y` in the standard frame and `-y` in Unity's. Flipping as if the
//!   values were Unity's turned the head and eyes the wrong way;
//! - the head position is not used.
//!
//! Mirroring swaps left and right expressions and eyes and negates yaw and
//! roll, which is what [`crate::MotionFrame::mirrored`] does to the result.

use crate::coords::{normalized, unity_euler_degrees};
use crate::{ExpressionKey, HumanoidBone, MotionFrame};

/// Most blend shapes kept from one frame (ARKit sends 52).
pub const MAX_BLENDSHAPES: usize = 256;
const MAX_NAME_LEN: usize = 64;

/// What one iFacialMocap frame contained, before conversion.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct RawFrame {
    /// Blend shape name as sent, value as sent (normally 0..100).
    pub blendshapes: Vec<(String, f32)>,
    /// Head Euler angles in degrees `[x, y, z]`.
    pub head_degrees: Option<[f32; 3]>,
    /// Head position `[x, y, z]` as sent (unused by the conversion).
    pub head_position: Option<[f32; 3]>,
    pub right_eye_degrees: Option<[f32; 3]>,
    pub left_eye_degrees: Option<[f32; 3]>,
}

impl RawFrame {
    pub fn is_empty(&self) -> bool {
        self.blendshapes.is_empty()
            && self.head_degrees.is_none()
            && self.right_eye_degrees.is_none()
            && self.left_eye_degrees.is_none()
    }
}

/// Conversion options.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Options {
    /// Swap left and right, so the character moves like a mirror image.
    pub mirror: bool,
}

/// Parse one frame of text. Never panics; anything unparsable is skipped.
pub fn parse_frame(text: &str) -> RawFrame {
    let mut frame = RawFrame::default();
    for token in text.split('|') {
        let token = token.trim().trim_matches('\0');
        if token.is_empty() {
            continue;
        }
        if let Some((name, list)) = token.split_once('#') {
            let numbers = parse_numbers(list);
            match name.trim_start_matches('=') {
                "head" => {
                    if numbers.len() >= 3 {
                        frame.head_degrees = Some([numbers[0], numbers[1], numbers[2]]);
                    }
                    if numbers.len() >= 6 {
                        frame.head_position = Some([numbers[3], numbers[4], numbers[5]]);
                    }
                }
                "rightEye" if numbers.len() >= 3 => {
                    frame.right_eye_degrees = Some([numbers[0], numbers[1], numbers[2]]);
                }
                "leftEye" if numbers.len() >= 3 => {
                    frame.left_eye_degrees = Some([numbers[0], numbers[1], numbers[2]]);
                }
                _ => {}
            }
            continue;
        }
        if frame.blendshapes.len() >= MAX_BLENDSHAPES {
            continue;
        }
        if let Some((name, value)) = parse_blendshape(token) {
            frame.blendshapes.push((name.to_string(), value));
        }
    }
    frame
}

/// `name-value` or `name&value`.
fn parse_blendshape(token: &str) -> Option<(&str, f32)> {
    let (name, value) = token.split_once('&').or_else(|| token.split_once('-'))?;
    let name = name.trim();
    if name.is_empty() || name.len() > MAX_NAME_LEN || name.starts_with('=') {
        return None;
    }
    let value: f32 = value.trim().parse().ok()?;
    value.is_finite().then_some((name, value))
}

/// Comma-separated finite numbers; stops at the first one that is not.
fn parse_numbers(list: &str) -> Vec<f32> {
    list.split(',')
        .map(|part| part.trim().parse::<f32>())
        .take_while(|value| matches!(value, Ok(v) if v.is_finite()))
        .map(|value| value.unwrap_or(0.0))
        .take(6)
        .collect()
}

/// iFacialMocap Euler degrees to a rotation in the standard frame (Unity's
/// composition order, standard axes: see the module notes).
fn euler_to_standard(degrees: [f32; 3]) -> Option<glam::Quat> {
    normalized(unity_euler_degrees(degrees[0], degrees[1], degrees[2]))
}

/// Convert a parsed frame into standard data stamped with `timestamp` seconds.
pub fn to_motion_frame(raw: &RawFrame, timestamp: f64, options: Options) -> MotionFrame {
    let mut frame = MotionFrame::new(timestamp);
    for (name, value) in &raw.blendshapes {
        frame.expressions.set(ExpressionKey::from_name_loose(name), value / 100.0);
    }
    let bones = [
        (HumanoidBone::Head, raw.head_degrees),
        (HumanoidBone::RightEye, raw.right_eye_degrees),
        (HumanoidBone::LeftEye, raw.left_eye_degrees),
    ];
    for (bone, degrees) in bones {
        if let Some(q) = degrees.and_then(euler_to_standard) {
            frame.pose.set(bone, q);
        }
    }
    if options.mirror { frame.mirrored() } else { frame }
}

/// Parse and convert in one step.
pub fn convert(text: &str, timestamp: f64, options: Options) -> MotionFrame {
    to_motion_frame(&parse_frame(text), timestamp, options)
}

/// A recording file: one frame per line, `#` lines are comments, frames are
/// `frames_per_second` apart starting at 0.
pub fn parse_recording(text: &str, frames_per_second: f64, options: Options) -> Vec<MotionFrame> {
    text.lines()
        .map(str::trim)
        .filter(|line| !line.is_empty() && !line.starts_with('#'))
        .enumerate()
        .map(|(index, line)| convert(line, index as f64 / frames_per_second, options))
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::coords::angle_between;
    use crate::{ArkitBlendShape, Quat, Vec3};

    /// A frame from iFacialMocap's own documentation (also used by the
    /// prototype's parser tests).
    const OFFICIAL_SAMPLE: &str = "mouthSmile_R-0|eyeLookOut_L-0|mouthUpperUp_L-11|eyeWide_R-0|mouthClose-8|mouthPucker-4|mouthRollLower-9|eyeBlink_R-7|eyeLookDown_L-1|cheekSquint_R-11|eyeBlink_L-7|tongueOut-0|jawRight-0|eyeLookIn_R-9|cheekSquint_L-11|mouthDimple_L-10|mouthPress_L-4|eyeSquint_L-11|mouthRight-0|mouthShrugLower-0|eyeLookUp_R-0|eyeLookOut_R-0|mouthPress_R-5|cheekPuff-2|jawForward-1|1|mouthLowerDown_L-9|mouthFrown_L-6|mouthShrugUpper-26|browOuterUp_L-4|browInnerUp-20|mouthDimple_R-10|browDown_R-0|mouthUpperUp_R-10|mouthRollUpper-8|mouthFunnel-12|mouthStretch_R-21|mouthFrown_R-13|eyeLookDown_R-17|jawOpen-12|jawLeft-0|browDown_L-0|mouthSmile_L-0|noseSneer_R-18|mouthLowerDown_R-8|noseSneer_L-21|eyeWide_L-0|mouthStretch_L-21|browOuterUp_R-4|eyeLookIn_L-4|eyeSquint_R-11|eyeLookUp_L-0|mouthLeft-0|=head#-21.488958,-6.038993,-6.6019735,-0.030653415,-0.10287084,-0.6584072|rightEye#6.0297494,2.4403017,0.25649446|leftEye#6.034903,-1.6660284,-0.17520553|";

    fn weight(frame: &MotionFrame, shape: ArkitBlendShape) -> Option<f32> {
        frame.expressions.get(&shape.into())
    }

    #[test]
    fn official_sample_converts_fully() {
        let frame = convert(OFFICIAL_SAMPLE, 0.0, Options::default());
        assert_eq!(frame.expressions.len(), 52);
        assert!(frame.expressions.iter().all(|(key, _)| matches!(key, ExpressionKey::Arkit(_))));
        assert_eq!(weight(&frame, ArkitBlendShape::EyeBlinkLeft), Some(0.07));
        assert_eq!(weight(&frame, ArkitBlendShape::MouthShrugUpper), Some(0.26));
        assert!(frame.pose.get(HumanoidBone::Head).is_some());
        assert!(frame.pose.get(HumanoidBone::LeftEye).is_some());
        assert!(frame.pose.get(HumanoidBone::RightEye).is_some());
        assert_eq!(frame.pose.len(), 3);
    }

    #[test]
    fn v2_ampersand_values_and_clamping() {
        let frame = convert("jawOpen&37|eyeLookOut_L&-12|cheekPuff&250|", 1.5, Options::default());
        assert_eq!(frame.timestamp, 1.5);
        assert_eq!(weight(&frame, ArkitBlendShape::JawOpen), Some(0.37));
        assert_eq!(weight(&frame, ArkitBlendShape::EyeLookOutLeft), Some(0.0));
        assert_eq!(weight(&frame, ArkitBlendShape::CheekPuff), Some(1.0));
    }

    #[test]
    fn head_yaw_turns_about_y_and_mirrors() {
        let text = "=head#0,30,0,0,0,0|";
        let plain = convert(text, 0.0, Options::default());
        let head = plain.pose.get(HumanoidBone::Head).unwrap();
        // +30 degrees about Y stays +30 degrees about Y (towards the left).
        assert!(angle_between(head, Quat::from_rotation_y(30.0f32.to_radians())) < 1e-5);

        let mirrored = convert(text, 0.0, Options { mirror: true });
        let head = mirrored.pose.get(HumanoidBone::Head).unwrap();
        assert!(angle_between(head, Quat::from_rotation_y((-30.0f32).to_radians())) < 1e-5);
    }

    /// Where the character's face points after `q` (it faces +Z, its left is +X).
    fn forward(q: Quat) -> Vec3 {
        q * Vec3::Z
    }

    #[test]
    fn every_head_axis_turns_like_the_person() {
        // Yaw: the person turns to their own left, the character to its left (+X).
        let left = convert("=head#0,25,0|", 0.0, Options::default());
        let f = forward(left.pose.get(HumanoidBone::Head).unwrap());
        assert!(f.x > 0.4 && f.y.abs() < 1e-5, "{f:?}");
        // Mirrored, it turns to its right instead, like a mirror image.
        let mirrored = convert("=head#0,25,0|", 0.0, Options { mirror: true });
        let f = forward(mirrored.pose.get(HumanoidBone::Head).unwrap());
        assert!(f.x < -0.4, "{f:?}");

        // Pitch: +x looks down, mirrored or not.
        for mirror in [false, true] {
            let down = convert("=head#20,0,0|", 0.0, Options { mirror });
            let f = forward(down.pose.get(HumanoidBone::Head).unwrap());
            assert!(f.y < -0.3 && f.x.abs() < 1e-5, "{f:?}");
        }

        // Roll: +z tips the top of the head towards the right shoulder (-X).
        let tilt = convert("=head#0,0,20|", 0.0, Options::default());
        let up = tilt.pose.get(HumanoidBone::Head).unwrap() * Vec3::Y;
        assert!(up.x < -0.3, "{up:?}");
        let tilt = convert("=head#0,0,20|", 0.0, Options { mirror: true });
        let up = tilt.pose.get(HumanoidBone::Head).unwrap() * Vec3::Y;
        assert!(up.x > 0.3, "{up:?}");
    }

    #[test]
    fn official_sample_eyes_look_in_and_down_like_their_blendshapes() {
        // The sample has eyeLookIn_R 9, eyeLookIn_L 4 and eyeLookDown on both:
        // each eye turns towards the nose and down.
        let frame = convert(OFFICIAL_SAMPLE, 0.0, Options::default());
        let right = forward(frame.pose.get(HumanoidBone::RightEye).unwrap());
        let left = forward(frame.pose.get(HumanoidBone::LeftEye).unwrap());
        // The right eye sits on -X, so in is +X; the left eye's in is -X.
        assert!(right.x > 0.0 && left.x < 0.0, "{right:?} {left:?}");
        assert!(right.y < 0.0 && left.y < 0.0, "{right:?} {left:?}");
        // Mirrored, the eyes swap bones and still look in.
        let mirrored = convert(OFFICIAL_SAMPLE, 0.0, Options { mirror: true });
        let right = forward(mirrored.pose.get(HumanoidBone::RightEye).unwrap());
        let left = forward(mirrored.pose.get(HumanoidBone::LeftEye).unwrap());
        assert!(right.x > 0.0 && left.x < 0.0, "{right:?} {left:?}");
    }

    #[test]
    fn head_pitch_survives_mirroring() {
        let plain = convert("=head#20,0,0|", 0.0, Options::default());
        let mirrored = convert("=head#20,0,0|", 0.0, Options { mirror: true });
        let a = plain.pose.get(HumanoidBone::Head).unwrap();
        let b = mirrored.pose.get(HumanoidBone::Head).unwrap();
        assert!(angle_between(a, b) < 1e-5);
        assert!(angle_between(a, Quat::from_rotation_x(20.0f32.to_radians())) < 1e-5);
    }

    #[test]
    fn mirror_swaps_sides() {
        let text = "eyeBlink_L-80|mouthLeft-40|=head#0,0,0|leftEye#0,10,0|";
        let frame = convert(text, 0.0, Options { mirror: true });
        assert_eq!(weight(&frame, ArkitBlendShape::EyeBlinkRight), Some(0.8));
        assert_eq!(weight(&frame, ArkitBlendShape::MouthRight), Some(0.4));
        assert_eq!(weight(&frame, ArkitBlendShape::EyeBlinkLeft), None);
        assert!(frame.pose.get(HumanoidBone::RightEye).is_some());
        assert!(frame.pose.get(HumanoidBone::LeftEye).is_none());
    }

    #[test]
    fn garbage_never_panics_and_yields_little() {
        for text in [
            "", "|", "=head#", "=head#a,b,c", "=head#1,2", "rightEye#1,2|leftEye#",
            "1|x|-|oops-1-2|=junk|bogus#9,9,9|leftEye#7,8,9,zzz|", "jawOpen-NaN|",
            "\0\0\0", "名前-5|",
        ] {
            let raw = parse_frame(text);
            let frame = to_motion_frame(&raw, 0.0, Options::default());
            assert!(frame.pose.iter().all(|(_, q)| q.is_finite()));
        }
        assert!(parse_frame("=head#a,b,c").head_degrees.is_none());
        assert_eq!(parse_frame("leftEye#7,8,9,zzz").left_eye_degrees, Some([7.0, 8.0, 9.0]));
        assert!(parse_frame("jawOpen-NaN|").blendshapes.is_empty());
    }

    #[test]
    fn synthetic_recording_in_samples() {
        let path = concat!(env!("CARGO_MANIFEST_DIR"), "/../samples/generated/synthetic-face-30s.txt");
        let text = std::fs::read_to_string(path).expect("sample recording should exist");
        let frames = parse_recording(&text, 60.0, Options::default());
        assert_eq!(frames.len(), 1800);
        assert!((frames[1799].timestamp - 1799.0 / 60.0).abs() < 1e-9);

        let mut head_moves = false;
        for frame in &frames {
            assert_eq!(frame.expressions.len(), 52, "every ARKit shape in every frame");
            assert!(frame.expressions.iter().all(|(key, w)| {
                matches!(key, ExpressionKey::Arkit(_)) && (0.0..=1.0).contains(&w)
            }));
            let head = frame.pose.get(HumanoidBone::Head).expect("head in every frame");
            assert!(frame.pose.get(HumanoidBone::LeftEye).is_some());
            assert!(frame.pose.get(HumanoidBone::RightEye).is_some());
            if angle_between(head, Quat::IDENTITY) > 5.0f32.to_radians() {
                head_moves = true;
            }
            // The head never turns past a believable range.
            let forward = head * Vec3::Z;
            assert!(forward.z > 0.3, "{forward:?}");
        }
        assert!(head_moves, "the recording contains head motion");

        // Mirrored recording: same frame count, blinks moved to the other eye.
        let mirrored = parse_recording(&text, 60.0, Options { mirror: true });
        for (a, b) in frames.iter().zip(&mirrored) {
            assert_eq!(
                weight(a, ArkitBlendShape::EyeBlinkLeft),
                weight(b, ArkitBlendShape::EyeBlinkRight)
            );
        }
    }
}
