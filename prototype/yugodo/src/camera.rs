//! Automatic camera framing.
//!
//! Every model is normalised to face +Z, so the default camera sits on the
//! +Z side looking back at it. `yaw` orbits around the vertical axis (positive
//! values move the camera towards +X, the model's left), `pitch` raises the
//! camera, `distance` scales the automatically chosen distance and `pan` moves
//! the point the camera looks at (and orbits around) in world space.

use crate::Res;
use crate::model::Model;
use glam::{Mat4, Vec3};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Preset {
    /// The whole figure.
    Body,
    /// Head close-up, located from the humanoid head bone.
    Face,
    /// A camera anchored in the world: it stays where it is and does not
    /// follow the characters (measuring, saved views). Yaw, pitch, distance
    /// and pan of the [`View`] are not used while it is on.
    Fixed(Fixed),
}

/// Field of view of a fixed camera when none is given (the body preset's).
pub const FIXED_FOV_DEGREES: f32 = 30.0;
/// Range of a fixed camera's vertical field of view, degrees.
pub const FIXED_FOV: (f32, f32) = (5.0, 120.0);
/// A fixed camera stays within this many metres of the origin.
pub const FIXED_MAX_COORDINATE: f32 = 10_000.0;
/// Range of the distance from eye to target when zooming a fixed camera.
pub const FIXED_DISTANCE: (f32, f32) = (0.05, 500.0);

/// A camera at a place in the world: where it is, what it looks at (and
/// orbits around) and its vertical field of view. The same three values
/// always give the same camera, bit for bit, whatever the characters do.
#[derive(Debug, Clone, Copy)]
pub struct Fixed {
    pub eye: Vec3,
    pub target: Vec3,
    pub fov_degrees: f32,
}

/// Bit for bit, so [`Preset`] stays `Eq`.
impl PartialEq for Fixed {
    fn eq(&self, other: &Self) -> bool {
        let bits = |f: &Fixed| {
            let (e, t) = (f.eye.to_array().map(f32::to_bits), f.target.to_array().map(f32::to_bits));
            (e, t, f.fov_degrees.to_bits())
        };
        bits(self) == bits(other)
    }
}

impl Eq for Fixed {}

impl Fixed {
    /// A fixed camera from values that came from outside. Values inside the
    /// ranges are kept exactly; the field of view is limited to
    /// [`FIXED_FOV`]. None when a number is not finite or too far away, or
    /// when the eye is (almost) at the target.
    pub fn new(eye: Vec3, target: Vec3, fov_degrees: f32) -> Option<Fixed> {
        let near = |p: Vec3| p.is_finite() && p.abs().max_element() <= FIXED_MAX_COORDINATE;
        if !near(eye) || !near(target) || !fov_degrees.is_finite() || eye.distance(target) < 1e-3 {
            return None;
        }
        Some(Fixed { eye, target, fov_degrees: fov_degrees.clamp(FIXED_FOV.0, FIXED_FOV.1) })
    }

    /// Where a resolved camera is, so the picture on screen can be frozen
    /// or saved.
    pub fn of(camera: &Camera) -> Fixed {
        let degrees = camera.fov_y.to_degrees();
        // 30° comes back as 30, not 30.000002, when that is the same angle.
        let tidy = (degrees * 1000.0).round() / 1000.0;
        Fixed {
            eye: camera.eye,
            target: camera.target,
            fov_degrees: if tidy.to_radians() == camera.fov_y { tidy } else { degrees },
        }
    }

    /// Distance from the eye to the target, metres.
    pub fn distance(&self) -> f32 {
        self.eye.distance(self.target)
    }

    /// Turned around the target: `yaw` degrees around the vertical axis
    /// (positive moves the eye towards +X when it is on the +Z side),
    /// `pitch` degrees up, as [`View::yaw_degrees`] and
    /// [`View::pitch_degrees`] do. The distance is kept.
    pub fn orbited(self, yaw: f32, pitch: f32) -> Fixed {
        if !(yaw.is_finite() && pitch.is_finite()) {
            return self;
        }
        let offset = self.eye - self.target;
        let distance = offset.length();
        let yaw = (offset.x.atan2(offset.z).to_degrees() + yaw).to_radians();
        let pitch = ((offset.y / distance).clamp(-1.0, 1.0).asin().to_degrees() + pitch)
            .clamp(-MAX_PITCH, MAX_PITCH)
            .to_radians();
        let direction = Vec3::new(yaw.sin() * pitch.cos(), pitch.sin(), yaw.cos() * pitch.cos());
        Fixed::new(self.target + direction * distance, self.target, self.fov_degrees).unwrap_or(self)
    }

    /// The eye moved along its line to the target: the distance times
    /// `factor`, within [`FIXED_DISTANCE`].
    pub fn zoomed(self, factor: f32) -> Fixed {
        if !factor.is_finite() || factor <= 0.0 {
            return self;
        }
        let offset = self.eye - self.target;
        let distance = offset.length();
        let wanted = (distance * factor).clamp(FIXED_DISTANCE.0.min(distance), FIXED_DISTANCE.1.max(distance));
        Fixed::new(self.target + offset * (wanted / distance), self.target, self.fov_degrees).unwrap_or(self)
    }

    /// Eye and target moved together by `offset` metres.
    pub fn moved(self, offset: Vec3) -> Fixed {
        Fixed::new(self.eye + offset, self.target + offset, self.fov_degrees).unwrap_or(self)
    }
}

impl Preset {
    pub fn parse(text: &str) -> Res<Preset> {
        match text {
            "body" => Ok(Preset::Body),
            "face" => Ok(Preset::Face),
            "fixed" => Err(
                "preset \"fixed\" needs eye and target (window: POST /api/window/view?fixed=1&eye=x,y,z&target=x,y,z)".to_string(),
            ),
            other => Err(format!(
                "unknown preset \"{other}\" (expected body or face)"
            )),
        }
    }

    /// The name [`Preset::parse`] accepts.
    pub fn name(self) -> &'static str {
        match self {
            Preset::Body => "body",
            Preset::Face => "face",
            Preset::Fixed(_) => "fixed",
        }
    }

    /// The fixed camera, when this is one.
    pub fn fixed(self) -> Option<Fixed> {
        match self {
            Preset::Fixed(fixed) => Some(fixed),
            _ => None,
        }
    }
}

#[derive(Debug, Clone, Copy)]
pub struct View {
    pub preset: Preset,
    pub yaw_degrees: f32,
    pub pitch_degrees: f32,
    /// Multiplier on the automatic distance; 1.0 keeps the default framing.
    pub distance: f32,
    /// World-space offset (metres) added to the automatic target. The camera
    /// looks at, and orbits around, the shifted point. Zero keeps the framing.
    pub pan: Vec3,
}

impl Default for View {
    fn default() -> Self {
        View {
            preset: Preset::Body,
            yaw_degrees: 0.0,
            pitch_degrees: 0.0,
            distance: 1.0,
            pan: Vec3::ZERO,
        }
    }
}

