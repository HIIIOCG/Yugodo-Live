//! Live screens on feature-pack props: a box part with `"screen": {...}`
//! shows the scene as a second camera sees it (a monitor showing a game or a
//! stream, a TV). The camera draws into one offscreen texture a few dozen
//! times a second (`render::Gpu::draw_screen`), and the picture side of the
//! box shows that texture unlit (`render::Gpu::bind_screen_draws`). A screen
//! that sees itself shows its previous picture, so there is no recursion.
//!
//! One live screen at a time: the first `screen` part of the active feature
//! packs. Other screen parts show the same picture.

use crate::Res;
use crate::camera::Camera;
use crate::feature::{Feature, Params, Part};
use glam::{Mat4, Vec3};
use serde::{Deserialize, Serialize};
use std::time::Instant;

/// The `screen` option of a box part.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ScreenSpec {
    /// Which side of the box shows the picture (in the part's own axes).
    #[serde(default)]
    pub face: Face,
    /// Picture size in pixels (16..=2048). 512 × 288 is 16:9 and cheap.
    #[serde(default = "default_width")]
    pub width: u32,
    #[serde(default = "default_height")]
    pub height: u32,
    /// Pictures per second (1..=60); the window's frame rate at most.
    #[serde(default = "default_fps")]
    pub fps: f32,
    /// Multiplier on the picture (1 = as rendered; it is not lit by the scene).
    #[serde(default = "default_brightness")]
    pub brightness: f32,
    /// MSAA samples of the screen's own picture (1, 2, 4).
    #[serde(default = "default_samples")]
    pub samples: u32,
    /// Show the stress-test crowd too (it costs the most to draw).
    #[serde(default = "default_crowd")]
    pub crowd: bool,
    #[serde(default)]
    pub camera: ScreenCamera,
}

fn default_crowd() -> bool {
    true
}

fn default_width() -> u32 {
    512
}
fn default_height() -> u32 {
    288
}
fn default_fps() -> f32 {
    30.0
}
fn default_brightness() -> f32 {
    1.0
}
fn default_samples() -> u32 {
    4
}

/// A side of a box.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
pub enum Face {
    #[serde(rename = "+x")]
    PosX,
    #[serde(rename = "-x")]
    NegX,
    #[serde(rename = "+y")]
    PosY,
    #[serde(rename = "-y")]
    NegY,
    /// Characters face +Z, so a screen facing the viewer by default.
    #[serde(rename = "+z")]
    #[default]
    PosZ,
    #[serde(rename = "-z")]
    NegZ,
}

impl Face {
    /// Outward normal, and the picture's right and up directions seen from
    /// outside.
    fn axes(self) -> (Vec3, Vec3, Vec3) {
        let (n, up) = match self {
            Face::PosX => (Vec3::X, Vec3::Y),
            Face::NegX => (Vec3::NEG_X, Vec3::Y),
            Face::PosZ => (Vec3::Z, Vec3::Y),
            Face::NegZ => (Vec3::NEG_Z, Vec3::Y),
            Face::PosY => (Vec3::Y, Vec3::NEG_Z),
            Face::NegY => (Vec3::NEG_Y, Vec3::Z),
        };
        // Looking at the side from outside (along -n), right = forward × up.
        let right = (-n).cross(up);
        (n, right, up)
    }
}

