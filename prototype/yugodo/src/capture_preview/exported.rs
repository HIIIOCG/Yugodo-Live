//! Render an export from the original VMCFacial FaceStage, in its metre coordinate system.
use super::face::Surface;
use connect_motion::{ArkitBlendShape, ExpressionKey, HumanoidBone, MotionFrame};
use glam::{Quat, Vec2, Vec3};
use image::{Rgb, RgbImage, Rgba, RgbaImage};
use serde::Deserialize;
use std::collections::BTreeMap;
use std::sync::OnceLock;

#[derive(Deserialize)]
struct Part {
    role: String,
    vertices: Vec<[f32; 3]>,
    triangles: Vec<[usize; 3]>,
    #[serde(deserialize_with = "shape_deltas")]
    deltas: BTreeMap<ArkitBlendShape, Vec<[f32; 3]>>,
}
fn shape_deltas<'de, D: serde::Deserializer<'de>>(
    deserializer: D,
) -> Result<BTreeMap<ArkitBlendShape, Vec<[f32; 3]>>, D::Error> {
    let raw = BTreeMap::<String, Vec<[f32; 3]>>::deserialize(deserializer)?;
    raw.into_iter()
        .map(|(name, delta)| {
            let key = ArkitBlendShape::from_name_loose(&name)
                .ok_or_else(|| serde::de::Error::custom("unknown ARKit shape"))?;
            Ok((key, delta))
        })
        .collect()
}

#[derive(Deserialize)]
struct Model {
    format: String,
    parts: Vec<Part>,
    eyes: [Vec<usize>; 2],
    #[serde(rename = "upperLip")]
    upper_lip: Vec<usize>,
    #[serde(rename = "lowerLip")]
    lower_lip: Vec<usize>,
}
impl Model {
    fn valid(&self) -> bool {
        if self.format != "vmcfacial-face-1"
            || self.parts.is_empty()
            || self.parts[0].role != "skin"
        {
            return false;
        }
        let skin = &self.parts[0];
        let points_ok = |points: &[[f32; 3]]| {
            points
                .iter()
                .flatten()
                .all(|v| v.is_finite() && v.abs() < 1.0)
        };
        (skin.deltas.len() == ArkitBlendShape::ALL.len())
            && self.parts.iter().all(|p| {
                !p.vertices.is_empty()
                    && !p.triangles.is_empty()
                    && points_ok(&p.vertices)
                    && p.triangles.iter().flatten().all(|&i| i < p.vertices.len())
                    && p.deltas
                        .values()
                        .all(|d| d.len() == p.vertices.len() && points_ok(d))
            })
            && self
                .eyes
                .iter()
                .chain([&self.upper_lip, &self.lower_lip])
                .all(|loop_| loop_.len() >= 3 && loop_.iter().all(|&i| i < skin.vertices.len()))
    }
}
fn model() -> Option<&'static Model> {
    static MODEL: OnceLock<Option<Model>> = OnceLock::new();
    MODEL
        .get_or_init(|| {
            let embedded = include_bytes!(concat!(env!("OUT_DIR"), "/vmcfacial-face.json"));
            let external = std::env::var_os("YUGODO_FACE_RIG").and_then(|p| {
                (std::fs::metadata(&p).ok()?.len() <= 96 * 1024 * 1024)
                    .then(|| std::fs::read(p).ok())
                    .flatten()
            });
            serde_json::from_slice::<Model>(external.as_deref().unwrap_or(embedded))
                .ok()
                .filter(Model::valid)
        })
        .as_ref()
}
pub(super) fn available() -> bool {
    model().is_some()
}

fn posed(part: &Part, frame: &MotionFrame) -> Vec<Vec3> {
    let mut v: Vec<_> = part.vertices.iter().map(|p| Vec3::from_array(*p)).collect();
    for (&shape, delta) in &part.deltas {
        let weight = frame
            .expressions
            .get(&ExpressionKey::Arkit(shape))
            .unwrap_or(0.0);
        if weight > 0.0001 {
            for (p, d) in v.iter_mut().zip(delta) {
                *p += weight * Vec3::from_array(*d);
            }
        }
    }
    v
}

struct Markings {
    weights: Vec<Vec<f32>>,
    anchors: [[usize; 2]; 7],
}