impl View {
    /// The window's starting view (the studio stage): the whole body a
    /// little smaller, room above the head, the camera a little high and
    /// looking slightly down at the floor.
    pub fn studio() -> View {
        View {
            pitch_degrees: STUDIO_PITCH_DEGREES,
            distance: STUDIO_DISTANCE,
            pan: Vec3::new(0.0, STUDIO_PAN_Y, 0.0),
            ..View::default()
        }
    }

    /// Where a reset puts the camera for `preset`: the whole body as
    /// [`View::studio`], the face (and a fixed camera) as before.
    pub fn start(preset: Preset) -> View {
        match preset {
            Preset::Body => View::studio(),
            _ => View { preset, ..View::default() },
        }
    }
}

/// [`View::studio`]: pitch, distance multiplier and target lift (m).
pub const STUDIO_PITCH_DEGREES: f32 = 8.0;
pub const STUDIO_DISTANCE: f32 = 0.97;
pub const STUDIO_PAN_Y: f32 = 0.06;

pub const MIN_DISTANCE: f32 = 0.2;
pub const MAX_DISTANCE: f32 = 6.0;
pub const MAX_PITCH: f32 = 89.0;
/// The target can be panned at most this many model radii away from where the
/// preset put it, so the model cannot be lost off screen for good.
pub const MAX_PAN_RADII: f32 = 3.0;

/// Resolved camera for one frame.
///
/// Depth is reverse-Z with no far plane: 1 at the near plane, falling
/// towards 0 at infinity (`Depth32Float` cleared to 0, nearer wins with
/// `GreaterEqual`). A scene of any size therefore fits behind the
/// characters, and depth precision stays even with distance.
#[derive(Debug, Clone, Copy)]
pub struct Camera {
    pub eye: Vec3,
    pub target: Vec3,
    pub view_proj: Mat4,
    /// World to view (right-handed, looking down -Z).
    pub view: Mat4,
    /// View to clip: reverse-Z, infinite far plane.
    pub projection: Mat4,
    /// Distance of the near plane, in metres.
    pub near: f32,
    /// Width over height of the image.
    pub aspect: f32,
    /// Unit vector from the eye towards the target.
    pub forward: Vec3,
    /// Unit vector towards the right edge of the image.
    pub right: Vec3,
    /// Unit vector towards the top edge of the image.
    pub up: Vec3,
    /// Distance from the eye to the target, in metres.
    pub distance: f32,
    /// Vertical field of view, in radians.
    pub fov_y: f32,
    /// How far, in metres, [`View::pan`] may move the target for this model.
    pub pan_limit: f32,
}

impl Camera {
    /// World-space metres covered by one pixel at the target's depth, for an
    /// image `height` pixels tall. Used to turn a mouse drag into a pan.
    pub fn metres_per_pixel(&self, height: u32) -> f32 {
        2.0 * self.distance * (self.fov_y * 0.5).tan() / height.max(1) as f32
    }

    /// The same camera showing only part of its picture: `width` × `height`
    /// pixels at `crop.at` in a picture `crop.full` pixels big (an
    /// off-centre projection; the eye does not move, so what is seen keeps
    /// its size and perspective). `fov_y` and `aspect` become those of the
    /// part, so [`Camera::metres_per_pixel`] with the part's height is still
    /// right.
    pub fn cropped(mut self, crop: Crop, width: u32, height: u32) -> Camera {
        let (full_w, full_h) = (crop.full[0].max(1) as f32, crop.full[1].max(1) as f32);
        let (w, h) = (width.max(1) as f32, height.max(1) as f32);
        let (x, y) = (crop.at[0] as f32, crop.at[1] as f32);
        // Clip x and y (before the divide by w) moved and scaled so the part
        // fills the image: x' = x·W/w + (W − 2x₀ − w)/w, and y likewise with
        // Y up and pixel rows down.
        let shift = Mat4::from_cols(
            glam::Vec4::new(full_w / w, 0.0, 0.0, 0.0),
            glam::Vec4::new(0.0, full_h / h, 0.0, 0.0),
            glam::Vec4::new(0.0, 0.0, 1.0, 0.0),
            glam::Vec4::new((full_w - 2.0 * x - w) / w, (2.0 * y + h - full_h) / h, 0.0, 1.0),
        );
        self.projection = shift * self.projection;
        self.view_proj = self.projection * self.view;
        self.fov_y = 2.0 * ((self.fov_y * 0.5).tan() * h / full_h).atan();
        self.aspect = w / h;
        self
    }
}

/// Part of a bigger picture (physical pixels): the window shows the part at
/// `at` of a picture `full` big. Transparent mode uses it where the window
/// stops at the edge of the desktop.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Crop {
    pub full: [u32; 2],
    pub at: [u32; 2],
}

/// What the framing code needs to know about a model.
#[derive(Debug, Clone, Copy)]
pub struct Subject {
    pub min: Vec3,
    pub max: Vec3,
    pub head: Option<Vec3>,
    pub eyes: Option<(Vec3, Vec3)>,
}

impl Subject {
    pub fn of(model: &Model) -> Subject {
        Subject {
            min: model.bounds_min,
            max: model.bounds_max,
            head: model.head,
            eyes: model.eyes,
        }
    }

    /// The same subject carried by `m` (a move and a turn): the box around
    /// its turned corners, head and eyes moved with it.
    pub fn transformed(&self, m: Mat4) -> Subject {
        let mut min = Vec3::splat(f32::INFINITY);
        let mut max = Vec3::splat(f32::NEG_INFINITY);
        for i in 0..8 {
            let corner = Vec3::new(
                if i & 1 == 0 { self.min.x } else { self.max.x },
                if i & 2 == 0 { self.min.y } else { self.max.y },
                if i & 4 == 0 { self.min.z } else { self.max.z },
            );
            let p = m.transform_point3(corner);
            min = min.min(p);
            max = max.max(p);
        }
        Subject {
            min,
            max,
            head: self.head.map(|h| m.transform_point3(h)),
            eyes: self.eyes.map(|(l, r)| (m.transform_point3(l), m.transform_point3(r))),
        }
    }

    /// The same subject moved by `offset`.
    pub fn moved(&self, offset: Vec3) -> Subject {
        Subject {
            min: self.min + offset,
            max: self.max + offset,
            head: self.head.map(|h| h + offset),
            eyes: self.eyes.map(|(l, r)| (l + offset, r + offset)),
        }
    }

    /// Several subjects framed together: the box around all of them. The
    /// head and eyes stay those of the first (the face preset looks at it).
    pub fn union(subjects: &[Subject]) -> Option<Subject> {
        let first = *subjects.first()?;
        Some(subjects[1..].iter().fold(first, |all, s| Subject {
            min: all.min.min(s.min),
            max: all.max.max(s.max),
            ..all
        }))
    }
}

