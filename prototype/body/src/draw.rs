//! Landmark overlays for checking results by eye.

use std::collections::BTreeMap;
use std::path::Path;

use connect_motion::{HumanoidBone as B, HumanoidPose};
use glam::{Quat, Vec2, Vec3};

use crate::Observation;
use crate::image_ops::{Frame, Roi};

/// Upper-body pose connections (MediaPipe numbering).
const POSE_LINES: [(usize, usize); 12] = [
    (11, 12),
    (11, 13),
    (13, 15),
    (12, 14),
    (14, 16),
    (11, 23),
    (12, 24),
    (23, 24),
    (15, 17),
    (15, 19),
    (16, 18),
    (16, 20),
];

/// Hand connections.
const HAND_LINES: [(usize, usize); 21] = [
    (0, 1),
    (1, 2),
    (2, 3),
    (3, 4),
    (0, 5),
    (5, 6),
    (6, 7),
    (7, 8),
    (5, 9),
    (9, 10),
    (10, 11),
    (11, 12),
    (9, 13),
    (13, 14),
    (14, 15),
    (15, 16),
    (13, 17),
    (0, 17),
    (17, 18),
    (18, 19),
    (19, 20),
];

type Rgb = [u8; 3];

fn put(frame: &mut Frame, x: i64, y: i64, color: Rgb) {
    if x < 0 || y < 0 || x >= frame.width as i64 || y >= frame.height as i64 {
        return;
    }
    let i = (y as usize * frame.width as usize + x as usize) * 3;
    frame.rgb[i..i + 3].copy_from_slice(&color);
}

fn dot(frame: &mut Frame, p: Vec2, radius: f32, color: Rgb) {
    let r = radius.ceil() as i64;
    for dy in -r..=r {
        for dx in -r..=r {
            if ((dx * dx + dy * dy) as f32) <= radius * radius {
                put(frame, p.x as i64 + dx, p.y as i64 + dy, color);
            }
        }
    }
}

fn line(frame: &mut Frame, a: Vec2, b: Vec2, width: f32, color: Rgb) {
    let steps = (b - a).length().ceil().max(1.0) as usize;
    for i in 0..=steps {
        dot(
            frame,
            a.lerp(b, i as f32 / steps as f32),
            width * 0.5,
            color,
        );
    }
}

fn outline(frame: &mut Frame, roi: &Roi, color: Rgb) {
    let c = roi.corners();
    for i in 0..4 {
        line(frame, c[i], c[(i + 1) % 4], 1.0, color);
    }
}

/// Draw the observation onto a copy of `frame`.
pub fn overlay(frame: &Frame, observation: &Observation) -> Frame {
    let mut out = frame.clone();
    let scale = (frame.width.max(frame.height) as f32 / 720.0).max(0.5);
    if let Some(pose) = &observation.pose {
        outline(&mut out, &pose.roi, [255, 255, 0]);
        for (a, b) in POSE_LINES {
            if pose.visibility[a] > 0.5 && pose.visibility[b] > 0.5 {
                line(
                    &mut out,
                    pose.image[a].truncate(),
                    pose.image[b].truncate(),
                    3.0 * scale,
                    [0, 255, 0],
                );
            }
        }
        for (i, p) in pose.image.iter().take(33).enumerate() {
            if pose.visibility[i] > 0.5 {
                dot(&mut out, p.truncate(), 3.0 * scale, [255, 0, 0]);
            }
        }
    }
    for (hand, color) in [
        (&observation.left_hand, [0, 160, 255]),
        (&observation.right_hand, [255, 100, 200]),
    ] {
        let Some(hand) = hand else { continue };
        outline(&mut out, &hand.roi, color);
        for (a, b) in HAND_LINES {
            line(
                &mut out,
                hand.image[a].truncate(),
                hand.image[b].truncate(),
                2.0 * scale,
                color,
            );
        }
        for p in &hand.image {
            dot(&mut out, p.truncate(), 2.5 * scale, [255, 255, 255]);
        }
    }
    out
}