// FaceStage.ShapeRegions computes each channel independently of its live value.
fn markings(model: &Model) -> &'static Markings {
    static CACHE: OnceLock<Markings> = OnceLock::new();
    CACHE.get_or_init(|| {
        let skin = &model.parts[0];
        let rest: Vec<Vec3> = skin
            .vertices
            .iter()
            .copied()
            .map(Vec3::from_array)
            .collect();
        let mut neighbors = vec![Vec::new(); rest.len()];
        for &[a, b, c] in &skin.triangles {
            for (i, j, k) in [(a, b, c), (b, c, a), (c, a, b)] {
                neighbors[i].extend([j, k]);
            }
        }
        for n in &mut neighbors {
            n.sort_unstable();
            n.dedup();
        }
        let mouth = rest[model.lower_lip[model.lower_lip.len() / 2]];
        let eye_centers = model
            .eyes
            .each_ref()
            .map(|ring| ring.iter().map(|&i| rest[i]).sum::<Vec3>() / ring.len() as f32);
        let eye = *eye_centers
            .iter()
            .max_by(|a, b| a.x.total_cmp(&b.x))
            .unwrap();
        let smooth = |t: f32| {
            let t = t.clamp(0.0, 1.0);
            t * t * (3.0 - 2.0 * t)
        };
        let mut weights = Vec::new();
        for s in ArkitBlendShape::ALL {
            let d = &skin.deltas[s];
            let most = d
                .iter()
                .map(|&v| Vec3::from(v).length())
                .fold(0.0, f32::max);
            let patch = if s.name().starts_with("eye") {
                eye_centers
                    .iter()
                    .find(|p| (p.x > 0.0) == s.name().ends_with("Left"))
                    .copied()
            } else if s.name() == "tongueOut" {
                Some(mouth)
            } else {
                None
            };
            let w: Vec<_> = rest
                .iter()
                .zip(d)
                .map(|(&p, &v)| {
                    if most > 0.0005 {
                        let t = Vec3::from(v).length() / most;
                        t * smooth((t - 0.02) / 0.08)
                    } else {
                        patch.map_or(0.0, |center| 1.0 - smooth(p.distance(center) / 0.022))
                    }
                })
                .collect();
            weights.push(
                neighbors
                    .iter()
                    .enumerate()
                    .map(|(i, n)| {
                        if n.is_empty() {
                            w[i]
                        } else {
                            (w[i] + n.iter().map(|&j| w[j]).sum::<f32>() / n.len() as f32) * 0.5
                        }
                    })
                    .collect::<Vec<_>>(),
            );
        }
        let gaze = (0..rest.len())
            .map(|i| {
                ArkitBlendShape::ALL
                    .iter()
                    .filter(|s| s.name().starts_with("eyeLook"))
                    .map(|s| weights[*s as usize][i])
                    .fold(0.0, f32::max)
            })
            .collect();
        weights.push(vec![0.3; rest.len()]);
        weights.push(gaze);
        let ymin = rest.iter().map(|v| v.y).fold(f32::INFINITY, f32::min);
        let ymax = rest.iter().map(|v| v.y).fold(f32::NEG_INFINITY, f32::max);
        let lip = rest[model.upper_lip[0]];
        let anchors = [
            (0.024, ymax - 0.02),
            (eye.x, eye.y + 0.018),
            (0.04, mouth.y + 0.028),
            (0.018, ymin + 0.016),
            (eye.x, eye.y),
            (lip.x.abs(), lip.y),
            (0.005, mouth.y - 0.005),
        ]
        .map(|(x, y)| {
            [-1.0, 1.0].map(|sign| {
                rest.iter()
                    .enumerate()
                    .filter(|(_, p)| p.z > 0.0)
                    .min_by(|(_, a), (_, b)| {
                        let target = Vec2::new(sign * x, y);
                        a.truncate()
                            .distance_squared(target)
                            .total_cmp(&b.truncate().distance_squared(target))
                    })
                    .map_or(0, |(i, _)| i)
            })
        });
        Markings { weights, anchors }
    })
}