/// The near plane for a camera `distance` metres from what it looks at.
///
/// It used to follow the characters' bounding box (near = distance minus
/// their reach, far = 1.5 times distance plus reach), which cut a scene
/// off as soon as it reached beyond the characters: walls behind them
/// vanished and the floor in front was clipped when zooming in. Now only
/// the near plane depends on the view, and it is small: a centimetre per
/// metre of distance, between 3 mm and 5 cm, so geometry close to the lens
/// (a wall the camera backs into, the floor at a low angle) stays. With
/// reverse-Z in a 32-bit float buffer, the precision does not suffer from a
/// small near plane.
pub fn near_plane(distance: f32) -> f32 {
    (distance * 0.01).clamp(0.003, 0.05)
}

const BODY_FOV_DEGREES: f32 = 30.0;
const FACE_FOV_DEGREES: f32 = 22.0;

/// Where to look and how much of the scene must fit, per preset.
/// Returns (target, half height to fit, half width to fit, depth allowance, fov).
fn frame(subject: &Subject, preset: Preset) -> (Vec3, f32, f32, f32, f32) {
    let extent = subject.max - subject.min;
    let center = (subject.min + subject.max) * 0.5;
    match preset {
        // A fixed camera never gets here ([`camera`] answers it first).
        Preset::Body | Preset::Fixed(_) => {
            // The horizontal radius, not the width, so that the figure still
            // fits while the camera orbits.
            let half_width = 0.5 * (extent.x * extent.x + extent.z * extent.z).sqrt();
            (
                center,
                extent.y * 0.5,
                half_width,
                extent.z * 0.5,
                BODY_FOV_DEGREES,
            )
        }
        Preset::Face => {
            let height = extent.y.max(1e-4);
            // The head bone sits at the base of the skull. Without one, assume
            // the usual proportions: the head is the top eighth of the figure.
            let head = subject
                .head
                .filter(|h| h.y > subject.min.y && h.y < subject.max.y)
                .unwrap_or_else(|| Vec3::new(center.x, subject.max.y - height * 0.125, center.z));
            // Height of the head including hair, kept within sane bounds so
            // that a hat, horns or an odd rig cannot blow the framing up.
            let head_height = (subject.max.y - head.y).clamp(height * 0.06, height * 0.45);
            let mut target = Vec3::new(head.x, head.y + head_height * 0.42, head.z);
            if let Some((left, right)) = subject.eyes {
                let eyes = (left + right) * 0.5;
                if eyes.y > head.y && eyes.y < head.y + head_height {
                    // Centre a little below the eye line: forehead and hair
                    // take more room than the chin.
                    target = Vec3::new(eyes.x, eyes.y - head_height * 0.04, head.z);
                }
            }
            let half = head_height * 0.82;
            (target, half, half, head_height * 0.5, FACE_FOV_DEGREES)
        }
    }
}

/// Build the camera for a model, a view request and an output aspect ratio.
pub fn camera(subject: &Subject, view: &View, width: u32, height: u32) -> Res<Camera> {
    if width == 0 || height == 0 {
        return Err("image size must not be zero".to_string());
    }
    // Anchored in the world: the characters do not matter.
    if let Preset::Fixed(fixed) = view.preset {
        return look_at(fixed.eye, fixed.target, fixed.fov_degrees, width, height);
    }
    if !(subject.min.is_finite() && subject.max.is_finite()) {
        return Err("model bounds are not finite".to_string());
    }
    let aspect = width as f32 / height as f32;
    let (target, half_height, half_width, depth, fov_degrees) = frame(subject, view.preset);
    let radius = (subject.max - subject.min).length() * 0.5;
    let pan_limit = radius.max(1e-3) * MAX_PAN_RADII;
    let pan = if view.pan.is_finite() {
        view.pan.clamp_length_max(pan_limit)
    } else {
        Vec3::ZERO
    };
    let target = target + pan;
    let fov = fov_degrees.to_radians();
    let tan_half = (fov * 0.5).tan();

    // Distance at which both the height and the width fit, plus a margin and
    // an allowance for the part of the model that is nearer than the target.
    let fit = (half_height / tan_half).max(half_width / (tan_half * aspect));
    let auto_distance = (fit * 1.1 + depth).max(1e-3);
    let multiplier = if view.distance.is_finite() {
        view.distance
    } else {
        1.0
    };
    let distance = auto_distance * multiplier.clamp(MIN_DISTANCE, MAX_DISTANCE);

    let yaw = if view.yaw_degrees.is_finite() {
        view.yaw_degrees
    } else {
        0.0
    }
    .to_radians();
    let pitch = if view.pitch_degrees.is_finite() {
        view.pitch_degrees
    } else {
        0.0
    }
    .clamp(-MAX_PITCH, MAX_PITCH)
    .to_radians();
    let offset = Vec3::new(
        yaw.sin() * pitch.cos(),
        pitch.sin(),
        yaw.cos() * pitch.cos(),
    );
    let eye = target + offset * distance;
    let forward = -offset;
    // Pitch stops short of straight up or down, so this cross product is never zero.
    let right = forward.cross(Vec3::Y).normalize_or_zero();
    let up = right.cross(forward);

    let near = near_plane(distance);

    // glam 0.34: right-handed view space, NDC depth 0..1 and Y up, which is
    // what WebGPU / wgpu use (the same convention as Direct3D); reverse-Z
    // with the far plane at infinity, so nothing behind the characters (a
    // scene, the sky) is ever cut off.
    let view_matrix = glam::camera::rh::view::look_at_mat4(eye, target, Vec3::Y);
    let projection = glam::camera::rh::proj::directx::perspective_infinite_reverse(fov, aspect, near);
    let view_proj = projection * view_matrix;
    if !view_proj.is_finite() {
        return Err("camera matrix is not finite".to_string());
    }
    Ok(Camera {
        eye,
        target,
        view_proj,
        view: view_matrix,
        projection,
        near,
        aspect,
        forward,
        right,
        up,
        distance,
        fov_y: fov,
        pan_limit,
    })
}

/// A camera at `eye` looking at `target` (world metres), `fov_degrees`
/// vertical field of view, for an image `width` × `height` (a prop screen's
/// own camera, see `crate::screen`).
pub fn look_at(eye: Vec3, target: Vec3, fov_degrees: f32, width: u32, height: u32) -> Res<Camera> {
    if width == 0 || height == 0 {
        return Err("image size must not be zero".to_string());
    }
    let offset = eye - target;
    let distance = offset.length();
    if !distance.is_finite() || distance < 1e-4 {
        return Err("screen camera: eye and target must differ".to_string());
    }
    let forward = -offset / distance;
    // Straight up or down: any horizontal "up" will do.
    let up_hint = if forward.cross(Vec3::Y).length_squared() < 1e-6 { Vec3::Z } else { Vec3::Y };
    let right = forward.cross(up_hint).normalize_or_zero();
    let up = right.cross(forward);
    let fov = fov_degrees.clamp(5.0, 120.0).to_radians();
    let aspect = width as f32 / height as f32;
    let near = near_plane(distance);
    let view_matrix = glam::camera::rh::view::look_at_mat4(eye, target, up_hint);
    let projection = glam::camera::rh::proj::directx::perspective_infinite_reverse(fov, aspect, near);
    let view_proj = projection * view_matrix;
    if !view_proj.is_finite() {
        return Err("screen camera matrix is not finite".to_string());
    }
    Ok(Camera {
        eye,
        target,
        view_proj,
        view: view_matrix,
        projection,
        near,
        aspect,
        forward,
        right,
        up,
        distance,
        fov_y: fov,
        pan_limit: distance,
    })
}