/// What the screen's camera looks at.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "mode", rename_all = "snake_case")]
pub enum ScreenCamera {
    /// Circles a character (a stream's showcase camera).
    Orbit {
        #[serde(default)]
        row: usize,
        /// Metres from the point looked at.
        #[serde(default = "orbit_distance")]
        distance: f32,
        /// Camera height above the point looked at (metres).
        #[serde(default = "orbit_height")]
        height: f32,
        /// The point looked at, relative to the head (metres, + up).
        #[serde(default = "orbit_look")]
        look: f32,
        /// Degrees per second (negative: the other way).
        #[serde(default = "orbit_speed")]
        speed: f32,
        /// Vertical field of view, degrees.
        #[serde(default = "fov_40")]
        fov: f32,
    },
    /// Behind a character's shoulder, looking where the character faces (a
    /// third-person game).
    Shoulder {
        #[serde(default)]
        row: usize,
        /// Metres behind the head.
        #[serde(default = "shoulder_back")]
        back: f32,
        /// Metres above the head.
        #[serde(default = "shoulder_up")]
        up: f32,
        /// Metres to the camera's right.
        #[serde(default = "shoulder_side")]
        side: f32,
        /// How far ahead the camera looks (metres).
        #[serde(default = "shoulder_ahead")]
        ahead: f32,
        #[serde(default = "fov_50")]
        fov: f32,
    },
    /// A camera standing still.
    Fixed {
        eye: [f32; 3],
        target: [f32; 3],
        #[serde(default = "fov_40")]
        fov: f32,
        /// "world" (default) or "prop": in the prop's own axes, moving with it.
        #[serde(default)]
        space: Space,
    },
}

