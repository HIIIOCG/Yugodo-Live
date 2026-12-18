//! The two capture bubbles use the same small, in-memory rendering. No camera pixels enter the panel.
use connect_motion::{ArkitBlendShape as Shape, ExpressionKey, MotionFrame};
use glam::{Vec2, Vec3};
use image::{Rgb, RgbImage};

mod face;
pub(crate) mod tuning;
use tuning::Channel;
mod exported;
pub(crate) fn original_rig() -> bool {
    exported::available()
}

pub(crate) const SIDE: u32 = 176;
pub(crate) const FACE_SIDE: u32 = 320;
const BACKGROUND: Rgb<u8> = Rgb([31, 32, 34]);

#[derive(Clone, Copy, PartialEq)]
pub(crate) enum Kind {
    Phone,
    Body,
}

impl Kind {
    pub(crate) fn preview_mirror(self,row:Option<usize>)->bool {
        row.map_or(true,|r|{
            let slot=crate::tracking::slot(r);
            let stored=slot.preview_settings[self as usize].lock().unwrap_or_else(|e|e.into_inner()).mirror;
            self.displayed_mirror(&slot,stored)
        })
    }

    /// This conversion also maps a requested display direction back to the stored setting.
    pub(crate) fn displayed_mirror(self, slot: &crate::tracking::Slot, mirror: bool) -> bool {
        match self {
            Self::Phone => slot.phone_mirror(mirror),
            Self::Body => mirror,
        }
    }
}

pub(crate) enum Sample {
    Live(image::DynamicImage),
    Waiting,
    Lost,
    NoPose,
}

impl Sample {
    pub(crate) fn status(&self) -> &'static str {
        match self {
            Self::Live(_) => "live",
            Self::Waiting => "waiting",
            Self::Lost => "lost",
            Self::NoPose => "no_pose",
        }
    }
}

#[derive(Clone)]
pub(crate) struct Settings {
    pub mirror: bool,
    pub channels: [Channel; Shape::ALL.len()],
    pub motion: [Channel; 2],
    /// Share the head turn with the neck, chest and spine (the character
    /// only; the grey face keeps showing the head alone).
    pub head_split: crate::tracking::head_split::HeadSplit,
    rotations: [glam::Quat; 3],
    previous: Option<(f64, bool, [f32; Shape::ALL.len()])>,
}
impl Default for Settings {
    fn default() -> Self {
        Self {
            mirror: true,
            channels: [Channel::default(); Shape::ALL.len()],
            motion: [Channel::default(); 2],
            head_split: Default::default(),
            rotations: [glam::Quat::IDENTITY; 3],
            previous: None,
        }
    }
}
impl Settings {
    pub fn reset_history(&mut self) {
        self.previous = None;
    }

    fn adjust(&mut self, frame: &mut MotionFrame, replay: bool) {
        let history = self.previous.as_ref().filter(|(at, mode, _)| {
            *mode == replay && (0.0..0.5).contains(&(frame.timestamp - at))
        });
        let mut output = [0.0; Shape::ALL.len()];
        for &shape in Shape::ALL {
            let i = shape as usize;
            let channel = self.channels[i];
            let input = frame
                .expressions
                .get(&ExpressionKey::Arkit(shape))
                .unwrap_or(0.0);
            let target = channel.output(input);
            output[i] = match history {
                Some((at, _, last)) if channel.smoothing > 0.0 => {
                    let frames = ((frame.timestamp - at) * 60.0) as f32;
                    let keep = (0.92 * channel.smoothing).powf(frames);
                    target + (last[i] - target) * keep
                }
                _ => target,
            };
            frame.expressions.set(shape, output[i]);
        }
        use connect_motion::HumanoidBone::{Head, LeftEye, RightEye};
        for (i, bone) in [Head, LeftEye, RightEye].into_iter().enumerate() {
            if let Some(q) = frame.pose.get(bone) {
                let c = self.motion[usize::from(i != 0)];
                let target = glam::Quat::IDENTITY.slerp(q, c.gain);
                let keep = history
                    .filter(|_| c.smoothing > 0.0)
                    .map_or(0.0, |(at, _, _)| {
                        (0.92 * c.smoothing).powf(((frame.timestamp - at) * 60.0) as f32)
                    });
                self.rotations[i] = target.slerp(self.rotations[i], keep);
                frame.pose.set(bone, self.rotations[i]);
            }
        }
        self.previous = Some((frame.timestamp, replay, output));
    }
}
pub(crate) fn rendered_face(
    frame: &MotionFrame,
    mirror: bool,
    focus: Option<usize>,
) -> image::DynamicImage {
    if let Some(im) = exported::render(frame, mirror, focus) {
        return im.into();
    }
    let mut im = face::render(frame);
    if mirror {
        image::imageops::flip_horizontal_in_place(&mut im);
    }
    image::imageops::resize(
        &im,
        FACE_SIDE,
        FACE_SIDE,
        image::imageops::FilterType::Triangle,
    )
    .into()
}
pub(crate) fn display_face(slot: &crate::tracking::Slot) -> Option<MotionFrame> {
    let playback = slot
        .recorder
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .replay(std::time::Instant::now());
    playback.unwrap_or_else(|| slot.preview_face())
}
#[cfg(test)]
pub(crate) fn sample(kind: Kind, row: Option<usize>) -> Sample {
    sample_focus(kind, row, None)
}
pub(crate) fn sample_focus(kind: Kind, row: Option<usize>, focus: Option<usize>) -> Sample {
    let Some(row) = row else {
        return Sample::Waiting;
    };
    let slot = crate::tracking::slot(row);
    let settings = || {
        slot.preview_settings[kind as usize]
            .lock()
            .unwrap_or_else(|e| e.into_inner())
    };
    match kind {
        Kind::Phone => {
            let playback = slot
                .recorder
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .replay(std::time::Instant::now());
            let replay = playback.is_some();
            match playback.unwrap_or_else(|| slot.preview_face()) {
                Some(mut frame) => {
                    let mirror = {
                        let mut cfg = settings();
                        cfg.adjust(&mut frame, replay);
                        slot.phone_mirror(cfg.mirror)
                    };
                    Sample::Live(rendered_face(&frame, mirror, focus))
                }
                None if slot.face_received() => Sample::Lost,
                None => Sample::Waiting,
            }
        }
        Kind::Body => match slot.landmarks() {
            (Some(points), _) if points.any() => {
                let mut image = points.draw();
                if settings().mirror {
                    image::imageops::flip_horizontal_in_place(&mut image);
                }
                Sample::Live(image.into())
            }
            (Some(_), _) => Sample::NoPose,
            (None, true) if !slot.body_is_fresh() => Sample::Lost,
            _ => Sample::Waiting,
        },
    }
}

