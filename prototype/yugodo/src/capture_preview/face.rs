//! Desktop adaptation of VMCFacial's FaceBlend, FaceRig and FaceStage.
//! The portable rest mesh uses centimetres. Expression values deform it before head rotation.
use super::{BACKGROUND, SIDE};
use connect_motion::{ArkitBlendShape as A, ExpressionKey, HumanoidBone, MotionFrame};
use glam::{Quat, Vec2, Vec3};
use image::{Rgb, RgbImage};
use std::sync::OnceLock;

const EYES: [[usize; 16]; 2] = [
    [
        33, 7, 163, 144, 145, 153, 154, 155, 133, 173, 157, 158, 159, 160, 161, 246,
    ],
    [
        263, 249, 390, 373, 374, 380, 381, 382, 362, 398, 384, 385, 386, 387, 388, 466,
    ],
];
const MOUTH: [usize; 20] = [
    78, 95, 88, 178, 87, 14, 317, 402, 318, 324, 308, 415, 310, 311, 312, 13, 82, 81, 80, 191,
];

struct Mesh {
    rest: Vec<Vec3>,
    triangles: Vec<[usize; 3]>,
}

fn mesh() -> &'static Mesh {
    static MESH: OnceLock<Mesh> = OnceLock::new();
    MESH.get_or_init(|| {
        let mut rest = Vec::new();
        let mut triangles = Vec::new();
        for line in include_str!("../../assets/capture-face/canonical.obj").lines() {
            let mut fields = line.split_ascii_whitespace();
            match fields.next() {
                Some("v") => rest.push(Vec3::from_array(std::array::from_fn(|_| {
                    fields.next().unwrap().parse().unwrap()
                }))),
                Some("f") => {
                    let tri = std::array::from_fn(|_| {
                        fields
                            .next()
                            .unwrap()
                            .split('/')
                            .next()
                            .unwrap()
                            .parse::<usize>()
                            .unwrap()
                            - 1
                    });
                    if !EYES.iter().any(|rim| tri.iter().all(|v| rim.contains(v)))
                        && !tri.iter().all(|v| MOUTH.contains(v))
                    {
                        triangles.push(tri);
                    }
                }
                _ => {}
            }
        }
        Mesh { rest, triangles }
    })
}

pub(super) struct Surface {
    pub(super) image: RgbImage,
    pub(super) depth: Vec<f32>,
    pub(super) head: Quat,
}

impl Surface {
    /// Keep coverage independent of brightness so pupils and mouth shadows stay opaque.
    pub(super) fn into_transparent(self) -> image::RgbaImage {
        let width = self.image.width() as usize;
        image::RgbaImage::from_fn(width as u32, self.image.height(), |x, y| {
            let [r, g, b] = self.image.get_pixel(x, y).0;
            image::Rgba([
                r,
                g,
                b,
                if self.depth[y as usize * width + x as usize].is_finite() {
                    255
                } else {
                    0
                },
            ])
        })
    }
    pub(super) fn project(&self, p: Vec3) -> Vec3 {
        let p = self.head * (p - Vec3::new(0.0, -0.4, 2.5));
        let size = self.image.width() as f32;
        let scale = size * (7.9 / SIDE as f32);
        Vec3::new(size * 0.5 + p.x * scale, size * 0.49 - p.y * scale, p.z)
    }

    /// Orthographic triangles with interpolated colour, including masks behind the lids and lips.
    pub(super) fn triangle(&mut self, points: [Vec3; 3], color: impl Fn(Vec3) -> u8) {
        self.triangle_rgb(points, |w| Rgb([color(w); 3]));
    }

    pub(super) fn triangle_rgb(&mut self, points: [Vec3; 3], color: impl Fn(Vec3) -> Rgb<u8>) {
        let [a, b, c] = points.map(|p| self.project(p));
        let ab = (b - a).truncate();
        let ac = (c - a).truncate();
        let area = ab.perp_dot(ac);
        if area.abs() < 0.005 {
            return;
        }
        let lo = a.min(b).min(c).floor().max(Vec3::ZERO);
        let hi = a
            .max(b)
            .max(c)
            .ceil()
            .min(Vec3::splat((self.image.width() - 1) as f32));
        for y in lo.y as i32..=hi.y as i32 {
            for x in lo.x as i32..=hi.x as i32 {
                let delta = Vec2::new(x as f32 + 0.5, y as f32 + 0.5) - a.truncate();
                let u = delta.perp_dot(ac) / area;
                let v = ab.perp_dot(delta) / area;
                let w = 1.0 - u - v;
                if w.min(u).min(v) < -0.0001 {
                    continue;
                }
                let depth = a.z * w + b.z * u + c.z * v;
                let i = y as usize * self.image.width() as usize + x as usize;
                if depth >= self.depth[i] {
                    self.depth[i] = depth;
                    self.image
                        .put_pixel(x as u32, y as u32, color(Vec3::new(w, u, v)));
                }
            }
        }
    }