// -- Steady follow -----------------------------------------------------------
//
// The automatic framing used to chase the posed box every frame: an arm
// swing widened it and the camera pulled back, a sway moved its middle and
// the picture slid along. A camera operator does not do that. `Steady`
// behaves like one:
//
// - Dead zone: the middle of the characters may wander a little (a tenth of
//   the held frame) before the camera moves, and then only as far as needed
//   to keep them inside it.
// - Zoom out fast, zoom in slow: when the characters would leave the held
//   frame it grows at once (with some headroom so the next bit of growth
//   does not trigger again); it never shrinks while they move.
// - Recompose when it is calm: once nothing has pushed the frame for a
//   couple of seconds, it slowly re-centres on where the characters have
//   been on average, and tightens to the largest size they took in that
//   time (so a repeated arm swing stays in the picture and nothing pumps).
// - Face: the eye line has its own small dead zone, so a nodding or
//   swaying head does not shake the close-up.
// - Moves are critically damped springs: they start and stop softly and do
//   not overshoot.

/// Head room added when the frame has to grow (fraction of the size).
const STEADY_HEADROOM: f32 = 0.08;
/// How far the middle may wander before the camera follows (fraction of the
/// held half size).
const STEADY_DEAD_ZONE: f32 = 0.1;
/// Dead zone for the eye line, as a fraction of the figure's height.
const STEADY_FACE_DEAD_ZONE: f32 = 0.025;
/// Seconds without a push before the camera recomposes.
const STEADY_CALM_SECONDS: f32 = 2.5;
/// Spring times (seconds, about the time to cover most of a move).
const STEADY_FOLLOW_SECONDS: f32 = 0.45;
const STEADY_GROW_SECONDS: f32 = 0.3;
const STEADY_RECOMPOSE_SECONDS: f32 = 1.4;
/// How quickly the average position used for recomposing follows (seconds).
const STEADY_AVERAGE_SECONDS: f32 = 2.0;
/// How quickly the measured speed follows (seconds).
const STEADY_SPEED_SECONDS: f32 = 0.2;

/// Critically damped spring towards `target` (Game Programming Gems 4,
/// 1.10), per axis, without overshoot.
fn smooth_damp(current: Vec3, target: Vec3, velocity: &mut Vec3, time: f32, dt: f32) -> Vec3 {
    let omega = 2.0 / time.max(1e-4);
    let x = omega * dt;
    let decay = 1.0 / (1.0 + x + 0.48 * x * x + 0.235 * x * x * x);
    let change = current - target;
    let temp = (*velocity + change * omega) * dt;
    let mut v = (*velocity - temp * omega) * decay;
    let mut out = target + (change + temp) * decay;
    for i in 0..3 {
        // Passed the target: stop there.
        if (target[i] - current[i]) * (out[i] - target[i]) > 0.0 {
            out[i] = target[i];
            v[i] = 0.0;
        }
    }
    *velocity = v;
    out
}

/// The point the face close-up centres on: between the eyes, or the head.
fn face_point(subject: &Subject) -> Option<Vec3> {
    subject.eyes.map(|(l, r)| (l + r) * 0.5).or(subject.head)
}

/// A steady automatic framing that follows the characters like a camera
/// operator instead of chasing every movement. See the notes above.
#[derive(Debug, Clone, Copy)]
pub struct Steady {
    centre: Vec3,
    centre_velocity: Vec3,
    centre_goal: Vec3,
    centre_time: f32,
    half: Vec3,
    half_velocity: Vec3,
    half_goal: Vec3,
    face: Option<Vec3>,
    face_velocity: Vec3,
    face_goal: Option<Vec3>,
    face_time: f32,
    /// Seconds since something last pushed the frame.
    calm: f32,
    /// Average middle and eye line, and the largest size, since the last push.
    average_centre: Vec3,
    average_face: Option<Vec3>,
    peak_half: Vec3,
    /// The middle last frame and how fast it moves (metres per second).
    last_centre: Vec3,
    speed: Vec3,
}

impl Steady {
    /// Start framing `subject` exactly (a new set of characters).
    pub fn new(subject: &Subject) -> Steady {
        let centre = (subject.min + subject.max) * 0.5;
        // Start with the head room, so the first small move does not zoom.
        let size = ((subject.max - subject.min) * 0.5).max(Vec3::splat(1e-4));
        let half = size + Vec3::splat(size.max_element() * STEADY_HEADROOM);
        let face = face_point(subject);
        Steady {
            centre,
            centre_velocity: Vec3::ZERO,
            centre_goal: centre,
            centre_time: STEADY_FOLLOW_SECONDS,
            half,
            half_velocity: Vec3::ZERO,
            half_goal: half,
            face,
            face_velocity: Vec3::ZERO,
            face_goal: face,
            face_time: STEADY_FOLLOW_SECONDS,
            calm: 0.0,
            average_centre: centre,
            average_face: face,
            peak_half: size,
            last_centre: centre,
            speed: Vec3::ZERO,
        }
    }