pub(crate) fn neutral() -> &'static image::DynamicImage {
    static IMAGE: std::sync::OnceLock<image::DynamicImage> = std::sync::OnceLock::new();
    IMAGE.get_or_init(|| rendered_face(&MotionFrame::new(0.0), true, None))
}

#[derive(Clone)]
pub(crate) struct Landmarks {
    pose: Vec<Option<Vec2>>,
    hands: [Vec<Option<Vec2>>; 2],
}

impl Landmarks {
    pub(crate) fn new(obs: &connect_body::Observation, width: u32, height: u32) -> Self {
        // Letterbox in a square, keeping the source's proportions.
        let size = Vec2::new(width as f32, height as f32);
        let scale = 0.94 / size.max_element().max(1.0);
        let point = |v: &Vec3| {
            let p = (v.truncate() - size * 0.5) * scale + Vec2::splat(0.5);
            (p.is_finite() && p.min_element() >= 0.0 && p.max_element() <= 1.0)
                .then_some(p * (SIDE - 1) as f32)
        };
        let pose = obs
            .pose
            .iter()
            .flat_map(|p| p.image.iter().zip(&p.visibility))
            .take(33)
            .map(|(p, &vis)| if vis > 0.5 { point(p) } else { None })
            .collect();
        let hands = [&obs.left_hand, &obs.right_hand].map(|hand| {
            hand.iter()
                .flat_map(|h| &h.image)
                .take(21)
                .map(point)
                .collect()
        });
        Self { pose, hands }
    }

    fn any(&self) -> bool {
        self.pose
            .iter()
            .chain(self.hands.iter().flatten())
            .any(Option::is_some)
    }

    fn draw(&self) -> RgbImage {
        let mut image = RgbImage::from_pixel(SIDE, SIDE, BACKGROUND);
        let mut chain = |points: &[Option<Vec2>], links: &[(usize, usize)], color| {
            for &(a, b) in links {
                if let (Some(Some(a)), Some(Some(b))) = (points.get(a), points.get(b)) {
                    let steps = a.distance(*b).ceil() as usize;
                    for i in 0..=steps {
                        dot(
                            &mut image,
                            a.lerp(*b, i as f32 / steps.max(1) as f32),
                            1,
                            color,
                        );
                    }
                }
            }
            for &p in points.iter().flatten() {
                dot(&mut image, p, 2, [222, 228, 229]);
            }
        };
        chain(&self.pose, &crate::tracking_ui::POSE_LINES, [100, 198, 169]);
        chain(
            &self.pose,
            &[
                (23, 25),
                (25, 27),
                (27, 29),
                (29, 31),
                (24, 26),
                (26, 28),
                (28, 30),
                (30, 32),
            ],
            [100, 198, 169],
        );
        for (hand, color) in self.hands.iter().zip([[115, 173, 240], [238, 167, 163]]) {
            chain(hand, &crate::tracking_ui::HAND_LINES, color);
        }
        image
    }
}

fn dot(image: &mut RgbImage, p: Vec2, r: i32, color: [u8; 3]) {
    let (x, y) = (p.x.round() as i32, p.y.round() as i32);
    for j in -r..=r {
        for i in -r..=r {
            if i * i + j * j <= r * r
                && let Some(px) = image.get_pixel_mut_checked((x + i) as u32, (y + j) as u32)
            {
                *px = Rgb(color);
            }
        }
    }
}