    fn opening(&mut self, vertices: &[Vec3], rim: &[usize], shade: impl Fn(Vec3) -> u8) {
        let middle = rim.iter().map(|&i| vertices[i]).sum::<Vec3>() / rim.len() as f32;
        for (&a, &b) in rim.iter().zip(rim.iter().cycle().skip(1)) {
            let points = [middle, vertices[a], vertices[b]];
            self.triangle(points, |w| {
                shade(points[0] * w.x + points[1] * w.y + points[2] * w.z)
            });
        }
    }
}

pub(super) fn render(frame: &MotionFrame) -> image::RgbaImage {
    let mut weights = [0.0; A::ALL.len()];
    for (key, value) in frame.expressions.iter() {
        if let ExpressionKey::Arkit(shape) = key {
            weights[*shape as usize] = value;
        }
    }
    let weight = |key: A| weights[key as usize];
    let mesh = mesh();
    let head = frame.pose.get(HumanoidBone::Head).unwrap_or(Quat::IDENTITY);
    let mut surface = Surface {
        image: RgbImage::from_pixel(SIDE, SIDE, BACKGROUND),
        depth: vec![f32::NEG_INFINITY; (SIDE * SIDE) as usize],
        head,
    };
    let jaw = weight(A::JawOpen);
    let pucker = weight(A::MouthPucker) + 0.55 * weight(A::MouthFunnel);
    let slide = weight(A::MouthLeft) - weight(A::MouthRight);
    let jaw_side = weight(A::JawLeft) - weight(A::JawRight);
    let mut vertices = mesh.rest.clone();
    for (i, p) in vertices.iter_mut().enumerate() {
        let v = *p;
        let left = v.x >= 0.0;
        let side = if left { 1.0 } else { -1.0 };
        let pair = |l, r| weight(if left { l } else { r });
        let smile = pair(A::MouthSmileLeft, A::MouthSmileRight);
        let frown = pair(A::MouthFrownLeft, A::MouthFrownRight);
        let lower = ((-v.y - 3.99) / 0.58).clamp(0.0, 1.0);
        let lips = (-((v.y + 4.25) / 1.6).powi(2) - (v.x / 3.7).powi(4)).exp();
        let corner = lips * (v.x.abs() / 2.4).min(1.0);
        // The canonical mesh has a parted mouth at rest. Close that gap as the jaw returns.
        p.y +=
            lower * (0.47 * (1.0 - jaw) * lips - 2.45 * jaw + 1.4 * weight(A::MouthClose) * lips);
        p.y += corner * (smile * 0.95 - frown * 0.8);
        p.x += side
            * (corner * (0.68 * smile + pair(A::MouthStretchLeft, A::MouthStretchRight) * 0.6)
                - lips * v.x.abs() * pucker * 0.28)
            + slide * lips * 0.8
            + jaw_side * lower * 0.65;
        p.z += lips * pucker * 0.8 + lower * (0.7 * weight(A::JawForward) - jaw * 0.55);
        p.y += lips
            * ((1.0 - lower) * pair(A::MouthUpperUpLeft, A::MouthUpperUpRight)
                - lower * pair(A::MouthLowerDownLeft, A::MouthLowerDownRight));
        let cheek = (-((v.x.abs() - 4.2) / 1.8).powi(2) - ((v.y + 1.0) / 2.0).powi(2)).exp();
        p.z += cheek * weight(A::CheekPuff) * 1.1;
        p.y += cheek * pair(A::CheekSquintLeft, A::CheekSquintRight) * 0.7;
        let nose = (-((v.x.abs() - 1.25) / 1.0).powi(2) - ((v.y + 1.5) / 1.2).powi(2)).exp();
        p.y += nose * pair(A::NoseSneerLeft, A::NoseSneerRight) * 0.7;
        p.z -= corner * pair(A::MouthDimpleLeft, A::MouthDimpleRight) * 0.6;
        let roll = lower * weight(A::MouthRollLower) + (1.0 - lower) * weight(A::MouthRollUpper);
        p.z -= lips * (roll + 0.45 * pair(A::MouthPressLeft, A::MouthPressRight));
        p.y += lips
            * (weight(A::MouthShrugLower) * lower * 0.75
                + weight(A::MouthShrugUpper) * (1.0 - lower) * 0.5);
        let eye = usize::from(left);
        if let Some(n) = EYES[eye].iter().position(|&j| j == i) {
            let blink = pair(A::EyeBlinkLeft, A::EyeBlinkRight);
            let wide = pair(A::EyeWideLeft, A::EyeWideRight);
            let squint = pair(A::EyeSquintLeft, A::EyeSquintRight);
            let along = (std::f32::consts::PI * n as f32 / 8.0).sin().abs();
            p.y += (if n < 8 {
                0.25 * blink + 0.2 * squint - 0.12 * wide
            } else {
                -0.52 * blink - 0.13 * squint + 0.32 * wide
            }) * along;
        }
    }
    // FaceRig.smooth normals and FaceStage's upper-left key and soft fill.
    let mut normals = vec![Vec3::ZERO; vertices.len()];
    for &[a, b, c] in &mesh.triangles {
        let n = (vertices[b] - vertices[a]).cross(vertices[c] - vertices[a]);
        for i in [a, b, c] {
            normals[i] += n;
        }
    }
    let key = Vec3::new(-0.45, 0.55, 1.0).normalize();
    let fill = Vec3::new(0.7, -0.1, 0.6).normalize();
    let light: Vec<_> = normals
        .iter()
        .map(|n| {
            let n = head * n.normalize_or_zero();
            56.0 + 131.0 * n.dot(key).max(0.0) + 36.0 * n.dot(fill).max(0.0)
        })
        .collect();
    for &tri in &mesh.triangles {
        let shades = Vec3::from_array(tri.map(|i| light[i]));
        surface.triangle(tri.map(|i| vertices[i]), |w| shades.dot(w) as u8);
    }
    for (eye, rim) in EYES.iter().enumerate() {
        let left = eye == 1;
        let side = if left { 1.0 } else { -1.0 };
        let pair = |l, r| weight(if left { l } else { r });
        let look = frame
            .pose
            .get(if left {
                HumanoidBone::LeftEye
            } else {
                HumanoidBone::RightEye
            })
            .unwrap_or(Quat::IDENTITY)
            * Vec3::Z;
        let gaze = Vec2::new(
            3.16 * side
                + look.x * 0.64
                + side
                    * 0.46
                    * (pair(A::EyeLookOutLeft, A::EyeLookOutRight)
                        - pair(A::EyeLookInLeft, A::EyeLookInRight)),
            2.62 + look.y * 0.5
                + 0.3
                    * (pair(A::EyeLookUpLeft, A::EyeLookUpRight)
                        - pair(A::EyeLookDownLeft, A::EyeLookDownRight)),
        );
        surface.opening(&vertices, rim, |p| match p.truncate().distance(gaze) {
            d if d < 0.19 => 24,
            d if d < 0.42 => 79,
            d if d < 0.48 => 55,
            _ => 224,
        });
        // FaceRig.brows taper and FaceStage.browSlide, in centimetres.
        let brow = if left {
            [336, 296, 334, 293, 300]
        } else {
            [107, 66, 105, 63, 70]
        };
        let mut last: Option<[Vec3; 2]> = None;
        for (j, i) in brow.into_iter().enumerate() {
            let t = j as f32 / 4.0;
            let mut p = vertices[i];
            p.z += 0.14;
            let outer = pair(A::BrowOuterUpLeft, A::BrowOuterUpRight);
            let down = pair(A::BrowDownLeft, A::BrowDownRight);
            let difference = outer - pair(A::BrowOuterUpRight, A::BrowOuterUpLeft)
                + pair(A::BrowDownRight, A::BrowDownLeft)
                - down;
            let lead = ((difference.abs() - 0.06) * 2.5).clamp(0.0, 1.0) * difference.signum();
            let share = (1.0 + lead).min(1.0);
            let shared = weight(A::BrowInnerUp);
            p.y += shared * share * (0.45 * (1.0 - t).powf(1.2) + 0.15)
                + (outer * (1.0 + lead)).min(1.0) * (0.75 * t.powf(1.3) + 0.15)
                - down * 0.32 * (1.0 - 0.6 * t)
                - 0.4 * shared * (1.0 - share) * (1.0 - t).powf(1.2);
            let half = Vec3::Y * (0.26 * (1.0 - t).powf(0.7) + 0.05);
            let edge = [p - half, p + half];
            if let Some([a, b]) = last {
                surface.triangle([a, b, edge[0]], |_| 66);
                surface.triangle([b, edge[1], edge[0]], |_| 66);
            }
            last = Some(edge);
        }
    }
    let upper = vertices[13].y;
    let lower = vertices[14].y;
    surface.opening(&vertices, &MOUTH, |p| {
        if upper - lower > 0.8 && p.y > upper - 0.35 && p.x.abs() < 2.3 {
            196
        } else if weight(A::TongueOut) > 0.1 && p.y < lower + 0.8 * weight(A::TongueOut) {
            115
        } else {
            47
        }
    });
    surface.into_transparent()
}