    /// Follow the characters' current `subject` for `dt` seconds and return
    /// what the camera should frame.
    pub fn update(&mut self, subject: &Subject, dt: f32) -> Subject {
        let dt = if dt.is_finite() { dt.clamp(0.0, 0.1) } else { 0.0 };
        if !(subject.min.is_finite() && subject.max.is_finite()) {
            return self.framed(subject);
        }
        let centre = (subject.min + subject.max) * 0.5;
        let half = ((subject.max - subject.min) * 0.5).max(Vec3::splat(1e-4));
        let face = face_point(subject).filter(|p| p.is_finite());
        let mut pushed = false;
        if dt > 0.0 {
            let blend = 1.0 - (-dt / STEADY_SPEED_SECONDS).exp();
            self.speed = self.speed.lerp((centre - self.last_centre) / dt, blend);
        }
        self.last_centre = centre;

        // Dead zone: move the goal only as far as needed to keep the middle
        // within it, and lead a walk by the time the spring needs, so the
        // camera keeps up instead of trailing behind.
        // One size for every axis: the depth of a figure is small, and a
        // sway towards the camera hardly shows.
        let zone = Vec3::splat(self.half_goal.max_element() * STEADY_DEAD_ZONE);
        let off = centre - self.centre_goal;
        let outside = off - off.clamp(-zone, zone);
        if outside.length_squared() > 0.0 {
            // Lead only along a move away from the camera's middle: when
            // they stop and fall back inside, the camera does not run on.
            let ahead = (outside * self.speed).cmpgt(Vec3::ZERO);
            let lead = Vec3::select(ahead, self.speed * STEADY_FOLLOW_SECONDS, Vec3::ZERO);
            self.centre_goal += outside + lead;
            self.centre_time = STEADY_FOLLOW_SECONDS;
            pushed = true;
        }

        // Grow at once when the characters would leave the held frame.
        // Measured from where the camera is going and from where it is now,
        // so the figure stays in the picture while the camera catches up.
        // The head room is the same on every axis (a share of the largest),
        // so a thin axis such as the depth does not keep re-triggering.
        let room = self.half_goal.max_element() * STEADY_HEADROOM;
        let needed = half + (centre - self.centre_goal).abs().max((centre - self.centre).abs());
        if needed.cmpgt(self.half_goal).any() {
            self.half_goal = self.half_goal.max(needed + Vec3::splat(room));
            pushed = true;
        }

        // The eye line, with its own small dead zone.
        let height = 2.0 * half.y;
        match (self.face_goal, face) {
            (Some(goal), Some(face)) => {
                let zone = Vec3::splat(height * STEADY_FACE_DEAD_ZONE);
                let off = face - goal;
                let outside = off - off.clamp(-zone, zone);
                if outside.length_squared() > 0.0 {
                    self.face_goal = Some(goal + outside);
                    self.face_time = STEADY_FOLLOW_SECONDS;
                }
            }
            (_, face) => {
                self.face = face;
                self.face_goal = face;
                self.face_velocity = Vec3::ZERO;
            }
        }

        // Remember where they have been, to recompose when it is calm.
        let blend = 1.0 - (-dt / STEADY_AVERAGE_SECONDS).exp();
        self.average_centre = self.average_centre.lerp(centre, blend);
        self.average_face = match (self.average_face, face) {
            (Some(a), Some(f)) => Some(a.lerp(f, blend)),
            (_, f) => f,
        };
        if pushed {
            // Still moving: the average starts again from here, so that it
            // tells where they stopped rather than the whole way there.
            self.calm = 0.0;
            self.peak_half = half;
            self.average_centre = centre;
        } else {
            self.calm += dt;
            self.peak_half = self.peak_half.max(half);
        }

        if self.calm >= STEADY_CALM_SECONDS {
            self.calm = 0.0;
            // Re-centre if they have settled clearly away from the middle.
            let off = self.average_centre - self.centre_goal;
            if off.abs().max_element() > self.half_goal.max_element() * STEADY_DEAD_ZONE * 0.5 {
                self.centre_goal = self.average_centre;
                self.centre_time = STEADY_RECOMPOSE_SECONDS;
            }
            // Tighten to the largest size they took, if clearly smaller.
            let room = self.half_goal.max_element() * STEADY_HEADROOM;
            let snug = self.peak_half + (self.average_centre - self.centre_goal).abs() + Vec3::splat(room);
            if (snug + Vec3::splat(room)).cmplt(self.half_goal).any() {
                self.half_goal = self.half_goal.min(snug);
            }
            if let (Some(goal), Some(average)) = (self.face_goal, self.average_face) {
                if (average - goal).length() > height * STEADY_FACE_DEAD_ZONE * 0.5 {
                    self.face_goal = Some(average);
                    self.face_time = STEADY_RECOMPOSE_SECONDS;
                }
            }
            self.peak_half = half;
        }

        // Soft moves: zooming out quickly, everything else gently.
        self.centre = smooth_damp(self.centre, self.centre_goal, &mut self.centre_velocity, self.centre_time, dt);
        let half_time = if self.half_goal.cmpgt(self.half).any() {
            STEADY_GROW_SECONDS
        } else {
            STEADY_RECOMPOSE_SECONDS
        };
        self.half = smooth_damp(self.half, self.half_goal, &mut self.half_velocity, half_time, dt);
        if let (Some(now), Some(goal)) = (self.face, self.face_goal) {
            self.face = Some(smooth_damp(now, goal, &mut self.face_velocity, self.face_time, dt));
        }
        self.framed(subject)
    }