pub fn save_png(frame: &Frame, path: &Path) -> Result<(), image::ImageError> {
    image::save_buffer(
        path,
        &frame.rgb,
        frame.width,
        frame.height,
        image::ExtendedColorType::Rgb8,
    )
}

/// Bone heads relative to the parent's head, in the parent's rest frame
/// (left side; the right side is mirrored). Rough adult proportions, only
/// for drawing.
const SKELETON: [(B, Option<B>, [f32; 3]); 28] = [
    (B::Hips, None, [0.0, 0.0, 0.0]),
    (B::Spine, Some(B::Hips), [0.0, 0.10, 0.0]),
    (B::Chest, Some(B::Spine), [0.0, 0.12, 0.0]),
    (B::UpperChest, Some(B::Chest), [0.0, 0.12, 0.0]),
    (B::Neck, Some(B::UpperChest), [0.0, 0.14, 0.0]),
    (B::Head, Some(B::Neck), [0.0, 0.08, 0.0]),
    (B::LeftShoulder, Some(B::UpperChest), [0.03, 0.10, 0.0]),
    (B::LeftUpperArm, Some(B::LeftShoulder), [0.12, 0.0, 0.0]),
    (B::LeftLowerArm, Some(B::LeftUpperArm), [0.28, 0.0, 0.0]),
    (B::LeftHand, Some(B::LeftLowerArm), [0.25, 0.0, 0.0]),
    (
        B::LeftThumbMetacarpal,
        Some(B::LeftHand),
        [0.02, -0.01, 0.025],
    ),
    (
        B::LeftThumbProximal,
        Some(B::LeftThumbMetacarpal),
        [0.028, 0.0, 0.028],
    ),
    (
        B::LeftThumbDistal,
        Some(B::LeftThumbProximal),
        [0.021, 0.0, 0.021],
    ),
    (B::LeftIndexProximal, Some(B::LeftHand), [0.09, 0.0, 0.025]),
    (
        B::LeftIndexIntermediate,
        Some(B::LeftIndexProximal),
        [0.04, 0.0, 0.0],
    ),
    (
        B::LeftIndexDistal,
        Some(B::LeftIndexIntermediate),
        [0.025, 0.0, 0.0],
    ),
    (B::LeftMiddleProximal, Some(B::LeftHand), [0.095, 0.0, 0.0]),
    (
        B::LeftMiddleIntermediate,
        Some(B::LeftMiddleProximal),
        [0.045, 0.0, 0.0],
    ),
    (
        B::LeftMiddleDistal,
        Some(B::LeftMiddleIntermediate),
        [0.028, 0.0, 0.0],
    ),
    (B::LeftRingProximal, Some(B::LeftHand), [0.09, 0.0, -0.02]),
    (
        B::LeftRingIntermediate,
        Some(B::LeftRingProximal),
        [0.04, 0.0, 0.0],
    ),
    (
        B::LeftRingDistal,
        Some(B::LeftRingIntermediate),
        [0.025, 0.0, 0.0],
    ),
    (B::LeftLittleProximal, Some(B::LeftHand), [0.08, 0.0, -0.04]),
    (
        B::LeftLittleIntermediate,
        Some(B::LeftLittleProximal),
        [0.03, 0.0, 0.0],
    ),
    (
        B::LeftLittleDistal,
        Some(B::LeftLittleIntermediate),
        [0.02, 0.0, 0.0],
    ),
    // Tips: drawn from the bone head along the bone (marker entries).
    (B::LeftEye, Some(B::Head), [0.0, 0.15, 0.0]),
    (B::RightEye, Some(B::Head), [0.0, 0.15, 0.0]),
    (B::Jaw, Some(B::Head), [0.0, 0.15, 0.0]),
];

/// Bones whose segment is drawn to a tip of this length (along rest ±X).
const TIP: f32 = 0.02;