fn heat(base: f32, weight: f32) -> Vec3 {
    const STOPS: [(f32, [f32; 4]); 5] = [
        (0.0, [0.15, 0.35, 1.0, 0.0]),
        (0.12, [0.15, 0.4, 1.0, 0.5]),
        (0.38, [0.1, 0.85, 0.75, 0.64]),
        (0.62, [0.95, 0.9, 0.2, 0.76]),
        (1.0, [1.0, 0.22, 0.12, 0.88]),
    ];
    for pair in STOPS.windows(2) {
        let [(lo, a), (hi, b)] = [pair[0], pair[1]];
        if weight <= hi {
            let c = glam::Vec4::from(a).lerp(b.into(), (weight - lo) / (hi - lo));
            return Vec3::splat(base).lerp(c.truncate() * 255.0, c.w);
        }
    }
    Vec3::splat(base)
}

pub(super) fn render(frame: &MotionFrame, mirror: bool, focus: Option<usize>) -> Option<RgbaImage> {
    model().map(|model| draw(model, frame, mirror, focus))
}

fn draw(model: &Model, frame: &MotionFrame, mirror: bool, focus: Option<usize>) -> RgbaImage {
    let marks = focus.map(|_| markings(model));
    let weights = focus.and_then(|i| marks?.weights.get(i));
    let head = frame.pose.get(HumanoidBone::Head).unwrap_or(Quat::IDENTITY);
    let size = super::FACE_SIDE;
    let mut surface = Surface {
        image: RgbImage::from_pixel(size, size, Rgb([0; 3])),
        depth: vec![f32::NEG_INFINITY; (size * size) as usize],
        head: Quat::IDENTITY,
    };
    let skin = &model.parts[0];
    let (min, max) = skin.vertices.iter().map(|p| Vec3::from_array(*p)).fold(
        (Vec3::splat(f32::INFINITY), Vec3::splat(f32::NEG_INFINITY)),
        |(lo, hi), p| (lo.min(p), hi.max(p)),
    );
    let center = (min + max) * 0.5;
    let distance = (max.y - min.y) / 0.42 / (2.0 * (15.0f32.to_radians()).tan()) + max.z;
    let scale = 17.1 / (max.y - min.y).max(0.001);
    let sign = if mirror { -1.0 } else { 1.0 };
    // Match FaceStage's perspective and center; fit the face into the smaller preview.
    let screen = |p: Vec3| {
        let p = head * p;
        let persp = (distance - center.z) / (distance - p.z).max(0.02);
        Vec3::new(
            sign * (p.x - center.x) * scale * persp,
            (p.y - center.y) * scale * persp - 0.4,
            p.z * scale + 2.5,
        )
    };
    let face = posed(skin, frame);
    let lip_gap = |v: &[Vec3]| {
        (1..8)
            .map(|i| {
                v[model.upper_lip[i * (model.upper_lip.len() - 1) / 8]].y
                    - v[model.lower_lip[i * (model.lower_lip.len() - 1) / 8]].y
            })
            .fold(0.0, f32::max)
    };
    let rest: Vec<_> = skin.vertices.iter().map(|p| Vec3::from_array(*p)).collect();
    let parted = lip_gap(&face) - lip_gap(&rest) > 0.0005;
    // Cover the opening behind the lips so an open mouth shows its dark cavity.
    if parted {
        let rim: Vec<_> = model
            .upper_lip
            .iter()
            .chain(model.lower_lip.iter().rev())
            .map(|&i| {
                let mut p = screen(face[i]);
                p.z -= 2.0;
                p
            })
            .collect();
        let center = rim.iter().copied().sum::<Vec3>() / rim.len() as f32;
        for (&a, &b) in rim.iter().zip(rim.iter().cycle().skip(1)) {
            surface.triangle([center, a, b], |_| 4);
        }
    }
    for (index, part) in model.parts.iter().enumerate() {
        if !parted && matches!(part.role.as_str(), "gum" | "teeth") {
            continue;
        }
        let other;
        let vertices = if index == 0 {
            &face
        } else {
            other = posed(part, frame);
            &other
        };
        let mut normals = vec![Vec3::ZERO; vertices.len()];
        for &[a, b, c] in &part.triangles {
            let n = (vertices[b] - vertices[a]).cross(vertices[c] - vertices[a]);
            for i in [a, b, c] {
                normals[i] += n;
            }
        }
        let orientation = if index == 0 && normals.iter().map(|n| n.z).sum::<f32>() < 0.0 {
            -1.0
        } else {
            1.0
        };
        let key = Vec3::new(-0.45, 0.55, 1.0).normalize();
        let fill = Vec3::new(0.7, -0.1, 0.6).normalize();
        let rim = Vec3::new(0.3, 0.6, -1.0).normalize();
        let color: Vec<_> = normals
            .iter()
            .map(|n| {
                let mut n = head * (orientation * n.normalize_or_zero());
                n.x *= sign;
                let lit = 0.13
                    + 0.78 * n.dot(key).max(0.0)
                    + 0.16 * n.dot(fill).max(0.0)
                    + 0.34 * n.dot(rim).max(0.0);
                match part.role.as_str() {
                    "teeth" => 175.0 + 64.0 * lit,
                    "gum" => 100.0 + 46.0 * lit,
                    "tongue" => 95.0 + 85.0 * lit,
                    "brow" => 31.0 + 47.0 * lit,
                    _ => 40.0 + 167.0 * lit.sqrt(),
                }
            })
            .collect();
        let projected: Vec<_> = vertices.iter().copied().map(screen).collect();
        // FaceStage uses warm grey for enamel and pink-grey for the gums and tongue.
        let tint = match part.role.as_str() {
            "teeth" => Vec3::new(1.0, 1.0, 0.98),
            "gum" => Vec3::new(1.0, 0.88, 0.90),
            "tongue" => Vec3::new(1.0, 0.86, 0.88),
            _ => Vec3::ONE,
        };
        for &tri in &part.triangles {
            if index == 0
                && let Some(w) = weights
            {
                let [a, b, c] = tri.map(|i| heat(color[i], w[i]));
                surface.triangle_rgb(tri.map(|i| projected[i]), |v| {
                    Rgb((a * v.x + b * v.y + c * v.z).to_array().map(|v| v as u8))
                });
                continue;
            }
            let colors = Vec3::from_array(tri.map(|i| color[i]));
            surface.triangle_rgb(tri.map(|i| projected[i]), |w| {
                Rgb((tint * colors.dot(w)).to_array().map(|v| v as u8))
            });
        }
    }
    // The socket follows the eyelid exactly. Position the iris with FaceStage's generic eye pivot.
    for ring in &model.eyes {
        let (lo, hi) = ring.iter().map(|&i| rest[i]).fold(
            (Vec3::splat(f32::INFINITY), Vec3::splat(f32::NEG_INFINITY)),
            |(lo, hi), p| (lo.min(p), hi.max(p)),
        );
        let mid = (lo + hi) * 0.5;
        let eye = if mid.x > 0.0 {
            HumanoidBone::LeftEye
        } else {
            HumanoidBone::RightEye
        };
        let look = frame.pose.get(eye).unwrap_or(Quat::IDENTITY) * Vec3::Z;
        let gaze = mid.truncate() + look.truncate() * 0.0135;
        let middle = ring.iter().map(|&i| face[i]).sum::<Vec3>() / ring.len() as f32;
        for (&a, &b) in ring.iter().zip(ring.iter().cycle().skip(1)) {
            let pts = [middle, face[a], face[b]];
            surface.triangle(pts.map(screen), |w| {
                let p = pts[0] * w.x + pts[1] * w.y + pts[2] * w.z;
                let d = Vec2::distance(p.truncate(), gaze);
                if d < 0.0025 {
                    15
                } else if d < 0.0049 {
                    112
                } else if d < 0.0058 {
                    56
                } else {
                    235
                }
            });
        }
    }
    let project = |v: Vec3| surface.project(v);
    let anchors = marks.map(|m| {
        m.anchors
            .map(|pair| pair.map(|i| project(screen(face[i])).truncate()))
    });
    let mut image = surface.into_transparent();
    if let Some(anchors) = anchors {
        let shape = focus
            .and_then(|i| ArkitBlendShape::ALL.get(i))
            .map(|s| s.name())
            .unwrap_or("");
        let group = if shape.starts_with("brow") {
            1
        } else if shape.starts_with("cheek") || shape.starts_with("nose") {
            2
        } else if shape.starts_with("jaw") {
            3
        } else if shape.starts_with("eye") || focus == Some(ArkitBlendShape::ALL.len() + 1) {
            4
        } else if shape.starts_with("mouth") {
            5
        } else if shape.starts_with("tongue") {
            6
        } else {
            0
        };
        for (i, y) in [0.12, 0.31, 0.57, 0.86, 0.36, 0.70, 0.89]
            .into_iter()
            .enumerate()
        {
            let left = i < 4;
            let start = Vec2::new(if left { 0.0 } else { size as f32 - 1.0 }, size as f32 * y);
            let p = anchors[i][usize::from(left == mirror)];
            let len = start.distance(p).ceil() as usize;
            for j in 0..=len {
                let pos = start
                    .lerp(p, j as f32 / len.max(1) as f32)
                    .round()
                    .as_ivec2();
                if let Some(pixel) = image.get_pixel_mut_checked(pos.x as u32, pos.y as u32) {
                    if pixel[3] == 0 {
                        *pixel = Rgba([255, 255, 255, if i == group { 242 } else { 92 }]);
                        continue;
                    }
                    for c in &mut pixel.0[..3] {
                        *c = (*c as f32
                            + (255.0 - *c as f32) * if i == group { 0.95 } else { 0.36 })
                            as u8;
                    }
                }
            }
            for dx in -2..=2 {
                for dy in -2..=2 {
                    if dx * dx + dy * dy <= if i == group { 4 } else { 2 }
                        && let Some(pixel) = image.get_pixel_mut_checked(
                            (p.x.round() as i32 + dx) as u32,
                            (p.y.round() as i32 + dy) as u32,
                        )
                    {
                        *pixel = Rgba([235, 235, 235, 255]);
                    }
                }
            }
        }
    }
    image
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bundled_iphone_face_renders_at_preview_size() {
        let data = include_bytes!("../../assets/capture-face/vmcfacial-face.json");
        let rig: Model = serde_json::from_slice(data).unwrap();
        assert!(rig.valid());
        assert_eq!(rig.parts[0].vertices.len(), 1220);
        let neutral = MotionFrame::new(0.0);
        let focused = draw(
            &rig,
            &neutral,
            true,
            Some(ArkitBlendShape::MouthClose as usize),
        );
        assert_eq!(focused.dimensions(), (320, 320));
        assert!(
            focused
                .enumerate_pixels()
                .any(|(_, y, p)| y > 160 && p[0] > 175 && p[2].saturating_add(50) < p[1])
        );
        let start = std::time::Instant::now();
        for i in 0..60 {
            let mut frame = MotionFrame::new(i as f64 / 60.0);
            frame
                .expressions
                .set(ArkitBlendShape::JawOpen, i as f32 / 60.0);
            let img = std::hint::black_box(draw(&rig, &frame, true, None));
            assert_eq!(
                img.dimensions(),
                (super::super::FACE_SIDE, super::super::FACE_SIDE)
            );
            assert_eq!(img.get_pixel(0, 0)[3], 0);
        }
        eprintln!(
            "320px VMCFacial draw: {:.2} ms/frame",
            start.elapsed().as_secs_f64() * 1000.0 / 60.0
        );
    }

    #[test]
    fn exported_geometry_responds_to_weights_and_checks_indices() {
        let vertices = vec![
            [-0.04, -0.04, 0.0],
            [0.04, -0.04, 0.0],
            [-0.02, 0.03, 0.005],
        ];
        let mut part = Part {
            role: "skin".into(),
            vertices,
            triangles: vec![[0, 1, 2]],
            deltas: BTreeMap::new(),
        };
        for shape in ArkitBlendShape::ALL {
            part.deltas.insert(*shape, vec![[0.0; 3]; 3]);
        }
        part.deltas.get_mut(&ArkitBlendShape::JawOpen).unwrap()[0][1] = -0.012;
        let ring = vec![0, 1, 2];
        let mut rig = Model {
            format: "vmcfacial-face-1".into(),
            parts: vec![part],
            eyes: [ring.clone(), ring.clone()],
            upper_lip: ring.clone(),
            lower_lip: ring,
        };
        assert!(rig.valid());
        let mut motion = MotionFrame::new(0.0);
        let neutral = draw(&rig, &motion, false, None);
        motion.expressions.set(ArkitBlendShape::JawOpen, 1.0);
        let jaw = draw(&rig, &motion, false, None);
        assert_ne!(neutral.as_raw(), jaw.as_raw());
        assert_ne!(jaw.as_raw(), draw(&rig, &motion, true, None).as_raw());
        rig.parts[0].triangles[0][2] = 3;
        assert!(!rig.valid());
    }
}