    /// The held frame, with the head and eyes of `subject` moved to the
    /// steady eye line. The springs trail a fast move a little; the frame
    /// is then stretched just enough (a hard limit) so the characters are
    /// never cut off.
    fn framed(&self, subject: &Subject) -> Subject {
        let shift = match (self.face, face_point(subject)) {
            (Some(steady), Some(now)) if (steady - now).is_finite() => steady - now,
            _ => Vec3::ZERO,
        };
        let (mut min, mut max) = (self.centre - self.half, self.centre + self.half);
        if subject.min.is_finite() && subject.max.is_finite() {
            min = min.min(subject.min);
            max = max.max(subject.max);
        }
        Subject {
            min,
            max,
            head: subject.head.map(|h| h + shift),
            eyes: subject.eyes.map(|(l, r)| (l + shift, r + shift)),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn figure() -> Subject {
        Subject {
            min: Vec3::new(-0.8, 0.0, -0.15),
            max: Vec3::new(0.8, 1.6, 0.15),
            head: Some(Vec3::new(0.0, 1.4, 0.0)),
            eyes: Some((Vec3::new(0.03, 1.47, 0.05), Vec3::new(-0.03, 1.47, 0.05))),
        }
    }

    /// Normalised device coordinates of a world point.
    fn project(camera: &Camera, point: Vec3) -> Vec3 {
        camera.view_proj.project_point3(point)
    }

    /// A part of the picture shows every point at the same pixel as the
    /// whole picture, moved by where the part starts (same size, same place
    /// on the desktop), at the same depth.
    #[test]
    fn a_cropped_camera_shows_the_same_pixels() {
        let (full_w, full_h) = (800u32, 1200u32);
        let whole = camera(&figure(), &View::default(), full_w, full_h).expect("camera");
        let pixel = |c: &Camera, w: u32, h: u32, p: Vec3| {
            let ndc = project(c, p);
            ((ndc.x + 1.0) * 0.5 * w as f32, (1.0 - ndc.y) * 0.5 * h as f32, ndc.z)
        };
        for (at, size) in [([0u32, 0u32], [800u32, 1200u32]), ([0, 700], [800, 500]), ([300, 0], [500, 900]), ([120, 260], [333, 411])] {
            let part = whole.cropped(Crop { full: [full_w, full_h], at }, size[0], size[1]);
            for p in [Vec3::new(0.0, 0.2, 0.0), Vec3::new(0.7, 1.5, 0.1), Vec3::new(-0.6, 0.9, -0.15)] {
                let (x, y, z) = pixel(&whole, full_w, full_h, p);
                let (px, py, pz) = pixel(&part, size[0], size[1], p);
                assert!((px - (x - at[0] as f32)).abs() < 1e-2, "{at:?} {p}: x {px} vs {}", x - at[0] as f32);
                assert!((py - (y - at[1] as f32)).abs() < 1e-2, "{at:?} {p}: y {py} vs {}", y - at[1] as f32);
                assert!((pz - z).abs() < 1e-6, "{at:?} {p}: depth");
            }
            // One pixel is as many metres as before.
            let ratio = part.metres_per_pixel(size[1]) / whole.metres_per_pixel(full_h);
            assert!((ratio - 1.0).abs() < 1e-4, "{at:?}: {ratio}");
        }
    }

    #[test]
    fn the_studio_view_looks_down_a_little_with_room_above_the_head() {
        let subject = figure();
        let studio = camera(&subject, &View::studio(), 748, 1024).expect("camera");
        let plain = camera(&subject, &View::default(), 748, 1024).expect("camera");
        // A little higher, looking down at the floor.
        assert!(studio.eye.y > plain.eye.y);
        assert!(studio.forward.y < 0.0);
        // The whole figure is in the picture, head and feet.
        for y in [subject.min.y, subject.max.y] {
            let p = studio.view_proj * glam::Vec4::new(0.0, y, 0.0, 1.0);
            assert!((p.y / p.w).abs() < 0.95, "{y}: {}", p.y / p.w);
        }
        // Reset of the face keeps the old framing.
        assert_eq!(View::start(Preset::Face).distance, 1.0);
        assert_eq!(View::start(Preset::Body).distance, STUDIO_DISTANCE);
    }

    #[test]
    fn default_view_looks_at_the_front() {
        let camera = camera(&figure(), &View::default(), 512, 512).expect("camera");
        // The camera is on the +Z side, level with the figure's centre.
        assert!(camera.eye.z > 1.0 && camera.eye.x.abs() < 1e-5);
        assert!((camera.forward - Vec3::NEG_Z).length() < 1e-5);
        // The model's +X (its left hand) appears on the right of the image.
        assert!(project(&camera, Vec3::new(0.7, 0.8, 0.0)).x > 0.5);
        // Up stays up.
        assert!(project(&camera, Vec3::new(0.0, 1.5, 0.0)).y > 0.5);
    }

    #[test]
    fn whole_figure_fits_with_margin_at_any_yaw() {
        let subject = figure();
        // Seen from the front, the whole bounding box fits.
        let front = camera(&subject, &View::default(), 512, 512).expect("camera");
        for corner in 0..8 {
            let p = Vec3::new(
                if corner & 1 == 0 {
                    subject.min.x
                } else {
                    subject.max.x
                },
                if corner & 2 == 0 {
                    subject.min.y
                } else {
                    subject.max.y
                },
                if corner & 4 == 0 {
                    subject.min.z
                } else {
                    subject.max.z
                },
            );
            let ndc = project(&front, p);
            assert!(ndc.x.abs() <= 1.0 && ndc.y.abs() <= 1.0, "front: {ndc:?}");
        }
        // While orbiting, the extremes of a T-pose figure stay in frame: top
        // of the head, feet, and both hands at shoulder height.
        let extremes = [
            Vec3::new(0.0, 1.6, 0.0),
            Vec3::new(0.15, 0.0, 0.15),
            Vec3::new(-0.15, 0.0, -0.15),
            Vec3::new(0.8, 1.35, 0.0),
            Vec3::new(-0.8, 1.35, 0.0),
        ];
        for yaw in [0.0, 35.0, 90.0, 180.0, -120.0] {
            let view = View {
                yaw_degrees: yaw,
                ..View::default()
            };
            let camera = camera(&subject, &view, 512, 512).expect("camera");
            for p in extremes {
                let ndc = project(&camera, p);
                assert!(
                    ndc.x.abs() <= 1.0 && ndc.y.abs() <= 1.0,
                    "yaw {yaw}: {p:?} -> {ndc:?}"
                );
                assert!(ndc.z > 0.0 && ndc.z < 1.0, "yaw {yaw}: depth {}", ndc.z);
            }
        }
    }

    #[test]
    fn face_preset_centres_on_the_head() {
        let subject = figure();
        let view = View {
            preset: Preset::Face,
            ..View::default()
        };
        let camera = camera(&subject, &view, 512, 512).expect("camera");
        assert!(camera.target.y > 1.4 && camera.target.y < 1.6);
        // Eyes near the middle, the top of the head inside the frame, the
        // feet far outside it.
        let eyes = project(&camera, Vec3::new(0.0, 1.47, 0.05));
        assert!(eyes.x.abs() < 0.1 && eyes.y.abs() < 0.3, "{eyes:?}");
        assert!(project(&camera, Vec3::new(0.0, 1.6, 0.0)).y < 1.0);
        assert!(project(&camera, Vec3::new(0.0, 0.0, 0.0)).y < -1.0);
    }

    #[test]
    fn face_preset_without_a_head_bone_still_works() {
        let mut subject = figure();
        subject.head = None;
        subject.eyes = None;
        let view = View {
            preset: Preset::Face,
            ..View::default()
        };
        let camera = camera(&subject, &view, 512, 512).expect("camera");
        assert!(camera.target.y > 1.3 && camera.target.y < 1.6);
    }

    #[test]
    fn hostile_inputs_are_clamped_or_rejected() {
        let subject = figure();
        let wild = View {
            preset: Preset::Body,
            yaw_degrees: f32::NAN,
            pitch_degrees: 1e9,
            distance: -5.0,
            pan: Vec3::new(f32::NAN, 1e30, 0.0),
        };
        let camera_ok = camera(&subject, &wild, 64, 64).expect("clamped");
        assert!(camera_ok.view_proj.is_finite());
        assert!(camera(&subject, &View::default(), 0, 64).is_err());
        let mut broken = subject;
        broken.max.x = f32::INFINITY;
        assert!(camera(&broken, &View::default(), 64, 64).is_err());
        // A degenerate, zero-size model must not produce NaNs either.
        let point = Subject {
            min: Vec3::ZERO,
            max: Vec3::ZERO,
            head: None,
            eyes: None,
        };
        assert!(camera(&point, &View::default(), 64, 64).is_ok());
    }

    #[test]
    fn pan_moves_the_target_and_keeps_the_view_direction() {
        let subject = figure();
        let plain = camera(&subject, &View::default(), 800, 600).expect("camera");
        // Seen from the front: right is +X, up is +Y.
        assert!((plain.right - Vec3::X).length() < 1e-5, "{:?}", plain.right);
        assert!((plain.up - Vec3::Y).length() < 1e-5, "{:?}", plain.up);

        let view = View {
            pan: Vec3::new(0.2, -0.1, 0.0),
            ..View::default()
        };
        let panned = camera(&subject, &view, 800, 600).expect("camera");
        assert!((panned.target - plain.target - view.pan).length() < 1e-5);
        assert!((panned.eye - plain.eye - view.pan).length() < 1e-5);
        assert!((panned.forward - plain.forward).length() < 1e-6);
        assert!((panned.distance - plain.distance).abs() < 1e-5);
        // Moving the target to the model's left (+X) slides the model to the
        // left of the image; the old target is no longer in the centre.
        assert!(project(&panned, plain.target).x < -0.05);
        // The whole figure is still between the near and far planes.
        for p in [subject.min, subject.max] {
            let ndc = project(&panned, p);
            assert!(ndc.z > 0.0 && ndc.z < 1.0, "depth {}", ndc.z);
        }

        // One pixel at the target's depth: the visible height divided by the
        // image height.
        let visible = 2.0 * plain.distance * (plain.fov_y * 0.5).tan();
        assert!((plain.metres_per_pixel(600) - visible / 600.0).abs() < 1e-7);
        let top = plain.target + plain.up * (visible * 0.5);
        assert!((project(&plain, top).y - 1.0).abs() < 1e-3);

        // From the side the basis turns with the camera.
        let side = View {
            yaw_degrees: 90.0,
            ..View::default()
        };
        let side = camera(&subject, &side, 800, 600).expect("camera");
        assert!((side.right - Vec3::NEG_Z).length() < 1e-5, "{:?}", side.right);
        assert!((side.up - Vec3::Y).length() < 1e-5);
    }

    #[test]
    fn pan_is_limited_to_a_few_model_radii() {
        let subject = figure();
        let radius = (subject.max - subject.min).length() * 0.5;
        let plain = camera(&subject, &View::default(), 512, 512).expect("camera");
        let far = View {
            pan: Vec3::new(1000.0, 0.0, 0.0),
            ..View::default()
        };
        let far = camera(&subject, &far, 512, 512).expect("camera");
        let moved = (far.target - plain.target).length();
        assert!((moved - radius * MAX_PAN_RADII).abs() < 1e-3, "{moved}");
        assert!(far.view_proj.is_finite());
    }

    #[test]
    fn a_large_scene_is_never_cut_off() {
        let subject = figure();
        for view in [
            View::default(),
            View { distance: MAX_DISTANCE, yaw_degrees: 135.0, pitch_degrees: 30.0, ..View::default() },
            View { distance: MIN_DISTANCE, ..View::default() },
            View { preset: Preset::Face, distance: MIN_DISTANCE, ..View::default() },
        ] {
            let camera = camera(&subject, &view, 1920, 1080).expect("camera");
            // A wall 1 km behind what the camera looks at is still drawn,
            // and nearer things get larger depth (reverse-Z).
            let far = camera.target + camera.forward * 1000.0;
            let mid = camera.target + camera.forward * 10.0;
            let z_far = project(&camera, far).z;
            let z_mid = project(&camera, mid).z;
            assert!(z_far > 0.0 && z_far < z_mid && z_mid < 1.0, "{view:?}: {z_far} {z_mid}");
            // Something a few centimetres in front of the lens is too.
            let close = camera.eye + camera.forward * 0.06;
            let z_close = project(&camera, close).z;
            assert!(z_close > z_mid && z_close <= 1.0, "{view:?}: {z_close}");
            assert!(camera.near <= 0.05 && camera.near >= 0.003);
            assert!((camera.projection * camera.view - camera.view_proj).abs_diff_eq(Mat4::ZERO, 1e-4));
        }
    }

    /// The figure with its middle and eyes moved by `shift` and its width
    /// grown by `arms` on each side.
    fn posed(shift: Vec3, arms: f32) -> Subject {
        let f = figure().moved(shift);
        Subject {
            min: f.min - Vec3::new(arms, 0.0, 0.0),
            max: f.max + Vec3::new(arms, 0.0, 0.0),
            ..f
        }
    }

    fn contains(outer: &Subject, inner: &Subject, slack: f32) -> bool {
        outer.min.cmple(inner.min + Vec3::splat(slack)).all() && outer.max.cmpge(inner.max - Vec3::splat(slack)).all()
    }

    const DT: f32 = 1.0 / 60.0;

    #[test]
    fn steady_ignores_idle_sway_and_arm_swing() {
        let mut steady = Steady::new(&figure());
        let mut first: Option<Subject> = None;
        for frame in 0..60 * 20 {
            let t = frame as f32 * DT;
            let sway = Vec3::new(0.03 * (t * 1.3).sin(), 0.01 * (t * 2.1).sin(), 0.02 * (t * 0.9).cos());
            let arms = 0.08 * (t * 2.0).sin().abs();
            let now = posed(sway, arms);
            let shot = steady.update(&now, DT);
            if t > 3.0 {
                assert!(contains(&shot, &now, 0.0), "the figure left the frame at {t}s");
                let first = *first.get_or_insert(shot);
                // After settling the frame barely moves (a few millimetres).
                assert!((shot.min - first.min).abs().max_element() < 0.006, "frame moved at {t}s");
                assert!((shot.max - first.max).abs().max_element() < 0.006, "frame moved at {t}s");
                // The eye line holds still too.
                let (a, b) = (face_point(&shot).unwrap(), face_point(&first).unwrap());
                assert!((a - b).length() < 0.006, "eye line moved at {t}s");
            }
        }
    }

    #[test]
    fn steady_follows_a_walk_and_recentres_when_it_stops() {
        let mut steady = Steady::new(&figure());
        let mut shot = figure();
        let mut now = figure();
        // Walk 2 m to the side in 2 s.
        for frame in 0..120 {
            now = posed(Vec3::new(frame as f32 / 60.0, 0.0, 0.0), 0.0);
            shot = steady.update(&now, DT);
            // Never out of the frame while walking.
            assert!(contains(&shot, &now, 0.0), "lost the figure at frame {frame}");
        }
        // Then stand there: the camera recomposes on the figure.
        for _ in 0..60 * 6 {
            shot = steady.update(&now, DT);
        }
        let middle = |s: &Subject| (s.min + s.max) * 0.5;
        assert!((middle(&shot) - middle(&now)).length() < 0.02);
        assert!(contains(&shot, &now, 0.0));
        // And it does not stay zoomed out.
        let (held, figure) = (shot.max - shot.min, now.max - now.min);
        assert!(held.x < figure.x * 1.3, "{held} vs {figure}");
    }

    #[test]
    fn steady_zooms_out_fast_and_in_slowly() {
        let mut steady = Steady::new(&figure());
        let raised = posed(Vec3::ZERO, 0.4);
        let mut shot = figure();
        for _ in 0..30 {
            shot = steady.update(&raised, DT);
        }
        // Half a second later the raised arms fit.
        assert!(contains(&shot, &raised, 0.01));
        // Arms down: it holds the wide frame for a while ...
        let down = figure();
        for _ in 0..60 {
            shot = steady.update(&down, DT);
        }
        assert!(shot.max.x - shot.min.x > raised.max.x - raised.min.x);
        // ... then tightens.
        for _ in 0..60 * 6 {
            shot = steady.update(&down, DT);
        }
        assert!(shot.max.x - shot.min.x < (down.max.x - down.min.x) * 1.3);
        assert!(contains(&shot, &down, 0.0));
    }

    #[test]
    fn steady_survives_bad_input() {
        let mut steady = Steady::new(&figure());
        let bad = Subject {
            min: Vec3::splat(f32::NAN),
            ..figure()
        };
        let shot = steady.update(&bad, f32::INFINITY);
        assert!(shot.min.is_finite() && shot.max.is_finite());
        let shot = steady.update(&figure(), -1.0);
        assert!(shot.min.is_finite() && shot.max.is_finite());
    }

    fn bits(camera: &Camera) -> [u32; 16] {
        camera.view_proj.to_cols_array().map(f32::to_bits)
    }

    /// A fixed camera is where it was put, whatever the characters do, and
    /// the same values give the same matrix bit for bit.
    #[test]
    fn a_fixed_camera_ignores_the_characters_and_replays_exactly() {
        let fixed = Fixed::new(Vec3::new(-1.37, 2.05, 9.81), Vec3::new(0.12, 1.0, 1.6), 30.0).expect("fixed");
        let view = View { preset: Preset::Fixed(fixed), yaw_degrees: 77.0, distance: 3.0, pan: Vec3::X, ..View::default() };
        let here = camera(&figure(), &view, 1464, 1004).expect("camera");
        assert_eq!(here.eye.to_array(), fixed.eye.to_array());
        assert_eq!(here.target.to_array(), fixed.target.to_array());
        assert_eq!(here.fov_y, 30f32.to_radians());
        // The target is in the middle of the picture.
        let middle = project(&here, fixed.target);
        assert!(middle.x.abs() < 1e-5 && middle.y.abs() < 1e-5, "{middle:?}");
        // Characters that walked away, or a box that is not even finite.
        let far = figure().moved(Vec3::new(4.0, 0.0, -2.0));
        let broken = Subject { min: Vec3::splat(f32::NAN), ..figure() };
        for subject in [far, broken] {
            let there = camera(&subject, &view, 1464, 1004).expect("camera");
            assert_eq!(bits(&there), bits(&here));
        }
        // What is reported (and saved) gives the same camera again.
        let again = Fixed::of(&here);
        assert_eq!(again, fixed);
        let replay = camera(&figure(), &View { preset: Preset::Fixed(again), ..View::default() }, 1464, 1004).expect("camera");
        assert_eq!(bits(&replay), bits(&here));
        assert_eq!(view.preset.name(), "fixed");
        assert_eq!(view.preset.fixed(), Some(fixed));
    }

    /// Freezing a following view keeps the picture: the fixed camera made
    /// from it shows every point at the same place.
    #[test]
    fn freezing_a_following_view_keeps_the_picture() {
        for view in [
            View { yaw_degrees: -10.0, pitch_degrees: 12.0, distance: 0.6, ..View::default() },
            View { yaw_degrees: 28.0, pitch_degrees: 6.0, distance: 0.3, pan: Vec3::new(-0.4, 0.1, 0.0), ..View::default() },
            View { preset: Preset::Face, yaw_degrees: 200.0, ..View::default() },
        ] {
            let following = camera(&figure(), &view, 1464, 1004).expect("camera");
            let fixed = Fixed::of(&following);
            let frozen = camera(&figure(), &View { preset: Preset::Fixed(fixed), ..View::default() }, 1464, 1004).expect("camera");
            assert_eq!(frozen.eye, following.eye);
            assert_eq!(frozen.target, following.target);
            assert!((frozen.fov_y - following.fov_y).abs() < 1e-6);
            for p in [Vec3::new(0.7, 1.5, 0.1), Vec3::new(-0.6, 0.2, -0.15), Vec3::new(3.0, 2.5, -4.0)] {
                let (a, b) = (project(&following, p), project(&frozen, p));
                assert!((a - b).abs().max_element() < 1e-4, "{view:?} {p}: {a} vs {b}");
            }
        }
        // Whole degrees come back as whole degrees.
        let body = camera(&figure(), &View::default(), 800, 600).expect("camera");
        assert_eq!(Fixed::of(&body).fov_degrees, 30.0);
    }

    #[test]
    fn a_fixed_camera_orbits_zooms_and_moves_around_its_target() {
        let fixed = Fixed::new(Vec3::new(0.0, 1.0, 5.0), Vec3::new(0.0, 1.0, 0.0), 40.0).expect("fixed");
        // A quarter turn: from in front (+Z) to the +X side, same distance.
        let side = fixed.orbited(90.0, 0.0);
        assert!((side.eye - Vec3::new(5.0, 1.0, 0.0)).length() < 1e-4, "{:?}", side.eye);
        assert_eq!(side.target, fixed.target);
        assert!((side.distance() - 5.0).abs() < 1e-4);
        // Up, and never over the top.
        let up = fixed.orbited(0.0, 30.0);
        assert!((up.eye.y - (1.0 + 5.0 * 30f32.to_radians().sin())).abs() < 1e-4);
        let top = fixed.orbited(0.0, 1e6);
        assert!(top.eye.y < 6.0 && (top.eye.z - top.target.z).abs() > 1e-3);
        assert!(camera(&figure(), &View { preset: Preset::Fixed(top), ..View::default() }, 64, 64).is_ok());
        // The same turn as the following camera makes.
        let turned = fixed.orbited(-25.0, 10.0);
        let offset = turned.eye - turned.target;
        assert!((offset.x.atan2(offset.z).to_degrees() + 25.0).abs() < 1e-3);
        // Zoom along the line of sight, within limits.
        let close = fixed.zoomed(0.5);
        assert!((close.eye - Vec3::new(0.0, 1.0, 2.5)).length() < 1e-5);
        assert!((fixed.zoomed(1e-9).distance() - FIXED_DISTANCE.0).abs() < 1e-4);
        assert!((fixed.zoomed(1e9).distance() - FIXED_DISTANCE.1).abs() < 1e-2);
        assert_eq!(fixed.zoomed(f32::NAN), fixed);
        // Moving carries eye and target together.
        let moved = fixed.moved(Vec3::new(1.0, -0.5, 2.0));
        assert_eq!(moved.eye - fixed.eye, moved.target - fixed.target);
        assert_eq!(fixed.moved(Vec3::splat(f32::INFINITY)), fixed);
        assert_eq!(fixed.orbited(f32::NAN, 0.0), fixed);
    }

    #[test]
    fn fixed_cameras_from_outside_are_checked() {
        let (eye, target) = (Vec3::new(0.0, 1.0, 5.0), Vec3::new(0.0, 1.0, 0.0));
        assert!(Fixed::new(eye, eye, 30.0).is_none());
        assert!(Fixed::new(Vec3::new(f32::NAN, 0.0, 0.0), target, 30.0).is_none());
        assert!(Fixed::new(eye, Vec3::splat(1e9), 30.0).is_none());
        assert!(Fixed::new(eye, target, f32::NAN).is_none());
        assert_eq!(Fixed::new(eye, target, 500.0).map(|f| f.fov_degrees), Some(FIXED_FOV.1));
        assert_eq!(Fixed::new(eye, target, 0.0).map(|f| f.fov_degrees), Some(FIXED_FOV.0));
        // Straight down works too.
        let down = Fixed::new(Vec3::new(0.0, 4.0, 0.0), Vec3::ZERO, 60.0).expect("fixed");
        let c = camera(&figure(), &View { preset: Preset::Fixed(down), ..View::default() }, 64, 64).expect("camera");
        assert!(c.view_proj.is_finite());
        // The plain name alone is not a view.
        assert!(Preset::parse("fixed").is_err());
    }

    #[test]
    fn preset_names() {
        assert_eq!(Preset::parse("body").ok(), Some(Preset::Body));
        assert_eq!(Preset::parse("face").ok(), Some(Preset::Face));
        assert!(Preset::parse("../etc").is_err());
    }
}