/// Front view of `pose` on a fixed-proportion skeleton (forward
/// kinematics), as the camera sees the character: its left on the image's
/// right. Bones without data are drawn grey at their rest rotation. The
/// panel's top bar is `accent`.
pub fn skeleton_panel(pose: &HumanoidPose, side: u32, accent: Rgb) -> Frame {
    let mut out = Frame::black(side, side);
    for p in out.rgb.as_chunks_mut::<3>().0 {
        p.copy_from_slice(&[24, 24, 28]);
    }
    let s = side as f32;
    for y in 0..(s * 0.02) as i64 {
        for x in 0..side as i64 {
            put(&mut out, x, y, accent);
        }
    }
    let scale = s / 1.3;
    let project = |p: Vec3| Vec2::new(s * 0.5 + p.x * scale, s * 0.9 - p.y * scale);
    let mut world: BTreeMap<B, (Vec3, Quat)> = BTreeMap::new();
    let mut entries: Vec<(B, Option<B>, Vec3)> = Vec::new();
    for (bone, parent, offset) in SKELETON {
        let offset = Vec3::from_array(offset);
        entries.push((bone, parent, offset));
        if bone.name().starts_with("left") && !matches!(bone, B::LeftEye) {
            entries.push((
                bone.mirrored(),
                parent.map(B::mirrored),
                Vec3::new(-offset.x, offset.y, offset.z),
            ));
        }
    }
    for (bone, parent, offset) in entries {
        let (head, parent_rotation) = match parent {
            Some(p) => {
                let (pos, rot) = world[&p];
                (pos + rot * offset, rot)
            }
            None => (Vec3::ZERO, Quat::IDENTITY),
        };
        let marker = matches!(bone, B::LeftEye | B::RightEye | B::Jaw);
        let local = pose.get(bone);
        let rotation = parent_rotation * local.unwrap_or(Quat::IDENTITY);
        if !marker {
            world.insert(bone, (head, rotation));
        }
        let Some(parent) = parent else { continue };
        let color = if marker || local.is_some() || pose.get(parent).is_some() {
            if bone.name().starts_with("left") {
                [80, 170, 255]
            } else if bone.name().starts_with("right") {
                [255, 120, 190]
            } else {
                [230, 230, 230]
            }
        } else {
            [90, 90, 90]
        };
        let from = world[&parent].0;
        if !marker || bone == B::Jaw {
            line(&mut out, project(from), project(head), s / 240.0, color);
        }
        let name = bone.name();
        if name.ends_with("Distal") {
            let sign = if name.starts_with("left") { 1.0 } else { -1.0 };
            let tip_dir = if name.contains("Thumb") {
                Vec3::new(sign, 0.0, 1.0).normalize()
            } else {
                Vec3::X * sign
            };
            line(
                &mut out,
                project(head),
                project(head + rotation * tip_dir * TIP),
                s / 240.0,
                color,
            );
        }
        dot(&mut out, project(head), s / 220.0, [255, 255, 255]);
    }
    out
}

/// Frames placed left to right (all the same height).
pub fn side_by_side(frames: &[Frame]) -> Frame {
    let height = frames.iter().map(|f| f.height).max().unwrap_or(0);
    let width = frames.iter().map(|f| f.width).sum();
    let mut out = Frame::black(width, height);
    let mut x0 = 0usize;
    for f in frames {
        for y in 0..f.height as usize {
            let src = &f.rgb[y * f.width as usize * 3..(y + 1) * f.width as usize * 3];
            let start = (y * width as usize + x0) * 3;
            out.rgb[start..start + src.len()].copy_from_slice(src);
        }
        x0 += f.width as usize;
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn panels_draw_and_combine() {
        let mut pose = HumanoidPose::new();
        pose.set(B::LeftUpperArm, Quat::from_rotation_z(-1.2));
        let panel = skeleton_panel(&pose, 200, [255, 0, 0]);
        assert_eq!((panel.width, panel.height), (200, 200));
        assert!(
            panel.rgb.as_chunks::<3>().0.contains(&[80, 170, 255]),
            "left arm drawn in blue"
        );
        let both = side_by_side(&[panel.clone(), Frame::black(100, 200)]);
        assert_eq!((both.width, both.height), (300, 200));
        assert_eq!(&both.rgb[0..3], &[255, 0, 0]);
    }
}