impl Default for ScreenCamera {
    fn default() -> Self {
        ScreenCamera::Orbit {
            row: 0,
            distance: orbit_distance(),
            height: orbit_height(),
            look: orbit_look(),
            speed: orbit_speed(),
            fov: fov_40(),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum Space {
    #[default]
    World,
    Prop,
}

fn orbit_distance() -> f32 {
    1.8
}
fn orbit_height() -> f32 {
    0.15
}
fn orbit_look() -> f32 {
    -0.2
}
fn orbit_speed() -> f32 {
    15.0
}
fn fov_40() -> f32 {
    40.0
}
fn fov_50() -> f32 {
    50.0
}
fn shoulder_back() -> f32 {
    0.8
}
fn shoulder_up() -> f32 {
    0.15
}
fn shoulder_side() -> f32 {
    0.3
}
fn shoulder_ahead() -> f32 {
    3.0
}

/// The picture quad of a screen part: just outside side `face` of a box
/// with half size `half`.
pub struct Quad {
    pub pos: [[f32; 3]; 4],
    pub nrm: [[f32; 3]; 4],
    pub uv: [[f32; 2]; 4],
    pub idx: [u32; 6],
    pub min: [f32; 3],
    pub max: [f32; 3],
}

/// Half a millimetre in front of the side, so it never fights with it.
const LIFT: f32 = 0.0005;

pub fn quad(half: Vec3, face: Face) -> Quad {
    let (n, right, up) = face.axes();
    let centre = n * (n.abs().dot(half) + LIFT);
    let (r, u) = (right * right.abs().dot(half), up * up.abs().dot(half));
    // Texture rows go down: v = 0 is the top of the picture.
    let corners = [(-1.0, -1.0, [0.0, 1.0]), (1.0, -1.0, [1.0, 1.0]), (1.0, 1.0, [1.0, 0.0]), (-1.0, 1.0, [0.0, 0.0])];
    let pos = corners.map(|(a, b, _)| (centre + r * a + u * b).to_array());
    let uv = corners.map(|(_, _, uv)| uv);
    let (mut min, mut max) = ([f32::MAX; 3], [f32::MIN; 3]);
    for p in &pos {
        for k in 0..3 {
            min[k] = min[k].min(p[k]);
            max[k] = max[k].max(p[k]);
        }
    }
    // right × up = n, so 0-1-2 is counter-clockwise seen from outside.
    Quad { pos, nrm: [n.to_array(); 4], uv, idx: [0, 1, 2, 0, 2, 3], min, max }
}

/// The live screen of the active features: its feature, prop, group and
/// part, with the part's place in the prop.
#[derive(Debug, Clone)]
pub struct Active {
    pub feature: String,
    pub prop: String,
    pub group: String,
    pub spec: ScreenSpec,
}

impl ScreenSpec {
    pub fn size(&self) -> (u32, u32) {
        (self.width.clamp(16, 2048), self.height.clamp(16, 2048))
    }

    /// Seconds between pictures.
    pub fn interval(&self) -> f32 {
        1.0 / if self.fps.is_finite() { self.fps.clamp(1.0, 60.0) } else { 30.0 }
    }
}

/// The first box part with a screen in the active features.
pub fn find(active: &[(&Feature, Params)]) -> Option<Active> {
    active.iter().find_map(|(feature, _)| {
        feature.props.iter().find_map(|prop| {
            prop.parts.iter().find_map(|part: &Part| {
                let spec = part.screen.clone().filter(|_| part.shape == crate::feature::Shape::Box)?;
                Some(Active {
                    feature: feature.id.clone(),
                    prop: prop.id.clone(),
                    group: part.group.clone(),
                    spec,
                })
            })
        })
    })
}

/// What the camera needs to know about a character row.
#[derive(Debug, Clone, Copy)]
pub struct RowView {
    pub head: Vec3,
    /// Horizontal unit vector the character faces.
    pub forward: Vec3,
}

/// The screen camera at `seconds` since the screen started. `prop` is where
/// the screen's prop group stands now.
pub fn camera(
    spec: &ScreenSpec,
    prop: Mat4,
    row: impl Fn(usize) -> Option<RowView>,
    seconds: f32,
) -> Res<Camera> {
    let (width, height) = spec.size();
    match &spec.camera {
        ScreenCamera::Orbit { row: r, distance, height: h, look, speed, fov } => {
            let who = row(*r).ok_or_else(|| format!("screen camera: character row {r} is not shown"))?;
            let target = who.head + Vec3::Y * *look;
            let start = who.forward.x.atan2(who.forward.z);
            let angle = start + (speed * seconds).to_radians();
            let eye = target + Vec3::new(angle.sin(), 0.0, angle.cos()) * distance.max(0.2) + Vec3::Y * *h;
            crate::camera::look_at(eye, target, *fov, width, height)
        }
        ScreenCamera::Shoulder { row: r, back, up, side, ahead, fov } => {
            let who = row(*r).ok_or_else(|| format!("screen camera: character row {r} is not shown"))?;
            let f = who.forward;
            let right = f.cross(Vec3::Y).normalize_or(Vec3::X);
            let eye = who.head - f * *back + Vec3::Y * *up + right * *side;
            let target = who.head + f * ahead.max(0.3) - Vec3::Y * 0.2;
            crate::camera::look_at(eye, target, *fov, width, height)
        }
        ScreenCamera::Fixed { eye, target, fov, space } => {
            let (eye, target) = (Vec3::from_array(*eye), Vec3::from_array(*target));
            let (eye, target) = match space {
                Space::World => (eye, target),
                Space::Prop => (prop.transform_point3(eye), prop.transform_point3(target)),
            };
            crate::camera::look_at(eye, target, *fov, width, height)
        }
    }
}

/// The running screen: when it drew last and what that cost.
#[derive(Debug)]
pub struct Runtime {
    started: Instant,
    last: Option<Instant>,
    /// CPU time of a picture (encoding and submitting), ms: running average.
    pub cpu_ms: f64,
    /// The last picture's CPU time, ms.
    pub cpu_ms_last: f64,
    /// Pictures drawn since the window started.
    pub frames: u64,
    pub error: Option<String>,
}

impl Default for Runtime {
    fn default() -> Self {
        Runtime { started: Instant::now(), last: None, cpu_ms: 0.0, cpu_ms_last: 0.0, frames: 0, error: None }
    }
}

/// The most pictures a second any prop screen is given: 15, or
/// `YUGODO_SCREEN_FPS` (60 leaves it to the feature's `fps`).
fn max_fps() -> f32 {
    static FPS: std::sync::OnceLock<f32> = std::sync::OnceLock::new();
    *FPS.get_or_init(|| std::env::var("YUGODO_SCREEN_FPS").ok().and_then(|v| v.parse().ok()).filter(|v: &f32| v.is_finite()).unwrap_or(15.0).clamp(1.0, 60.0))
}

impl Runtime {
    /// Seconds since the window started (the orbit's clock).
    pub fn seconds(&self) -> f32 {
        self.started.elapsed().as_secs_f32()
    }

    /// Time for the next picture (and, if so, it counts as taken now).
    pub fn due(&mut self, spec: &ScreenSpec) -> bool {
        let now = Instant::now();
        // A little early is fine: a 30 fps screen in a 60 fps window then
        // takes every second frame instead of drifting.
        // Never more often than `max_fps()`: a picture of the screen is a
        // second scene encoded in that window frame.
        let wait = spec.interval().max(1.0 / max_fps()) * 0.9;
        if self.last.is_some_and(|last| now.duration_since(last).as_secs_f32() < wait) {
            return false;
        }
        self.last = Some(now);
        true
    }

    pub fn drawn(&mut self, result: Res<f64>) {
        match result {
            Ok(ms) => {
                // A running average (about the last 20 pictures), not the
                // last one: one slow frame does not show as the cost.
                self.cpu_ms = if self.frames == 0 { ms } else { self.cpu_ms * 0.95 + ms * 0.05 };
                self.cpu_ms_last = ms;
                self.frames += 1;
                self.error = None;
            }
            Err(error) => self.error = Some(error),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn quad_faces_out_with_upright_picture() {
        let q = quad(Vec3::new(0.002, 0.175, 0.305), Face::NegX);
        // In front of the -X side.
        assert!(q.pos.iter().all(|p| (p[0] + 0.0025).abs() < 1e-6));
        // Seen from -X looking +X, the right is +Z: u grows with z, v falls with y.
        assert_eq!(q.uv[1], [1.0, 1.0]);
        assert!(q.pos[1][2] > 0.0 && q.pos[1][1] < 0.0);
        let p = |i: usize| Vec3::from_array(q.pos[i]);
        let n = (p(1) - p(0)).cross(p(2) - p(0)).normalize();
        assert!((n - Vec3::NEG_X).length() < 1e-5);
    }

    #[test]
    fn screen_part_gets_its_own_draw() {
        let part: Part = serde_json::from_str(
            r##"{"shape":"box","size":[0.004,0.35,0.61],"color":"#22364A","screen":{"face":"-x"}}"##,
        )
        .unwrap();
        let bytes = crate::feature::group_glb(&[&part]);
        let model = crate::feature::group_model(&bytes, "t").unwrap();
        let screens: Vec<_> = model
            .draws
            .iter()
            .filter(|d| model.materials[d.material].name == crate::render::SCREEN_MATERIAL)
            .collect();
        assert_eq!(screens.len(), 1);
        assert_eq!(screens[0].indices.len(), 6);
        assert_eq!(model.draws.len(), 2);
        // A part without a screen keeps one draw and serialises without it.
        let plain: Part = serde_json::from_str(r#"{"shape":"box","size":[1,1,1]}"#).unwrap();
        assert!(!serde_json::to_string(&plain).unwrap().contains("screen"));
    }

    #[test]
    fn spec_parses_with_defaults() {
        let s: ScreenSpec = serde_json::from_str(r#"{"face":"-x","camera":{"mode":"shoulder","row":1}}"#).unwrap();
        assert_eq!(s.face, Face::NegX);
        assert_eq!(s.size(), (512, 288));
        assert!(matches!(s.camera, ScreenCamera::Shoulder { row: 1, .. }));
        let row = |_| Some(RowView { head: Vec3::new(0.0, 1.5, 0.0), forward: Vec3::Z });
        let cam = camera(&s, Mat4::IDENTITY, row, 0.0).unwrap();
        assert!(cam.eye.z < 0.0 && cam.target.z > 0.0);
        let o: ScreenSpec = serde_json::from_str("{}").unwrap();
        let cam = camera(&o, Mat4::IDENTITY, row, 6.0).unwrap();
        assert!((cam.eye - cam.target).length() > 1.0);
    }
}
