//! The motion check: a character's whole motion, verified against the scene.
//!
//! `GET /api/window/clipping` measures the frame on screen: what it finds
//! depends on where the characters happen to be. This module makes a
//! character's motion a list of named **states** (the seated pose, its loop
//! half way and at its far end, the sway's ends, every knob at its lowest
//! and highest, each stop of its routine, the slide onto a seat), puts a
//! copy of the skeleton into each of them off screen
//! ([`crate::animate::CharacterAnim::probe`]: nothing of the GPU, nothing
//! shows in the window) and measures each with [`crate::clip_check`]. All
//! states pass, or the report says which body part is in which prop part in
//! which state, how deep, and which way out.
//!
//! The window thread only hands over a [`Scene`] (the skeletons copied, the
//! prop parts near the characters); the work runs on the thread that asked.
//!
//! What a state must hold:
//! * no body part deeper in a prop part than allowed
//!   ([`crate::clip_check::SOFT_MM`], [`crate::clip_check::HARD_MM`]);
//! * **support**: something holds the body up from below. Standing, part
//!   of the lower body rests on a prop or on the ground (y = 0) within
//!   [`SUPPORT_MM`]; seated, the pelvis itself does (feet may hang), or it
//!   rests on the character's own legs (kneeling) and those rest on
//!   something. A cushion touching the back, an armrest beside a thigh hold
//!   nothing up, and neither do thighs that slope down onto a seat while
//!   the bottom hovers over it.
//!
//! Told but not held against the pose: hair, skirts and other secondary
//! vertices (no pose of the skeleton moves them), and the slide onto and
//! off a seat (the engine's own blend).

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::sync::Arc;

use glam::{Mat4, Vec2, Vec3};
use serde::Serialize;

use crate::animate::CharacterAnim;
use crate::clip_check::{self, Finding, Skin, Solid, SolidCache};
use crate::feature::{Attach, Feature, FollowSource, Num, Params, Part, PoseSpec, Prop};
use crate::roam::{Gesture, Grid, Layer, StopKind};
use crate::settings::ParamKind;

/// A body that rests on something is within this of it (millimetres).
pub const SUPPORT_MM: f32 = 15.0;
/// A pelvis this close to the character's own lower legs rests on them.
const SELF_SUPPORT_MM: f32 = 45.0;
/// Frames the spring bones get to come to rest in a state.
const SETTLE_STEPS: usize = 60;
const SETTLE_STEPS_QUICK: usize = 6;

/// One character as the window hands it over.
pub struct RowScene {
    pub row: usize,
    pub model: String,
    /// The model file (the vertices are read from it once).
    pub data: Arc<Vec<u8>>,
    pub layout: Vec<crate::model::PaletteSlot>,
    /// The model's root transform (the half turn of VRM 0.x).
    pub root: Mat4,
    /// Its own place (its seat) and where it is right now.
    pub home: Mat4,
    pub place: Mat4,
    /// The joint palette on screen.
    pub palette: Vec<Mat4>,
    /// A copy of its skeleton to pose off screen.
    pub probe: CharacterAnim,
    /// What the motion (idle clip, tracking) gives it right now.
    pub motion: rig::HumanoidPose,
    /// Its roaming layer right now, when it has a routine.
    pub layer: Option<Layer>,
}

/// One group of a prop.
pub struct PropScene {
    pub feature: String,
    /// The prop without its parts: where it stands and what it follows.
    pub prop: Prop,
    pub group: String,
    /// Its parts near a character (index in the prop, part).
    pub parts: Vec<(usize, Part)>,
    /// Where the group is on screen.
    pub matrix: Mat4,
}

/// A feature pack's poses, routines and knobs (no props).
pub struct FeatureScene {
    pub feature: Feature,
    /// Current knob values.
    pub values: Params,
}

/// Everything the check reads, copied out of the window in one go.
pub struct Scene {
    pub rows: Vec<RowScene>,
    pub props: Vec<PropScene>,
    pub features: Vec<FeatureScene>,
    /// The roaming grid (free floor), to find where a character stands up to.
    pub grid: Option<Grid>,
}

/// What is kept between checks: the characters' vertices and the solids of
/// props that did not move.
#[derive(Default)]
pub struct Cache {
    skins: HashMap<(String, usize), Arc<Skin>>,
    solids: SolidCache,
}

impl Cache {
    fn skin(&mut self, row: &RowScene) -> Result<Arc<Skin>, String> {
        let key = (row.model.clone(), Arc::as_ptr(&row.data) as usize);
        if let Some(skin) = self.skins.get(&key) {
            return Ok(skin.clone());
        }
        let model = crate::model::load_bytes(row.data.to_vec(), &row.model)?;
        let skin = Arc::new(Skin::from_model(&model, row.probe.rig()));
        if self.skins.len() > 32 {
            self.skins.clear();
        }
        self.skins.insert(key, skin.clone());
        Ok(skin)
    }
}

/// What kind of state of the motion.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Kind {
    /// The seated pose at the character's own seat (A, the loop, the sway).
    Seat,
    /// A knob at its lowest or highest.
    Knob,
    /// A stop of the routine (standing activity, or a seat elsewhere).
    Stop,
    /// Between standing and sitting (told, not held against the pose).
    Transit,
    /// No pose, no routine: as the motion has it now.
    Idle,
}

/// One state of a character's motion.
#[derive(Clone, Debug)]
pub struct State {
    pub name: String,
    pub kind: Kind,
    /// Where the character stands in it.
    pub place: Mat4,
    /// How far towards the loop's pose B, 0..1.
    pub loop_weight: f32,
    /// The pose's sway (radians).
    pub sway: f32,
    pub layer: Option<Layer>,
    /// A knob held at a value: (feature id, key, value).
    pub knob: Option<(String, String, f32)>,
    /// Sitting: the pelvis must be supported.
    pub seated: bool,
    /// Away from the seat: props held in its hands are out of sight.
    pub hide_held: bool,
    /// Told only; does not fail the check.
    pub advisory: bool,
    /// A stop of the routine: which, and where it is.
    pub spot: Option<Spot>,
}

/// A stop of a routine as a state stands at it.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Spot {
    /// Index in the routine's `stops`.
    pub index: usize,
    /// World x, z; facing (radians); height of the floor it stands on.
    pub at: Vec2,
    pub yaw: f32,
    pub y: f32,
    /// A seat: how much higher than the home seat.
    pub sit: bool,
    pub seat_dy: f32,
}

impl State {
    fn new(name: impl Into<String>, kind: Kind, place: Mat4) -> State {
        State { name: name.into(), kind, place, loop_weight: 0.0, sway: 0.0, layer: None, knob: None, seated: false, hide_held: false, advisory: false, spot: None }
    }

    /// The same state with its stop moved to `at` (and, a seat, raised by
    /// `seat_dy`).
    fn moved(&self, at: Vec2, seat_dy: f32) -> State {
        let mut s = self.clone();
        if let Some(spot) = &mut s.spot {
            spot.at = at;
            s.place = place_at(at, spot.y, spot.yaw);
            if spot.sit {
                spot.seat_dy = seat_dy;
                if let Some(l) = &mut s.layer {
                    l.seat_dy = seat_dy;
                }
            }
        }
        s
    }
}

fn num_key(n: &Num) -> Option<String> {
    match n {
        Num::Param(key) => Some(key.trim_start_matches('$').to_string()),
        Num::Value(_) => None,
    }
}

/// Knobs that move the pose (not the ones that only change its timing).
fn pose_keys(spec: &PoseSpec) -> BTreeSet<String> {
    let mut keys = BTreeSet::new();
    let mut add = |n: &Num| keys.extend(num_key(n));
    spec.bones.values().flatten().for_each(&mut add);
    spec.hips.iter().flatten().for_each(&mut add);
    add(&spec.turn);
    if let Some(s) = &spec.sway {
        add(&s.amplitude);
    }
    if let Some(lp) = &spec.pose_loop {
        lp.bones.values().flatten().for_each(&mut add);
    }
    spec.follow.values().for_each(&mut add);
    spec.offsets.values().flatten().for_each(&mut add);
    keys
}

/// Knobs that move a prop.
fn prop_keys(prop: &Prop) -> BTreeSet<String> {
    let mut keys = BTreeSet::new();
    let mut add = |n: &Num| keys.extend(num_key(n));
    prop.offset.iter().for_each(&mut add);
    add(&prop.yaw);
    add(&prop.scale);
    prop.follow.iter().for_each(|f| add(&f.amount));
    keys
}

fn place_at(xz: Vec2, y: f32, yaw: f32) -> Mat4 {
    Mat4::from_translation(Vec3::new(xz.x, y, xz.y)) * Mat4::from_rotation_y(yaw)
}

fn yaw_of_place(m: Mat4) -> f32 {
    crate::feature::yaw_of(m.to_scale_rotation_translation().1)
}

impl Scene {
    /// The feature whose pose row `row` wears (the first that has one, as
    /// the window picks it).
    fn pose_feature(&self, row: usize) -> Option<&FeatureScene> {
        self.features.iter().find(|f| f.feature.poses.iter().any(|p| p.row == row))
    }

    fn routine(&self, row: usize) -> Option<(&FeatureScene, &crate::roam::RoutineSpec)> {
        self.features.iter().find_map(|f| f.feature.routines.iter().find(|r| r.row == row).map(|r| (f, r)))
    }

    /// The number range of a knob: (lowest, highest, now).
    fn knob_range(&self, feature: &str, key: &str) -> Option<(f32, f32, f32)> {
        let f = self.features.iter().find(|f| f.feature.id == feature)?;
        let p = f.feature.params.iter().find(|p| p.key == key)?;
        let (lo, hi) = match p.kind {
            ParamKind::Float { min, max, .. } => (min as f32, max as f32),
            ParamKind::Int { min, max } => (min as f32, max as f32),
            _ => return None,
        };
        let now = f.values.get(key).copied()?;
        (lo.is_finite() && hi.is_finite() && lo < hi).then_some((lo, hi, now))
    }

    /// Every state of row `row`'s motion. `quick`: the seated pose and its
    /// loop only (what a pose just sent must at least pass).
    pub fn states(&self, row: &RowScene, quick: bool) -> Vec<State> {
        let mut out = Vec::new();
        let pose = self.pose_feature(row.row);
        let routine = self.routine(row.row);
        let seat_layer = routine.is_some().then(|| Layer { seat: 1.0, ..Layer::default() });
        if let Some(f) = pose {
            let o = f.feature.pose_for(row.row, &f.values);
            let mut seat = State::new("seat", Kind::Seat, row.home);
            // A pose that leaves the body on its feet (it only moves the
            // arms, say) has no seat to rest on.
            seat.seated = o.as_ref().is_none_or(off_its_feet);
            seat.layer = seat_layer.clone();
            out.push(seat.clone());
            if o.as_ref().is_some_and(|o| o.pose_loop.is_some()) {
                for (w, name) in [(0.5, "seat, loop half way"), (1.0, "seat, loop at B")] {
                    out.push(State { name: name.into(), loop_weight: w, ..seat.clone() });
                }
            }
            if quick {
                return out;
            }
            let amplitude = o.as_ref().and_then(|o| o.sway).map_or(0.0, |s| s.amplitude.to_radians());
            if amplitude > 1e-3 {
                for (a, name) in [(-amplitude, "seat, sway right"), (amplitude, "seat, sway left")] {
                    out.push(State { name: name.into(), sway: a, ..seat.clone() });
                }
            }
            // Knobs that move this pose, a prop that goes with this
            // character, or a prop standing in the world.
            let mut knobs: BTreeSet<(String, String)> = BTreeSet::new();
            if let Some(spec) = f.feature.poses.iter().find(|p| p.row == row.row) {
                knobs.extend(pose_keys(spec).into_iter().map(|k| (f.feature.id.clone(), k)));
            }
            for p in &self.props {
                if p.prop.attach.row().is_none_or(|r| r == row.row) {
                    knobs.extend(prop_keys(&p.prop).into_iter().map(|k| (p.feature.clone(), k)));
                }
            }
            let sway_key = f.feature.poses.iter().find(|p| p.row == row.row).and_then(|p| p.sway.as_ref()).and_then(|s| num_key(&s.amplitude));
            for (feature, key) in knobs {
                let Some((lo, hi, now)) = self.knob_range(&feature, &key) else { continue };
                for (v, end) in [(lo, "lowest"), (hi, "highest")] {
                    if (v - now).abs() < 1e-5 {
                        continue;
                    }
                    let mut s = seat.clone();
                    s.name = format!("knob {feature}.{key} = {v} ({end})");
                    s.kind = Kind::Knob;
                    s.knob = Some((feature.clone(), key.clone(), v));
                    // The sway's own knob: both ends of that sway.
                    if feature == f.feature.id && sway_key.as_deref() == Some(key.as_str()) {
                        if v.abs() < 1e-3 {
                            continue;
                        }
                        for (side, name) in [(-1.0, "right"), (1.0, "left")] {
                            out.push(State { name: format!("{}, swayed {name}", s.name), sway: side * v.to_radians(), ..s.clone() });
                        }
                        continue;
                    }
                    out.push(s);
                }
            }
        } else if routine.is_none() {
            out.push(State::new("as it stands now", Kind::Idle, row.place));
            return out;
        }
        if quick {
            return out;
        }
        let Some((rf, spec)) = routine else { return out };
        let r = spec.resolve(&rf.values);
        let (_, _, home_at) = row.home.to_scale_rotation_translation();
        let home_xz = Vec2::new(home_at.x, home_at.z);
        let home_yaw = yaw_of_place(row.home);
        let slide = |out: &mut Vec<State>, what: &str, seat_xz: Vec2, yaw: f32, seat_dy: f32| {
            let Some(grid) = &self.grid else { return };
            let from = crate::roam::approach_point(grid, seat_xz, yaw);
            for u in [0.25f32, 0.5, 0.75] {
                let mut s = State::new(format!("{what}, {} % sat down", (u * 100.0) as i32), Kind::Transit, place_at(from.lerp(seat_xz, u), home_at.y, yaw));
                s.layer = Some(Layer { seat: u, seat_dy, hide_held: u < 0.5, ..Layer::default() });
                s.hide_held = u < 0.5;
                s.advisory = true;
                out.push(s);
            }
        };
        if pose.is_some() {
            slide(&mut out, "sitting down at its seat", home_xz, home_yaw, 0.0);
        }
        for (i, stop) in r.stops.iter().enumerate() {
            let Some(at) = stop.at else { continue };
            let place = place_at(at, home_at.y, stop.yaw);
            let name = |what: &str| format!("stop {i}: {what} at ({:.2}, {:.2})", at.x, at.y);
            match stop.kind {
                StopKind::Sit => {
                    if pose.is_none() {
                        continue;
                    }
                    let mut s = State::new(name("sit"), Kind::Stop, place);
                    s.layer = Some(Layer { seat: 1.0, seat_dy: stop.seat_dy, ..Layer::default() });
                    s.seated = true;
                    s.spot = Some(Spot { index: i, at, yaw: stop.yaw, y: home_at.y, sit: true, seat_dy: stop.seat_dy });
                    out.push(s);
                    slide(&mut out, &name("sit"), at, stop.yaw, stop.seat_dy);
                }
                StopKind::Social => {}
                kind => {
                    let what = format!("{kind:?}").to_lowercase();
                    let mut s = State::new(name(&what), Kind::Stop, place);
                    s.layer = Some(Layer { activity: Some(kind), activity_weight: 1.0, hide_held: true, ..Layer::default() });
                    s.hide_held = true;
                    s.spot = Some(Spot { index: i, at, yaw: stop.yaw, y: home_at.y, sit: false, seat_dy: 0.0 });
                    out.push(s.clone());
                    if kind == StopKind::Browse {
                        s.name = name("browse, reaching up");
                        if let Some(l) = &mut s.layer {
                            l.gesture = Some(Gesture::Reach);
                            l.gesture_weight = 1.0;
                            l.gesture_clock = 0.9;
                        }
                        out.push(s);
                    }
                }
            }
        }
        out
    }
}

/// Whether the body rests on something.
#[derive(Clone, Debug, Serialize)]
pub struct Support {
    pub ok: bool,
    /// From the lowest of the lower body to the nearest surface (0: touching).
    pub gap_mm: f32,
    /// What it rests on (or is nearest to).
    pub on: String,
    /// Seated: from the underside of the pelvis to the nearest surface.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub seat_gap_mm: Option<f32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub note: Option<String>,
    /// Seated on its own legs (kneeling, cross-legged): no seat under the
    /// pelvis is asked for.
    #[serde(skip)]
    pub on_own_legs: bool,
}

/// One state, measured.
#[derive(Clone, Debug, Serialize)]
pub struct StateReport {
    pub state: String,
    pub kind: Kind,
    /// Told only (the slide onto a seat): does not fail the check.
    pub advisory: bool,
    pub ok: bool,
    /// Body parts deeper in a prop part than allowed, deepest first.
    pub clips: Vec<Finding>,
    /// Body parts pressing into something within what is allowed.
    pub presses: usize,
    /// Hair, skirt…: deeper than allowed (told, not held against the pose).
    pub secondary: Vec<Finding>,
    pub support: Support,
    /// Deepest body clip beyond what is allowed (millimetres).
    pub worst_mm: f32,
}

#[derive(Clone, Debug, Serialize)]
pub struct RowReport {
    pub row: usize,
    pub model: String,
    /// The feature whose pose it wears, and whether it has a routine.
    pub pose: Option<String>,
    pub roams: bool,
    pub ok: bool,
    pub states: Vec<StateReport>,
}

#[derive(Clone, Debug, Serialize)]
pub struct Report {
    pub ok: bool,
    /// States measured and how long it took.
    pub checked: usize,
    pub ms: f64,
    /// One line per failure, worst first (the same failure in several
    /// states is one line naming them).
    pub summary: Vec<String>,
    /// Told only: the slide onto a seat, hair and skirts.
    pub advisory: Vec<String>,
    pub rows: Vec<RowReport>,
    /// What this check does not cover.
    pub not_checked: Vec<&'static str>,
}

const NOT_CHECKED: [&str; 5] = [
    "characters against each other and against themselves",
    "`model` parts, the scene file, open cloth (`throw`) and plants",
    "live tracking (a tracked body moves freely): use GET /api/window/clipping while it runs",
    "walking between stops (the routine walks around furniture on its own): use GET /api/window/clipping?frames=",
    "whether a hand actually holds what is attached to it",
];

/// The world box of a set of points, grown by `pad`.
fn bounds(points: &[Vec3], pad: f32) -> (Vec3, Vec3) {
    let lo = points.iter().fold(Vec3::splat(f32::MAX), |a, p| a.min(*p));
    let hi = points.iter().fold(Vec3::splat(f32::MIN), |a, p| a.max(*p));
    (lo - Vec3::splat(pad), hi + Vec3::splat(pad))
}

fn lower_body(bone: &str) -> bool {
    matches!(bone, "hips" | "leftUpperLeg" | "rightUpperLeg" | "leftLowerLeg" | "rightLowerLeg" | "leftFoot" | "rightFoot")
}

/// What a seated body sits on: the pelvis itself. (Not the thighs: with
/// them counted, a pelvis raised 20 cm passed as seated because the thighs
/// sloped down onto the cushion.)
fn pelvis(bone: &str) -> bool {
    bone == "hips"
}

fn shins(bone: &str) -> bool {
    matches!(bone, "leftLowerLeg" | "rightLowerLeg" | "leftFoot" | "rightFoot")
}

/// The primary points of the body parts `pick` accepts.
fn part_points(skin: &Skin, points: &[Vec3], pick: impl Fn(&'static str) -> bool) -> Vec<Vec3> {
    points
        .iter()
        .enumerate()
        .filter(|(i, _)| {
            let r = skin.region(*i);
            !r.secondary && pick(r.bone)
        })
        .map(|(_, p)| *p)
        .collect()
}

/// How far the body parts `pick` accepts are from resting on a solid from
/// above ([`clip_check::rest`]); every `stride`-th point is looked at.
fn rests<'a>(skin: &Skin, points: &[Vec3], solids: &[&'a Solid], reach: f32, stride: usize, pick: impl Fn(&'static str) -> bool) -> Option<(f32, &'a Solid)> {
    let all: Vec<Vec3> = part_points(skin, points, pick).into_iter().step_by(stride.max(1)).collect();
    clip_check::rest(&all, solids, reach)
}

/// Whether the posed body rests on something (see the module text).
/// Whether a feature pose takes the weight off the feet (sitting,
/// kneeling, lying): then the pelvis has to rest on something. Read from
/// the angles the pose sets, with the limits the measurement table tells
/// postures by (src/measure.rs): the thighs raised, the shins folded back
/// or the trunk laid down. A pose that sets none of these stands.
pub fn off_its_feet(o: &crate::feature::PoseOverride) -> bool {
    use crate::measure::{KNEELING_SHIN_DEG, LYING_TRUNK_DEG, SITTING_THIGH_DEG};
    use rig::HumanoidBone as B;
    let turn = |bone: B| o.bones.iter().find(|(b, _)| *b == bone).map_or(glam::Quat::IDENTITY, |(_, q)| *q);
    let hips = turn(B::Hips);
    let trunk = (hips * Vec3::Y).angle_between(Vec3::Y).to_degrees();
    let leg = |upper: B, lower: B| {
        let thigh = hips * turn(upper);
        ((thigh * Vec3::NEG_Y).angle_between(Vec3::NEG_Y).to_degrees(), (thigh * turn(lower) * Vec3::NEG_Y).angle_between(Vec3::NEG_Y).to_degrees())
    };
    let (left, right) = (leg(B::LeftUpperLeg, B::LeftLowerLeg), leg(B::RightUpperLeg, B::RightLowerLeg));
    trunk >= LYING_TRUNK_DEG || (left.0 + right.0) * 0.5 >= SITTING_THIGH_DEG || (left.1 + right.1) * 0.5 >= KNEELING_SHIN_DEG
}

/// Surfaces farther than `reach` metres below are not looked for (the gap
/// then reads as `reach`); every `stride`-th point is looked at.
pub fn support(skin: &Skin, points: &[Vec3], solids: &[&Solid], seated: bool, reach: f32, stride: usize) -> Support {
    let mm = |m: f32| (m * 10_000.0).round() / 10.0;
    let lowest = skin.lowest(points, 32, lower_body);
    if lowest.is_empty() {
        return Support { ok: true, gap_mm: 0.0, on: "nothing to measure".into(), seat_gap_mm: None, note: None, on_own_legs: false };
    }
    // The ground at y = 0 holds too (a scene without a floor part).
    let ground = lowest.iter().map(|p| p.y).fold(f32::MAX, f32::min).max(0.0);
    let (gap, on) = match rests(skin, points, solids, reach, stride, lower_body) {
        Some((d, s)) if d <= ground => (d, s.name()),
        _ => (ground, "the ground (y = 0)".to_string()),
    };
    let mut out = Support { ok: mm(gap) <= SUPPORT_MM, gap_mm: mm(gap), on, seat_gap_mm: None, note: None, on_own_legs: false };
    if seated {
        // Every point of the pelvis: its underside is a handful of them, and
        // a stride steps over those.
        let seat = rests(skin, points, solids, reach, 1, pelvis);
        let seat_gap = seat.map_or(reach, |c| c.0);
        out.seat_gap_mm = Some(mm(seat_gap));
        if mm(seat_gap) <= SUPPORT_MM {
            // It sits on something: the feet may hang.
            out.ok = true;
            if let Some((_, s)) = seat {
                out.on = s.name();
            }
        } else {
            // Kneeling, on its heels: the seat of the pants on its own
            // lower legs or feet (which then have to rest on something).
            let bottom = skin.lowest(points, 32, |bone| bone == "hips");
            let legs = part_points(skin, points, shins);
            let own = bottom.iter().flat_map(|u| legs.iter().map(move |l| l.distance_squared(*u))).fold(f32::MAX, f32::min).sqrt();
            if mm(own) <= SELF_SUPPORT_MM {
                out.on_own_legs = true;
                out.note = Some(if out.ok {
                    "the pelvis rests on the character's own legs".to_string()
                } else {
                    format!("the body floats {} mm above {} (it sits on its own legs, and they touch nothing)", out.gap_mm, out.on)
                });
            } else {
                out.ok = false;
                let what = seat.map_or("anything".to_string(), |c| c.1.name());
                out.note = Some(format!("the pelvis floats {} mm above {what}", mm(seat_gap)));
            }
        }
    }
    if !out.ok && out.note.is_none() {
        out.note = Some(format!("the body floats {} mm above {}", out.gap_mm, out.on));
    }
    out
}

/// A pose and knob values to measure instead of the scene's own (the pose
/// search tries many).
#[derive(Clone, Debug, Default)]
pub struct Trial {
    /// Replaces the pose spec of the row.
    pub spec: Option<PoseSpec>,
    /// Knob values of the pose's feature, over the scene's.
    pub values: Params,
}

/// How one state is measured.
#[derive(Clone, Copy, Debug)]
pub struct How {
    /// Frames the spring bones get to come to rest.
    pub steps: usize,
    /// Roughly (the pose search): depth on fewer points, contact looked
    /// for only close by.
    pub fast: bool,
    /// Also how far the feet and the forearms are from touching something.
    pub plant: bool,
}

/// The measuring of one scene: skins and solids looked up once.
pub struct Checker<'a> {
    scene: &'a mut Scene,
    cache: &'a mut Cache,
    /// Per prop group, per part: what names the part in the solid cache.
    keys: Vec<Vec<u64>>,
    /// Per prop group: its solids where the group is on screen.
    live: Vec<Vec<Arc<Vec<Solid>>>>,
    /// Keep the solids of the next state measured (for a scenario).
    capture: bool,
    captured: Vec<Arc<Vec<Solid>>>,
}

impl<'a> Checker<'a> {
    pub fn new(scene: &'a mut Scene, cache: &'a mut Cache) -> Checker<'a> {
        let keys: Vec<Vec<u64>> = scene
            .props
            .iter()
            .map(|p| p.parts.iter().map(|(i, part)| SolidCache::key(&p.feature, &p.prop.id, &p.group, *i, part)).collect())
            .collect();
        let live = scene
            .props
            .iter()
            .zip(&keys)
            .map(|(p, keys)| {
                // A prop held by a character that is away is put out of sight.
                if !p.matrix.is_finite() || p.matrix.w_axis.y < -500.0 {
                    return Vec::new();
                }
                p.parts.iter().zip(keys).map(|((i, part), key)| cache.solids.get_keyed(*key, &p.feature, &p.prop.id, &p.group, *i, part, p.matrix)).collect()
            })
            .collect();
        Checker { scene, cache, keys, live, capture: false, captured: Vec::new() }
    }

    pub fn scene(&self) -> &Scene {
        self.scene
    }

    /// The frame on screen: every character as it is posed right now.
    pub fn live(&mut self) -> Result<Vec<(usize, String, usize, Vec<Finding>)>, String> {
        let mut out = Vec::new();
        for i in 0..self.scene.rows.len() {
            let skin = self.cache.skin(&self.scene.rows[i])?;
            let row = &self.scene.rows[i];
            let points = skin.posed(&row.palette);
            let (lo, hi) = bounds(&points, 0.02);
            let solids: Vec<&Solid> = self.live.iter().flatten().flat_map(|a| a.iter()).filter(|s| !(hi.cmplt(s.lo).any() || lo.cmpgt(s.hi).any())).collect();
            out.push((row.row, row.model.clone(), points.len(), clip_check::measure(&skin, &points, &solids, false)));
        }
        Ok(out)
    }

    /// Put row index `i`'s probe into `state` and measure it. `trial`
    /// replaces the pose or knob values (the pose search).
    pub fn measure_state(&mut self, i: usize, state: &State, trial: Option<&Trial>, how: How) -> Result<Measured, String> {
        let (steps, fast) = (how.steps, how.fast);
        let skin = self.cache.skin(&self.scene.rows[i])?;
        let row_index = self.scene.rows[i].row;
        // The pose, with the state's knob and the trial on top.
        let pose_feature = self.scene.pose_feature(row_index).map(|f| f.feature.id.clone());
        let values_of = |scene: &Scene, feature: &str| -> Params {
            let mut values = scene.features.iter().find(|f| f.feature.id == feature).map(|f| f.values.clone()).unwrap_or_default();
            if let Some(t) = trial.filter(|_| pose_feature.as_deref() == Some(feature)) {
                values.extend(t.values.iter().map(|(k, v)| (k.clone(), *v)));
            }
            if let Some((f, key, v)) = &state.knob
                && f == feature
            {
                values.insert(key.clone(), *v);
            }
            values
        };
        let mut o = match (&pose_feature, trial.and_then(|t| t.spec.as_ref())) {
            (Some(id), Some(spec)) => {
                let lone = Feature { id: id.clone(), title: String::new(), request: String::new(), icon: String::new(), params: Vec::new(), props: Vec::new(), poses: vec![spec.clone()], routines: Vec::new() };
                lone.pose_for(row_index, &values_of(self.scene, id))
            }
            (Some(id), None) => {
                let values = values_of(self.scene, id);
                self.scene.pose_feature(row_index).and_then(|f| f.feature.pose_for(row_index, &values))
            }
            _ => None,
        };
        if let Some(o) = &mut o {
            o.loop_weight = state.loop_weight;
        }
        let anchored = self.scene.routine(row_index).is_some_and(|(_, r)| r.anchor_props);
        let carried: Vec<String> = self.scene.routine(row_index).map(|(_, r)| r.carry.clone()).unwrap_or_default();
        let row = &mut self.scene.rows[i];
        row.probe.pose_override = o;
        row.probe.roam = state.layer.clone();
        let root = state.place * row.root;
        let palette = row.probe.pose_probe(&row.motion, state.sway, steps, &row.layout, root).to_vec();
        let points = skin.posed(&palette);
        let (lo, hi) = bounds(&points, 0.32);

        // Props that go with this character (or with the state's knob) are
        // placed again from the probe; the rest stay where they are on screen.
        let row = &self.scene.rows[i];
        let body_turn = row.probe.body_turn();
        let mut moved: Vec<Arc<Vec<Solid>>> = Vec::new();
        let mut keep: Vec<bool> = vec![true; self.scene.props.len()];
        for (k, p) in self.scene.props.iter().enumerate() {
            let own = p.prop.attach.row() == Some(row_index);
            let follows = p.prop.follow.iter().any(|f| f.group == p.group && f.row == row_index);
            let knobbed = state.knob.as_ref().is_some_and(|(f, key, _)| *f == p.feature && prop_keys(&p.prop).contains(key));
            let tried = trial.is_some_and(|t| !t.values.is_empty()) && pose_feature.as_deref() == Some(p.feature.as_str()) && (own || follows);
            if !(own || follows || knobbed || tried) {
                continue;
            }
            keep[k] = false;
            let row_place = match p.prop.attach {
                Attach::World => None,
                Attach::Character { row: r } if r == row_index => Some(if anchored { row.home } else { state.place }),
                Attach::Bone { row: r, bone } if r == row_index => {
                    if state.hide_held && !carried.iter().any(|id| *id == p.prop.id) {
                        continue;
                    }
                    match row.probe.bone_frame_under(bone.0, row.root, state.place) {
                        Some(frame) => Some(frame),
                        None => continue,
                    }
                }
                // Another character's prop moved by a knob: where it is on
                // screen is the best there is.
                _ => {
                    keep[k] = true;
                    continue;
                }
            };
            let values = values_of(self.scene, &p.feature);
            let matrix = crate::feature::group_matrix(&p.prop, &p.group, &values, row_place, |f| {
                (f.row == row_index).then_some(match f.source {
                    FollowSource::Body => body_turn.unwrap_or(0.0),
                    FollowSource::Sway => state.sway,
                })
            });
            for ((index, part), key) in p.parts.iter().zip(&self.keys[k]) {
                moved.push(self.cache.solids.get_keyed(*key, &p.feature, &p.prop.id, &p.group, *index, part, matrix));
            }
        }
        if self.capture {
            self.captured = self.live.iter().zip(&keep).filter(|(_, keep)| **keep).flat_map(|(list, _)| list.iter()).chain(moved.iter()).cloned().collect();
        }
        let near = |s: &&Solid| !(hi.cmplt(s.lo).any() || lo.cmpgt(s.hi).any());
        let solids: Vec<&Solid> = self
            .live
            .iter()
            .zip(&keep)
            .filter(|(_, keep)| **keep)
            .flat_map(|(list, _)| list.iter())
            .chain(moved.iter())
            .flat_map(|a| a.iter())
            .filter(near)
            .collect();
        let findings = clip_check::measure(&skin, &points, &solids, fast);
        let reach = if fast { 0.08 } else { 0.3 };
        let support = support(&skin, &points, &solids, state.seated, reach, if fast { 5 } else { 1 });
        // The feet and the forearms: how far from touching something that
        // is not in the character's own hands.
        let mut plant = [f32::MAX; 4];
        if how.plant {
            let held: Vec<(&str, &str)> = self
                .scene
                .props
                .iter()
                .filter(|p| matches!(p.prop.attach, Attach::Bone { row: r, .. } if r == row_index))
                .map(|p| (p.feature.as_str(), p.prop.id.as_str()))
                .collect();
            let others: Vec<&Solid> = solids.iter().copied().filter(|s| !held.contains(&(s.feature.as_str(), s.prop.as_str()))).collect();
            for (slot, group) in PLANT_GROUPS.iter().enumerate() {
                let low = skin.lowest(&points, 16, |bone| group.contains(&bone));
                if low.is_empty() {
                    continue;
                }
                let touch = clip_check::rest(&low, &others, PLANT_REACH).map_or(PLANT_REACH, |c| c.0);
                // The feet stand on the ground too.
                let ground = if slot < 2 { low.iter().map(|p| p.y).fold(f32::MAX, f32::min).max(0.0) } else { f32::MAX };
                plant[slot] = touch.min(ground);
            }
        }
        Ok(Measured { findings, support, points: points.len(), plant })
    }

    /// Every state of every character (of `only`, when given).
    pub fn check(&mut self, only: Option<&[usize]>, quick: bool) -> Result<Report, String> {
        let started = std::time::Instant::now();
        let how = How { steps: if quick { SETTLE_STEPS_QUICK } else { SETTLE_STEPS }, fast: false, plant: false };
        let mut rows = Vec::new();
        let mut checked = 0;
        for i in 0..self.scene.rows.len() {
            let row = &self.scene.rows[i];
            if only.is_some_and(|rows| !rows.contains(&row.row)) {
                continue;
            }
            let states = self.scene.states(row, quick);
            let mut reports = Vec::new();
            for state in &states {
                let m = self.measure_state(i, state, None, how)?;
                checked += 1;
                reports.push(m.report(state));
            }
            let row = &self.scene.rows[i];
            rows.push(RowReport {
                row: row.row,
                model: row.model.clone(),
                pose: self.scene.pose_feature(row.row).map(|f| f.feature.id.clone()),
                roams: self.scene.routine(row.row).is_some(),
                ok: reports.iter().all(|s| s.ok || s.advisory),
                states: reports,
            });
        }
        let (summary, advisory) = summarise(&rows);
        Ok(Report { ok: rows.iter().all(|r| r.ok), checked, ms: started.elapsed().as_secs_f64() * 1000.0, summary, advisory, rows, not_checked: NOT_CHECKED.to_vec() })
    }
}

/// The body parts that stand or lean on things: left foot, right foot,
/// left forearm and hand, right forearm and hand.
const PLANT_GROUPS: [&[&str]; 4] = [&["leftFoot"], &["rightFoot"], &["leftLowerArm", "leftHand"], &["rightLowerArm", "rightHand"]];
const PLANT_NAMES: [&str; 4] = ["left foot", "right foot", "left forearm", "right forearm"];
/// Farther than this from anything counts as this far (metres).
const PLANT_REACH: f32 = 0.08;
/// A foot or forearm this close to something is planted on it (metres).
const PLANTED: f32 = 0.02;

/// A scenario to pose by hand in another program (Blender): the character
/// as it is in one state of its motion, with the prop parts around it.
pub struct Scenario {
    /// One binary glTF: the character's own file with its nodes posed (a
    /// node `yugodo_character` above them puts it where it stands) and one
    /// mesh node per prop part within reach (`prop <feature>/<prop> #part`).
    pub glb: Vec<u8>,
    /// What the analysis of a hand-made pose needs: the pose as authored,
    /// where the character stands, the skeleton's rest and its humanoid
    /// bones, and what the check finds wrong in this state.
    pub meta: serde_json::Value,
}

impl<'a> Checker<'a> {
    /// The scenario of row index `i` in `state` (see [`Scenario`]).
    pub fn scenario(&mut self, i: usize, state: &State) -> Result<Scenario, String> {
        self.capture = true;
        let measured = self.measure_state(i, state, None, How { steps: SETTLE_STEPS, fast: false, plant: false });
        self.capture = false;
        let report = measured?.report(state);
        let solids = std::mem::take(&mut self.captured);
        let row = &self.scene.rows[i];
        let rig = row.probe.rig();
        let skeleton = rig.skeleton();
        // Every node's local transform as the probe has it now.
        let world = rig.world();
        let locals: Vec<(Vec3, glam::Quat, Vec3)> = (0..world.len())
            .map(|n| {
                let parent = skeleton.nodes.get(n).and_then(|x| x.parent).and_then(|p| world.get(p)).copied().unwrap_or(Mat4::IDENTITY);
                let (s, r, t) = (parent.inverse() * world[n]).to_scale_rotation_translation();
                (t, r, s)
            })
            .collect();
        // Prop parts within reach of the body.
        let skin = self.cache.skin(row)?;
        let points = skin.posed(&row.probe.palette().to_vec());
        let (lo, hi) = bounds(&points, 0.6);
        let near: Vec<&Solid> = solids.iter().flat_map(|a| a.iter()).filter(|s| !(hi.cmplt(s.lo).any() || lo.cmpgt(s.hi).any())).collect();
        // What the character holds (`attach: bone`) hangs from that bone in
        // the file too, so it goes along when the arm is posed by hand: the
        // bone's node, and the way from the world into that node's space.
        let root = state.place * row.root;
        let hands: Vec<(&str, &str, usize, Mat4)> = self
            .scene
            .props
            .iter()
            .filter_map(|p| match p.prop.attach {
                Attach::Bone { row: r, bone } if r == row.row => {
                    let node = rig.bone_map().get(bone.0)?;
                    Some((p.feature.as_str(), p.prop.id.as_str(), node, (root * *world.get(node)?).inverse()))
                }
                _ => None,
            })
            .collect();
        let placed: Vec<(&Solid, Option<(usize, Mat4)>)> = near
            .iter()
            .map(|s| (*s, hands.iter().find(|h| h.0 == s.feature && h.1 == s.prop).map(|h| (h.2, h.3))))
            .collect();
        let glb = posed_glb(&row.data, &locals, root, &placed)?;
        let rest = skeleton.rest_world();
        let pose_feature = self.scene.pose_feature(row.row);
        let bones: serde_json::Map<String, serde_json::Value> = rig
            .bone_map()
            .iter()
            .filter_map(|(bone, node)| Some((bone.name().to_string(), serde_json::json!(skeleton.nodes.get(node)?.name))))
            .collect();
        let rest_json: serde_json::Map<String, serde_json::Value> = skeleton
            .nodes
            .iter()
            .zip(&rest)
            .filter(|(n, _)| !n.name.is_empty())
            .map(|(n, m)| {
                let (_, r, t) = m.to_scale_rotation_translation();
                (n.name.clone(), serde_json::json!({ "position": t.to_array(), "rotation": r.to_array(), "parent": n.parent.and_then(|p| skeleton.nodes.get(p)).map(|p| p.name.clone()) }))
            })
            .collect();
        let meta = serde_json::json!({
            "row": row.row,
            "model": row.model,
            "state": state.name,
            "feature": pose_feature.map(|f| f.feature.id.clone()),
            "pose": pose_feature.and_then(|f| f.feature.poses.iter().find(|p| p.row == row.row)).and_then(|p| serde_json::to_value(p).ok()),
            "knobs": pose_feature.map(|f| f.values.clone()),
            "loop_weight": state.loop_weight,
            // Column-major 4x4: where the character stands; the model's own
            // root turn (VRM 0.x faces -Z in its file).
            "place": state.place.to_cols_array(),
            "root": row.root.to_cols_array(),
            "facing": if rig.facing() == rig::Facing::MinusZ { "-Z" } else { "+Z" },
            "humanoid": bones,
            "rest": rest_json,
            // Every named node as posed in this state (model space).
            "posed": skeleton.nodes.iter().zip(world).filter(|(n, _)| !n.name.is_empty()).map(|(n, m)| {
                let (_, r, t) = m.to_scale_rotation_translation();
                (n.name.clone(), serde_json::json!({ "position": t.to_array(), "rotation": r.to_array() }))
            }).collect::<serde_json::Map<String, serde_json::Value>>(),
            "props": near.iter().map(|s| serde_json::json!({ "name": s.name(), "soft": s.soft })).collect::<Vec<_>>(),
            "check": serde_json::to_value(&report).unwrap_or(serde_json::Value::Null),
        });
        Ok(Scenario { glb, meta })
    }
}

/// The model file `data` with its nodes set to `locals` (translation,
/// rotation, scale per node), one node above its scene roots carrying
/// `place`, and `solids` appended as plain triangle meshes: in the world,
/// or (a held prop) under a node of the file, given that node and the
/// matrix from the world into its space.
fn posed_glb(data: &[u8], locals: &[(Vec3, glam::Quat, Vec3)], place: Mat4, solids: &[(&Solid, Option<(usize, Mat4)>)]) -> Result<Vec<u8>, String> {
    use serde_json::json;
    let (mut doc, bin) = rig::glb::split(data)?;
    let mut bin: Vec<u8> = bin.map(<[u8]>::to_vec).unwrap_or_default();
    let push = |doc: &mut serde_json::Value, key: &str, value: serde_json::Value| -> Result<usize, String> {
        if doc.get(key).is_none() {
            doc[key] = json!([]);
        }
        let list = doc[key].as_array_mut().ok_or_else(|| format!("{key} is not a list"))?;
        list.push(value);
        Ok(list.len() - 1)
    };
    for (i, node) in doc["nodes"].as_array_mut().ok_or("the file has no nodes")?.iter_mut().enumerate() {
        let (Some((t, r, s)), Some(o)) = (locals.get(i), node.as_object_mut()) else { continue };
        o.remove("matrix");
        o.insert("translation".into(), json!(t.to_array()));
        o.insert("rotation".into(), json!(r.normalize().to_array()));
        o.insert("scale".into(), json!(s.to_array()));
    }
    let scene = doc["scene"].as_u64().unwrap_or(0) as usize;
    let roots = doc["scenes"][scene]["nodes"].clone();
    let character = push(&mut doc, "nodes", json!({ "name": "yugodo_character", "children": roots, "matrix": place.to_cols_array() }))?;
    let mut scene_nodes = vec![json!(character)];
    // One material per softness, so cushions read apart from frames.
    let soft = push(&mut doc, "materials", json!({ "name": "yugodo_soft", "pbrMetallicRoughness": { "baseColorFactor": [0.55, 0.62, 0.78, 1.0], "metallicFactor": 0.0, "roughnessFactor": 0.9 } }))?;
    let hard = push(&mut doc, "materials", json!({ "name": "yugodo_hard", "pbrMetallicRoughness": { "baseColorFactor": [0.62, 0.5, 0.4, 1.0], "metallicFactor": 0.0, "roughnessFactor": 0.7 } }))?;
    let in_hand = push(&mut doc, "materials", json!({ "name": "yugodo_held", "pbrMetallicRoughness": { "baseColorFactor": [0.45, 0.72, 0.5, 1.0], "metallicFactor": 0.0, "roughnessFactor": 0.8 } }))?;
    for (s, held) in solids {
        while bin.len() % 4 != 0 {
            bin.push(0);
        }
        let offset = bin.len();
        let (mut lo, mut hi) = (Vec3::splat(f32::MAX), Vec3::splat(f32::MIN));
        for v in s.triangles().iter().flatten() {
            let v = held.map_or(*v, |(_, to_node)| to_node.transform_point3(*v));
            (lo, hi) = (lo.min(v), hi.max(v));
            for c in v.to_array() {
                bin.extend_from_slice(&c.to_le_bytes());
            }
        }
        let count = s.triangles().len() * 3;
        let view = push(&mut doc, "bufferViews", json!({ "buffer": 0, "byteOffset": offset, "byteLength": count * 12, "target": 34962 }))?;
        let accessor = push(&mut doc, "accessors", json!({ "bufferView": view, "componentType": 5126, "count": count, "type": "VEC3", "min": lo.to_array(), "max": hi.to_array() }))?;
        let name = format!("{} {}{}", if held.is_some() { "held" } else { "prop" }, s.name(), if s.soft { " (soft)" } else { "" });
        let material = if held.is_some() { in_hand } else if s.soft { soft } else { hard };
        let mesh = push(&mut doc, "meshes", json!({ "name": name, "primitives": [{ "attributes": { "POSITION": accessor }, "mode": 4, "material": material }] }))?;
        let node = push(&mut doc, "nodes", json!({ "name": name, "mesh": mesh }))?;
        match held {
            // Under the bone that holds it.
            Some((bone, _)) => {
                let parent = doc["nodes"].get_mut(*bone).and_then(|n| n.as_object_mut()).ok_or("a held prop's bone is not a node of the file")?;
                match parent.get_mut("children").and_then(|c| c.as_array_mut()) {
                    Some(children) => children.push(json!(node)),
                    None => {
                        parent.insert("children".into(), json!([node]));
                    }
                }
            }
            None => scene_nodes.push(json!(node)),
        }
    }
    doc["scenes"][scene]["nodes"] = json!(scene_nodes);
    if doc.get("buffers").and_then(|b| b.get(0)).is_none() {
        doc["buffers"] = json!([{}]);
    }
    doc["buffers"][0]["byteLength"] = json!(bin.len());
    // Pack: header, JSON chunk (padded with spaces), BIN chunk (zeros).
    let mut text = serde_json::to_vec(&doc).map_err(|e| e.to_string())?;
    while text.len() % 4 != 0 {
        text.push(b' ');
    }
    while bin.len() % 4 != 0 {
        bin.push(0);
    }
    let total = 12 + 8 + text.len() + 8 + bin.len();
    let mut out = Vec::with_capacity(total);
    out.extend_from_slice(b"glTF");
    out.extend_from_slice(&2u32.to_le_bytes());
    out.extend_from_slice(&(total as u32).to_le_bytes());
    out.extend_from_slice(&(text.len() as u32).to_le_bytes());
    out.extend_from_slice(&0x4E4F_534Au32.to_le_bytes());
    out.extend_from_slice(&text);
    out.extend_from_slice(&(bin.len() as u32).to_le_bytes());
    out.extend_from_slice(&0x004E_4942u32.to_le_bytes());
    out.extend_from_slice(&bin);
    Ok(out)
}

/// One state as measured.
pub struct Measured {
    pub findings: Vec<Finding>,
    pub support: Support,
    pub points: usize,
    /// [`PLANT_GROUPS`]: metres from touching something (`f32::MAX`: not
    /// measured).
    pub plant: [f32; 4],
}

impl StateReport {
    /// The seat state itself (not its loop or sway).
    fn loop_free(&self) -> bool {
        self.state == "seat"
    }
}

impl Measured {
    /// Millimetres of clipping beyond what is allowed, all body parts.
    pub fn excess_mm(&self) -> f32 {
        self.findings.iter().filter(|f| !f.secondary).map(Finding::excess_mm).sum()
    }

    pub fn report(&self, state: &State) -> StateReport {
        let clips: Vec<Finding> = self.findings.iter().filter(|f| f.clips && !f.secondary).cloned().collect();
        let secondary: Vec<Finding> = self.findings.iter().filter(|f| f.clips && f.secondary).cloned().collect();
        StateReport {
            state: state.name.clone(),
            kind: state.kind,
            advisory: state.advisory,
            ok: clips.is_empty() && self.support.ok,
            presses: self.findings.iter().filter(|f| !f.clips && !f.secondary).count(),
            worst_mm: clips.iter().map(Finding::excess_mm).fold(0.0, f32::max),
            clips,
            secondary,
            support: self.support.clone(),
        }
    }
}

/// The report in lines of text, worst first. The pose's own states (seat,
/// loop, sway): one line per prop part, naming the body parts in it. A knob
/// end, a stop: one line each. And the lines told only: the slide onto a
/// seat, hair and cloth.
fn summarise(rows: &[RowReport]) -> (Vec<String>, Vec<String>) {
    struct InPart {
        deepest: Finding,
        parts: Vec<(&'static str, f32)>,
        states: Vec<String>,
    }
    let mut summary: Vec<(f32, String)> = Vec::new();
    let mut advisory: Vec<(f32, String)> = Vec::new();
    for r in rows {
        let mut in_part: BTreeMap<String, InPart> = BTreeMap::new();
        let mut floats: BTreeMap<String, (f32, Vec<String>)> = BTreeMap::new();
        let (mut slide, mut slide_states, mut cloth, mut cloth_count) = (None::<Finding>, 0, None::<Finding>, 0);
        let deeper = |best: &mut Option<Finding>, f: &Finding| {
            if best.as_ref().is_none_or(|b| f.depth_mm > b.depth_mm) {
                *best = Some(f.clone());
            }
        };
        // What the pose itself fails at its seat: a knob's end is told only
        // for what it adds (another body part or prop part, or 5 mm deeper).
        let base: Vec<&Finding> = r.states.iter().filter(|s| s.kind == Kind::Seat && s.loop_free()).flat_map(|s| s.clips.iter()).collect();
        let base_floats = r.states.iter().any(|s| s.kind == Kind::Seat && !s.support.ok);
        let adds = |f: &Finding| !base.iter().any(|b| b.region == f.region && b.feature == f.feature && b.prop == f.prop && b.part_label == f.part_label && f.depth_mm <= b.depth_mm + 5.0);
        for s in &r.states {
            for f in &s.secondary {
                deeper(&mut cloth, f);
                cloth_count += 1;
            }
            if s.advisory {
                slide_states += usize::from(!s.ok);
                s.clips.iter().for_each(|f| deeper(&mut slide, f));
                continue;
            }
            if matches!(s.kind, Kind::Seat | Kind::Idle) {
                for f in &s.clips {
                    let e = in_part.entry(format!("{}/{} {}", f.feature, f.prop, f.part_label)).or_insert_with(|| InPart { deepest: f.clone(), parts: Vec::new(), states: Vec::new() });
                    if f.depth_mm > e.deepest.depth_mm {
                        e.deepest = f.clone();
                    }
                    match e.parts.iter_mut().find(|p| p.0 == f.region) {
                        Some(p) => p.1 = p.1.max(f.depth_mm),
                        None => e.parts.push((f.region, f.depth_mm)),
                    }
                    if !e.states.contains(&s.state) {
                        e.states.push(s.state.clone());
                    }
                }
            } else {
                let own: Vec<&Finding> = s.clips.iter().filter(|f| s.kind != Kind::Knob || adds(f)).collect();
                if let Some(worst) = own.first() {
                    summary.push((worst.depth_mm, format!("row {} [{}]: {} body part(s) clip; the deepest: {}", r.row, s.state, own.len(), worst.line())));
                }
            }
            if !s.support.ok && !(s.kind == Kind::Knob && base_floats) {
                let gap = s.support.seat_gap_mm.filter(|_| !s.support.on_own_legs).unwrap_or(s.support.gap_mm);
                // The same floating in several states is one line.
                let e = floats.entry(s.support.note.clone().unwrap_or_default()).or_insert((gap, Vec::new()));
                e.0 = e.0.max(gap);
                e.1.push(s.state.clone());
            }
        }
        for (note, (gap, states)) in floats {
            summary.push((gap, format!("row {} [{}]: {note}", r.row, states.join(", "))));
        }
        for (part, mut e) in in_part {
            e.parts.sort_by(|a, b| b.1.total_cmp(&a.1));
            let mut names: Vec<String> = e.parts.iter().take(5).map(|(name, mm)| format!("{name} {mm} mm")).collect();
            if e.parts.len() > 5 {
                names.push(format!("{} more", e.parts.len() - 5));
            }
            let f = &e.deepest;
            summary.push((
                f.depth_mm,
                format!(
                    "row {} [{}]: {} inside {part} ({}, {} mm allowed); out {} {:?}, {} mm that way",
                    r.row,
                    e.states.join(", "),
                    names.join(", "),
                    f.kind,
                    f.allowed_mm,
                    clip_check::way_words(f.out),
                    f.out,
                    f.exit_mm
                ),
            ));
        }
        if let Some(f) = slide {
            advisory.push((f.depth_mm, format!("row {}: sitting down / standing up clips in {slide_states} of its in-between poses (the engine's own slide, not the pose); the deepest: {}", r.row, f.line())));
        }
        if let Some(f) = cloth {
            advisory.push((f.depth_mm, format!("row {}: hair / cloth / accessories are inside props in {cloth_count} place(s) (no pose of the skeleton moves them: a collider, a node pose, or another seat); the deepest: {}", r.row, f.line())));
        }
    }
    summary.sort_by(|a, b| b.0.total_cmp(&a.0));
    advisory.sort_by(|a, b| b.0.total_cmp(&a.0));
    (summary.into_iter().map(|l| l.1).collect(), advisory.into_iter().map(|l| l.1).collect())
}

// ---------------------------------------------------------------------------
// The pose search: only the character moves.
//
// When a seated pose fails the check, an animator does not push the sofa
// away: the hips go where the seat is, then the thighs, the shins and the
// feet follow, then the arms. The search does the same with the numbers a
// feature pack's pose already has (its hips position, or the knob that
// sets it, and the Euler angles of the bones it poses), from the hips
// outward, and keeps a change only when the measurement says it is better:
//
//   cost = millimetres of clipping beyond what is allowed
//        + millimetres the body floats (support)
//        + millimetres a foot or forearm that was planted has come off
//        + a little for every millimetre / degree away from the authored pose
//
// so it changes as little as it can and never trades clipping for floating.
//
// From the user's demonstration (2026-12-02, `tools/motion-demo`, the legs
// of a seated character through the cushion in front): the hips moved 4 cm,
// both thighs went up 19 degrees and both knees bent 23 degrees more,
// together, and the feet were let off the floor (short legs on a sofa: they
// ended 7 cm above it, the thighs level on the cushion). So:
//
// * legs are turned at their joints, left and right together, before the
//   body is slid about. The moves a hand makes are the search's first
//   controls: the knees up or down with the shins keeping their direction
//   (thighs and knees by the same angle, opposite ways), the knees bent
//   with the soles keeping their angle (knees and ankles likewise), the
//   thighs spread or turned (mirrored);
// * only what has no joint of its own to get out (pelvis, trunk) pushes
//   the hips: a thigh in a seat is a thigh at the wrong angle;
// * sliding the hips sideways or forward a few centimetres is an
//   adjustment; past 5 cm it costs twelve times as much (the search used
//   to push the character 12-30 cm aside before it touched a leg);
// * a leg is pitched (lifted, bent) before it is spread or twisted, and
//   the soles keep the angle they had;
// * of the moves that help, the one that gains the most for what it costs
//   is made first, so one foot in a cushion is one joint turned;
// * a seated body is held up by its seat: a foot that stood on the floor
//   may hang (it costs little), while the pelvis itself has to stay on the
//   seat (thighs sloping down onto the cushion do not count as sitting).

/// The search keeps this much inside the limits (millimetres), and so do
/// the ends of a knob's range: the idle sway moves the same pose up to
/// 2 mm between one check and the next, and the result is rounded to the
/// millimetre (a knob's coarser step is taken only when it keeps this).
const MARGIN_MM: f32 = 3.0;
/// What moving the hips a metre costs, and turning a bone a degree
/// (millimetre-equivalents of clipping). All provisional, from the one
/// demonstration there is: 44 mm of hips and 92 degrees over four leg
/// joints (both thighs up, both knees bent) were chosen over sliding the
/// body 141 mm, and the same 44 mm over spreading one thigh some 20 degrees
/// to get its calf out of the cushion's front (what the search did next).
const HIPS_COST: f32 = 250.0;
const TURN_COST: f32 = 0.25;
/// Up to this far from where the pose has them (metres, each axis) moving
/// the hips is an adjustment (the demonstration: 37 mm forward, 24 mm
/// aside); every metre past it costs [`HIPS_FAR`] times as much: that is
/// another spot on the seat.
const HIPS_NEAR: f32 = 0.05;
const HIPS_FAR: f32 = 12.0;
/// Spreading or twisting a leg (its Y and Z angles) costs this many times
/// pitching it: knees apart or a foot turned out is a change of look, not
/// a way round a cushion.
const TWIST_FACTOR: f32 = 4.0;
/// How far the search moves the hips from where the pose has them (metres,
/// each way). Farther is another place to sit: that is for whoever designs
/// the pose to decide, not for a search to slide into.
const HIPS_REACH: f32 = 0.15;
/// What a millimetre costs that a planted foot or forearm has come off
/// what it rested on (millimetre-equivalents of clipping), and what it
/// costs for a foot when the pelvis sits on a seat: the seat carries the
/// body, the foot may hang (provisional; the demonstration left both feet
/// 7 cm off the floor rather than keep the thighs in the cushion).
const PLANT_COST: f32 = 0.7;
const HANG_COST: f32 = 0.15;
/// Turning the pelvis or the spine a degree costs this many times a limb's
/// degree: it carries the head and both arms along, a change of posture
/// (provisional: a degree there moves the head about a centimetre).
const TRUNK_FACTOR: f32 = 4.0;
/// What a degree costs that a sole is turned away from the angle the
/// authored pose has it at (pelvis + thigh + knee + ankle pitch). From the
/// demonstration: the thighs went up 18.8 degrees, the knees bent 23.0
/// more and the ankles gave 3.7 back - the soles ended 0.5 degrees from
/// where they were. Provisional.
const SOLE_COST: f32 = 1.0;
/// What any move costs at least when the search weighs one against
/// another (so a move that happens to cost nothing is not taken for an
/// infinitely good one).
const MOVE_COST: f32 = 0.5;

/// What the search may change.
#[derive(Clone, Debug, PartialEq)]
enum Slot {
    /// A number of the pose's `hips` (axis).
    Hips(usize),
    /// A knob of the pose's feature that sets a `hips` axis.
    Knob(String),
    /// An Euler angle (degrees) of a bone of the pose: name, axis.
    Bone(String, usize),
    /// The same in the loop's pose B.
    LoopBone(String, usize),
    /// Angles of the pose turned together, one move of a hand on both legs:
    /// bone, axis, and how many degrees it turns per degree of the move.
    /// (The search keeps how far the move has gone; each bone's own angle
    /// is in the pose and is counted there.)
    Group(Vec<(String, usize, f32)>),
}

/// Go `by` degrees further along a [`Slot::Group`] move.
fn turn_group(parts: &[(String, usize, f32)], spec: &mut PoseSpec, by: f32) {
    for (name, axis, factor) in parts {
        if let Some(Num::Value(now)) = spec.bones.get_mut(name).and_then(|e| e.get_mut(*axis)) {
            *now += by * factor;
        }
    }
}

/// A knee does not bend backwards: one that the authored pose bends
/// forwards (or leaves straight) stays that way in `spec`.
fn knees_hold(authored: &PoseSpec, spec: &PoseSpec) -> bool {
    ["leftLowerLeg", "rightLowerLeg"].iter().all(|name| match (authored.bones.get(*name).map(|e| &e[0]), spec.bones.get(*name).map(|e| &e[0])) {
        (Some(Num::Value(was)), Some(Num::Value(now))) => *was < 0.0 || *now >= -0.01,
        _ => true,
    })
}

struct Control {
    slot: Slot,
    /// Moves the hips along this axis of the character (x left, y up, z
    /// forward).
    axis: Option<usize>,
    /// The bone it turns (none: the whole body moves), and its twin when
    /// it turns a pair.
    bone: Option<rig::HumanoidBone>,
    twin: Option<rig::HumanoidBone>,
    start: f32,
    lo: f32,
    hi: f32,
    step: f32,
    min_step: f32,
    /// Cost of one unit away from the authored value (millimetre-equivalents).
    unit_cost: f32,
}

fn slot_get(slot: &Slot, spec: &PoseSpec, values: &Params) -> Option<f32> {
    let value = |n: &Num| match n {
        Num::Value(v) => Some(*v),
        Num::Param(_) => None,
    };
    match slot {
        Slot::Hips(axis) => value(spec.hips.as_ref()?.get(*axis)?),
        Slot::Knob(key) => values.get(key).copied(),
        Slot::Bone(name, axis) => value(spec.bones.get(name)?.get(*axis)?),
        Slot::LoopBone(name, axis) => value(spec.pose_loop.as_ref()?.bones.get(name)?.get(*axis)?),
        // Not a number of the pose: the search keeps it.
        Slot::Group(_) => None,
    }
}

fn slot_set(slot: &Slot, spec: &mut PoseSpec, values: &mut Params, v: f32) {
    match slot {
        Slot::Hips(axis) => {
            if let Some(n) = spec.hips.as_mut().and_then(|h| h.get_mut(*axis)) {
                *n = Num::Value(v);
            }
        }
        Slot::Knob(key) => {
            values.insert(key.clone(), v);
        }
        Slot::Bone(name, axis) => {
            if let Some(n) = spec.bones.get_mut(name).and_then(|e| e.get_mut(*axis)) {
                *n = Num::Value(v);
            }
        }
        Slot::LoopBone(name, axis) => {
            if let Some(n) = spec.pose_loop.as_mut().and_then(|l| l.bones.get_mut(name)).and_then(|e| e.get_mut(*axis)) {
                *n = Num::Value(v);
            }
        }
        // Turned with `turn_group`, by how much more.
        Slot::Group(_) => {}
    }
}

/// What the search may change in `spec`, in the order it tries them: the
/// legs as a hand moves them, the hips up or down, each bone on its own,
/// and last the hips sideways and forward. `range` gives a knob's lowest
/// and highest value.
fn controls(spec: &PoseSpec, values: &Params, range: impl Fn(&str) -> Option<(f32, f32)>) -> Vec<Control> {
    use rig::HumanoidBone as B;
    let mut out: Vec<Control> = Vec::new();
    // Where the hips are (at most `HIPS_REACH` from where the pose has
    // them, a knob like a plain number: how high a body sits is set by the
    // body and the seat, so a knob's range that was right for one
    // character is not for the next; the range goes with the value,
    // `range_with`): placed in the list further down.
    let mut hips: Vec<Control> = Vec::new();
    for (axis, n) in spec.hips.iter().flatten().enumerate() {
        match n {
            Num::Value(v) => hips.push(Control { slot: Slot::Hips(axis), axis: Some(axis), bone: None, twin: None, start: *v, lo: v - HIPS_REACH, hi: v + HIPS_REACH, step: 0.02, min_step: 0.002, unit_cost: HIPS_COST }),
            Num::Param(key) => {
                let key = key.trim_start_matches('$');
                let slot = Slot::Knob(key.to_string());
                if let (Some(v), Some(_)) = (values.get(key), range(key))
                    && !hips.iter().any(|c| c.slot == slot)
                {
                    hips.push(Control { slot, axis: Some(axis), bone: None, twin: None, start: *v, lo: v - HIPS_REACH, hi: v + HIPS_REACH, step: 0.02, min_step: 0.002, unit_cost: HIPS_COST });
                }
            }
        }
    }
    // Bone by bone: bones, the axes that may turn, how far (degrees).
    // (and how many times a limb's degree one of theirs costs).
    let tiers: [(&[B], &[usize], f32, f32); 7] = [
        (&[B::Hips, B::Spine, B::Chest, B::UpperChest], &[0], 12.0, TRUNK_FACTOR),
        (&[B::LeftUpperLeg, B::RightUpperLeg], &[0, 1, 2], 30.0, 1.0),
        (&[B::LeftLowerLeg, B::RightLowerLeg], &[0], 35.0, 1.0),
        (&[B::LeftFoot, B::RightFoot], &[0], 30.0, 1.0),
        (&[B::LeftUpperArm, B::RightUpperArm], &[0, 1, 2], 35.0, 1.0),
        (&[B::LeftLowerArm, B::RightLowerArm], &[0, 1, 2], 35.0, 1.0),
        (&[B::LeftHand, B::RightHand], &[0, 1, 2], 30.0, 1.0),
    ];
    // The legs first, left and right together, as a person poses them (each
    // side on its own comes after, for what is not symmetric). A move costs
    // nothing by itself: the bones it turns are counted one by one below.
    let plain = |b: B, axis: usize| match spec.bones.get(b.name()).map(|e| &e[axis]) {
        Some(Num::Value(v)) => Some(*v),
        _ => None,
    };
    let both = |bones: &[B], axis: usize| bones.iter().all(|b| plain(*b, axis).is_some());
    let mut group = |parts: &[(B, usize, f32)], first: B, twin: B, lo: f32, hi: f32| {
        let slot = Slot::Group(parts.iter().map(|(b, axis, factor)| (b.name().to_string(), *axis, *factor)).collect());
        out.push(Control { slot, axis: None, bone: Some(first), twin: Some(twin), start: 0.0, lo, hi, step: 4.0, min_step: 0.5, unit_cost: 0.0 });
    };
    let (thighs, knees, feet) = ([B::LeftUpperLeg, B::RightUpperLeg], [B::LeftLowerLeg, B::RightLowerLeg], [B::LeftFoot, B::RightFoot]);
    // How far both knees can straighten before one bends backwards.
    let straighten = |reach: f32| match (plain(knees[0], 0), plain(knees[1], 0)) {
        (Some(l), Some(r)) if l >= 0.0 && r >= 0.0 => reach.min(l).min(r),
        _ => reach,
    };
    // The knees up or down, the shins keeping their direction: the thighs
    // pitch, the knees bend by as much the other way.
    if both(&thighs, 0) && both(&knees, 0) {
        group(&[(thighs[0], 0, 1.0), (thighs[1], 0, 1.0), (knees[0], 0, -1.0), (knees[1], 0, -1.0)], thighs[0], thighs[1], -30.0, straighten(30.0));
    } else if both(&thighs, 0) {
        group(&[(thighs[0], 0, 1.0), (thighs[1], 0, 1.0)], thighs[0], thighs[1], -30.0, 30.0);
    }
    // The knees bent more or less, the soles keeping their angle: the
    // ankles turn by as much the other way.
    if both(&knees, 0) && both(&feet, 0) {
        group(&[(knees[0], 0, 1.0), (knees[1], 0, 1.0), (feet[0], 0, -1.0), (feet[1], 0, -1.0)], knees[0], knees[1], -straighten(35.0), 35.0);
    } else if both(&knees, 0) {
        group(&[(knees[0], 0, 1.0), (knees[1], 0, 1.0)], knees[0], knees[1], -straighten(35.0), 35.0);
    }
    // The thighs turned in or out and spread, mirrored about the body's
    // middle; the ankles.
    for axis in [1, 2] {
        if both(&thighs, axis) {
            group(&[(thighs[0], axis, 1.0), (thighs[1], axis, -1.0)], thighs[0], thighs[1], -30.0, 30.0);
        }
    }
    if both(&feet, 0) {
        group(&[(feet[0], 0, 1.0), (feet[1], 0, 1.0)], feet[0], feet[1], -30.0, 30.0);
    }
    // The hips up or down: onto the seat, out of it.
    let (up, level): (Vec<Control>, Vec<Control>) = hips.into_iter().partition(|c| c.axis == Some(1));
    out.extend(up);
    for in_loop in [false, true] {
        let map = if in_loop { spec.pose_loop.as_ref().map(|l| &l.bones) } else { Some(&spec.bones) };
        let Some(map) = map else { continue };
        for (bones, axes, reach, factor) in tiers {
            for &b in bones {
                let Some(e) = map.get(b.name()) else { continue };
                for &axis in axes {
                    let Num::Value(v) = &e[axis] else { continue };
                    let v = *v;
                    // A knee does not bend backwards.
                    let knee = matches!(b, B::LeftLowerLeg | B::RightLowerLeg) && v >= 0.0;
                    let lo = if knee { (v - reach).max(0.0) } else { v - reach };
                    let slot = if in_loop { Slot::LoopBone(b.name().to_string(), axis) } else { Slot::Bone(b.name().to_string(), axis) };
                    let leg = matches!(b, B::LeftUpperLeg | B::RightUpperLeg | B::LeftLowerLeg | B::RightLowerLeg | B::LeftFoot | B::RightFoot);
                    let factor = if leg && axis != 0 { TWIST_FACTOR } else { factor };
                    out.push(Control { slot, axis: None, bone: Some(b), twin: None, start: v, lo, hi: v + reach, step: 4.0, min_step: 0.5, unit_cost: TURN_COST * factor });
                }
            }
        }
    }
    // Last, the whole body sideways and forward: another spot on the seat.
    out.extend(level);
    out
}

/// What it costs that the soles of `spec` are turned away from the angle
/// the authored pose has them at ([`SOLE_COST`]): a leg lifted with its
/// knee bent as much more, or a knee bent with the ankle giving it back,
/// costs nothing here; a thigh or an ankle turned on its own does.
fn sole_cost(authored: &PoseSpec, spec: &PoseSpec) -> f32 {
    let pitch = |s: &PoseSpec, name: &str| match s.bones.get(name).map(|e| &e[0]) {
        Some(Num::Value(v)) => *v,
        _ => 0.0,
    };
    let by = |name: &str| pitch(spec, name) - pitch(authored, name);
    [["leftUpperLeg", "leftLowerLeg", "leftFoot"], ["rightUpperLeg", "rightLowerLeg", "rightFoot"]]
        .iter()
        .map(|leg| SOLE_COST * (by("hips") + leg.iter().map(|bone| by(bone)).sum::<f32>()).abs())
        .sum()
}

/// What it costs that the pose is `d` (metres or degrees) from where it
/// was authored along `c`.
fn away_cost(c: &Control, d: f32) -> f32 {
    let d = d.abs();
    // The hips: a few centimetres are an adjustment, more is another seat.
    c.unit_cost * if c.axis.is_some() { d + (HIPS_FAR - 1.0) * (d - HIPS_NEAR).max(0.0) } else { d }
}

/// What one trial costs (millimetre-equivalents) and what is still wrong.
struct Cost {
    total: f32,
    /// Without the distance from the authored pose: 0 when everything holds.
    violation: f32,
    /// Body parts that clip.
    regions: BTreeSet<&'static str>,
    /// [`PLANT_GROUPS`] that came off what they stood on.
    lost: [bool; 4],
    /// The worst clip of what moves with the hips (pelvis, trunk, thighs):
    /// millimetres over, and which way out (world).
    push: Option<(f32, Vec3)>,
    /// What the violation is made of, in words (only when asked for).
    terms: Vec<(f32, String)>,
}

/// Body parts that go where the hips go: no joint of their own gets them
/// out of a seat or a backrest. (Not the thighs: a thigh in a cushion is
/// lifted at the hip joint.)
const TRUNK: [&str; 4] = ["hips", "spine", "chest", "upperChest"];

fn cost(checker: &mut Checker, i: usize, states: &[State], trial: &Trial, planted: &[[bool; 4]], deviation: f32) -> Result<Cost, String> {
    cost_of(checker, i, states, trial, planted, deviation, false, MARGIN_MM)
}

/// [`cost`]; `explain` also fills [`Cost::terms`]; `margin` is how far
/// inside the check's own limits to stay (0: as the check judges).
#[allow(clippy::too_many_arguments)]
fn cost_of(checker: &mut Checker, i: usize, states: &[State], trial: &Trial, planted: &[[bool; 4]], deviation: f32, explain: bool, margin: f32) -> Result<Cost, String> {
    let how = How { steps: 1, fast: true, plant: true };
    let mut out = Cost { total: 0.0, violation: 0.0, regions: BTreeSet::new(), lost: [false; 4], push: None, terms: Vec::new() };
    // What the character holds goes where its hand goes: no change of the
    // pose's angles here gets a hand out of it (that is the grip's offset).
    let row_index = checker.scene.rows[i].row;
    let held: Vec<(String, String)> = checker
        .scene
        .props
        .iter()
        .filter(|p| matches!(p.prop.attach, Attach::Bone { row, .. } if row == row_index))
        .map(|p| (p.feature.clone(), p.prop.id.clone()))
        .collect();
    for (state, planted) in states.iter().zip(planted) {
        let m = checker.measure_state(i, state, Some(trial), how)?;
        let mut term = |out: &mut Cost, mm: f32, what: &dyn Fn() -> String| {
            out.violation += mm;
            if explain {
                out.terms.push((mm, format!("[{}] {}", state.name, what())));
            }
        };
        for f in m.findings.iter().filter(|f| !f.secondary && !held.iter().any(|h| h.0 == f.feature && h.1 == f.prop)) {
            // By the way back out: nearest-surface depth gets smaller as a
            // part sinks through a thin cushion or board, and the search
            // would follow it down.
            let depth = f.depth_mm.max(f.exit_mm);
            let over = depth - (f.allowed_mm - margin).max(0.0);
            if over > 0.0 {
                term(&mut out, over, &|| format!("{} is {} mm inside {}/{} {} (the search keeps it under {} mm)", f.region, depth, f.feature, f.prop, f.part_label, f.allowed_mm - margin));
                out.regions.insert(f.region);
                if TRUNK.contains(&f.region) && out.push.is_none_or(|p| over > p.0) {
                    out.push = Some((over, Vec3::from_array(f.out)));
                }
            }
        }
        let limit = SUPPORT_MM - margin;
        let floats = (m.support.gap_mm - limit).max(0.0);
        if floats > 0.0 {
            term(&mut out, floats, &|| format!("the body is {} mm above {}", m.support.gap_mm, m.support.on));
        }
        let seat = (m.support.seat_gap_mm.unwrap_or(0.0) - limit).max(0.0);
        if seat > 0.0 && !m.support.on_own_legs {
            term(&mut out, seat, &|| format!("the pelvis is {} mm above its seat", m.support.seat_gap_mm.unwrap_or(0.0)));
        }
        // The seat carries a seated body: its feet may hang.
        let sits = state.seated && !m.support.on_own_legs && m.support.seat_gap_mm.is_some_and(|gap| gap <= SUPPORT_MM);
        for slot in 0..4 {
            let weight = if slot < 2 && sits { HANG_COST } else { PLANT_COST };
            let off = (m.plant[slot].min(PLANT_REACH) - 0.010).max(0.0) * 1000.0 * weight;
            if planted[slot] && off > 0.0 {
                term(&mut out, off, &|| format!("the {} would come {} mm off what it rested on", PLANT_NAMES[slot], (m.plant[slot].min(PLANT_REACH) * 1000.0).round()));
                out.lost[slot] = true;
            }
        }
    }
    out.total = out.violation + deviation;
    out.terms.sort_by(|a, b| b.0.total_cmp(&a.0));
    Ok(out)
}

/// How many joints `bone` is above the body part `region` (0: the part's
/// own bone); none when turning it does not move the part.
fn joints_above(region: &str, bone: rig::HumanoidBone) -> Option<usize> {
    let mut at = rig::HumanoidBone::from_name(region);
    let mut steps = 0;
    while let Some(b) = at {
        if b == bone {
            return Some(steps);
        }
        at = b.parent();
        steps += 1;
    }
    None
}

/// The nearest of what is still wrong in `cost` that turning `bone` moves:
/// how many joints away (0: a body part that clips, at its own joint).
fn nearest_trouble(bone: rig::HumanoidBone, cost: &Cost) -> Option<usize> {
    let lost = (0..4).filter(|slot| cost.lost[*slot]).flat_map(|slot| PLANT_GROUPS[slot].iter().copied());
    cost.regions.iter().copied().chain(lost).filter_map(|r| joints_above(r, bone)).min()
}

/// Whether changing `c` can help with what is still wrong in `cost`. A
/// move of both legs is for when both have something wrong: one foot in a
/// cushion is that leg's business.
fn relevant(c: &Control, cost: &Cost) -> bool {
    let Some(bone) = c.bone else { return true };
    nearest_trouble(bone, cost).is_some() && c.twin.is_none_or(|twin| nearest_trouble(twin, cost).is_some())
}

/// The order one sweep of the search tries the controls in: the moves of
/// both legs, the hips up or down, each bone on its own, the hips sideways
/// and forward (as listed) - but of the single bones, the ones nearest to
/// what clips first. A body part gets out at its own joint before the
/// joints above it are turned: a foot in a cushion is an ankle and a knee
/// before it is a thigh.
fn sweep_order(list: &[Control], cost: &Cost) -> Vec<usize> {
    let mut order: Vec<(usize, usize, usize)> = list
        .iter()
        .enumerate()
        .map(|(k, c)| {
            let stage = match (&c.slot, c.axis) {
                (Slot::Group(_), _) => 0,
                (_, Some(1)) => 1,
                (_, Some(_)) => 3,
                _ => 2,
            };
            let away = if stage == 2 { c.bone.and_then(|b| nearest_trouble(b, cost)).unwrap_or(usize::MAX) } else { 0 };
            (stage, away, k)
        })
        .collect();
    order.sort();
    order.into_iter().map(|o| o.2).collect()
}

/// One state before or after the search, in short.
#[derive(Clone, Debug, Serialize)]
pub struct StateBrief {
    pub state: String,
    pub ok: bool,
    pub clips: usize,
    /// Deepest clip beyond what is allowed (millimetres).
    pub worst_mm: f32,
    pub support: String,
    /// The clips, worst first (at most four lines).
    pub lines: Vec<String>,
}

fn brief(r: &StateReport) -> StateBrief {
    StateBrief {
        state: r.state.clone(),
        ok: r.ok,
        clips: r.clips.len(),
        worst_mm: (r.worst_mm * 10.0).round() / 10.0,
        support: r.support.note.clone().unwrap_or_else(|| format!("rests on {}", r.support.on)),
        lines: r.clips.iter().take(4).map(Finding::line).collect(),
    }
}

/// One change the pose search asks for. The window writes a list of them
/// into the feature packs as one undo step. All of them are on the
/// character's side: no prop is moved or resized.
#[derive(Clone, Debug)]
pub enum MotionEdit {
    /// Replace the pose of the spec's row in feature `feature`.
    Pose { feature: String, spec: Box<PoseSpec> },
    /// Set a knob's value (and the value it goes back to).
    Knob { feature: String, key: String, value: f32 },
    /// Set a knob's lowest and highest value.
    KnobRange { feature: String, key: String, min: f32, max: f32 },
    /// Move a stop of row `row`'s routine in feature `feature`.
    Stop { feature: String, row: usize, index: usize, at: [f32; 2], seat_dy: f32 },
}

/// A knob's range moved, as wide as it was, to hold `value` (the fit took
/// the knob past it: the range was for another body or another seat).
pub fn range_with(min: f32, max: f32, value: f32) -> (f32, f32) {
    if value > max {
        (min + (value - max), value)
    } else if value < min {
        (value, max - (min - value))
    } else {
        (min, max)
    }
}

/// The values of a knob at which the pose still passes.
#[derive(Clone, Debug, Serialize)]
pub struct KnobFit {
    pub min: f32,
    pub max: f32,
    /// The knob's range before.
    pub was: [f32; 2],
    #[serde(skip_serializing_if = "Option::is_none")]
    pub note: Option<String>,
}

/// A stop of the routine, moved until the character clips nothing there.
#[derive(Clone, Debug, Serialize)]
pub struct StopFit {
    pub stop: usize,
    pub state: String,
    pub ok: bool,
    pub was: [f32; 2],
    pub at: [f32; 2],
    /// A seat: how much higher than the home seat.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub seat_dy: Option<f32>,
    pub moved_mm: f32,
    /// What it clipped before, and what is left.
    pub before: Vec<String>,
    pub left: Vec<String>,
}

/// What the pose search did.
#[derive(Clone, Debug, Serialize)]
pub struct FitReport {
    pub row: usize,
    /// The feature whose pose the row wears (none: only its stops).
    pub feature: Option<String>,
    /// Whether anything differs from what it started from.
    pub changed: bool,
    /// The seated states and the stops pass after the search.
    pub ok: bool,
    pub before: Vec<StateBrief>,
    pub after: Vec<StateBrief>,
    /// What moved in the pose, in words.
    pub moved: Vec<String>,
    /// Knob values to set (the pose reads its hips position from them).
    pub knobs: BTreeMap<String, f32>,
    /// Knobs whose range lets the customer drag the pose into clipping or
    /// off its seat: the range in which it still passes.
    pub knob_ranges: BTreeMap<String, KnobFit>,
    /// Stops of its routine that were moved.
    pub stops: Vec<StopFit>,
    /// The pose after the search: put it in the pack's `poses` in place of
    /// this row's.
    pub pose: serde_json::Value,
    pub evaluations: usize,
    pub ms: f64,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub notes: Vec<String>,
}

/// What the search found, ready to be written back.
pub struct Fit {
    /// The pose, knob values and stops.
    pub edits: Vec<MotionEdit>,
    /// The knob ranges: narrowing what the customer can turn is for the
    /// asker to decide.
    pub ranges: Vec<MotionEdit>,
    pub report: FitReport,
}

fn round_to(v: f32, unit: f32) -> f32 {
    (v / unit).round() * unit
}

/// A knob's lowest and highest value and its step.
type Ranges = HashMap<String, (f32, f32, f32)>;

struct PoseFit {
    spec: PoseSpec,
    /// Every knob value of the feature, with the changed ones.
    values: Params,
    /// The changed ones.
    knobs: Params,
    moved: Vec<String>,
    before: Vec<StateReport>,
    after: Vec<StateReport>,
    planted: Vec<[bool; 4]>,
    notes: Vec<String>,
}

/// Search the pose `authored` of row index `i` over its seated `states`
/// (see the text above).
#[allow(clippy::too_many_arguments)]
fn fit_pose(checker: &mut Checker, i: usize, states: &[State], authored: &PoseSpec, knob_values: &Params, ranges: &Ranges, until: std::time::Instant, evaluations: &mut usize) -> Result<PoseFit, String> {
    let list = controls(authored, knob_values, |key| ranges.get(key).map(|r| (r.0, r.1)));
    let full = How { steps: SETTLE_STEPS, fast: false, plant: false };
    let mut before = Vec::new();
    for s in states {
        before.push(checker.measure_state(i, s, None, full)?.report(s));
    }
    // Which feet and forearms the authored pose plants on something.
    let mut planted = Vec::new();
    for s in states {
        let m = checker.measure_state(i, s, None, How { steps: 1, fast: true, plant: true })?;
        planted.push(m.plant.map(|d| d <= PLANTED));
    }
    let mut notes = Vec::new();
    if list.is_empty() {
        notes.push("the pose sets no hips position and no body angles as plain numbers: the search has nothing to adjust in it".to_string());
    }
    let deviation = |spec: &PoseSpec, values: &Params| -> f32 { list.iter().map(|c| away_cost(c, slot_get(&c.slot, spec, values).unwrap_or(c.start) - c.start)).sum::<f32>() + sole_cost(authored, spec) };
    let (mut spec, mut values) = (authored.clone(), knob_values.clone());
    let mut best = cost(checker, i, states, &Trial { spec: Some(spec.clone()), values: values.clone() }, &planted, 0.0)?;
    *evaluations += 1;
    // First the hips, the way an animator seats a figure: out of what the
    // trunk is sunk in, along the way out (up out of a seat, forward out of
    // a backrest), by as much as it is in.
    let to_character = states.first().map_or(glam::Quat::IDENTITY, |s| s.place.to_scale_rotation_translation().1.inverse());
    for _ in 0..24 {
        let Some((over, way)) = best.push else { break };
        let step = to_character * way * ((over + 1.0) / 1000.0);
        let mut went = false;
        for scale in [1.0f32, 0.5, 0.25] {
            let (mut s2, mut v2) = (spec.clone(), values.clone());
            for c in list.iter().filter(|c| c.axis.is_some()) {
                let axis = c.axis.unwrap_or(0);
                let now = slot_get(&c.slot, &s2, &v2).unwrap_or(c.start);
                slot_set(&c.slot, &mut s2, &mut v2, (now + step[axis] * scale).clamp(c.lo, c.hi));
            }
            let d = deviation(&s2, &v2);
            let tried = cost(checker, i, states, &Trial { spec: Some(s2.clone()), values: v2.clone() }, &planted, d)?;
            *evaluations += 1;
            if tried.total < best.total - 0.05 {
                (spec, values, best, went) = (s2, v2, tried, true);
                break;
            }
        }
        if !went {
            break;
        }
    }
    // Then one move at a time: of everything that can help with what is
    // still wrong, the move that gains the most for what it costs (a step
    // of each control is measured, each way), carried on while it keeps
    // getting better. So one foot in a cushion is one joint turned, not
    // every control in its turn.
    let mut steps: Vec<f32> = list.iter().map(|c| c.step).collect();
    // How far each move of both legs has gone.
    let mut gone: Vec<f32> = vec![0.0; list.len()];
    let mut out_of_time = false;
    let place_of = |k: usize, spec: &PoseSpec, values: &Params, gone: &[f32]| match &list[k].slot {
        Slot::Group(_) => gone[k],
        slot => slot_get(slot, spec, values).unwrap_or(list[k].start),
    };
    // The pose with control `k` taken from `at` to `v` (none: a knee would
    // bend backwards).
    let step_to = |k: usize, spec: &PoseSpec, values: &Params, at: f32, v: f32| -> Option<(PoseSpec, Params)> {
        let (mut s2, mut v2) = (spec.clone(), values.clone());
        match &list[k].slot {
            Slot::Group(parts) => turn_group(parts, &mut s2, v - at),
            slot => slot_set(slot, &mut s2, &mut v2, v),
        }
        knees_hold(authored, &s2).then_some((s2, v2))
    };
    'search: while best.violation > 0.05 && !list.is_empty() {
        let away = deviation(&spec, &values);
        let mut pick: Option<(f32, usize, f32, f32, PoseSpec, Params, Cost)> = None;
        'rank: for k in sweep_order(&list, &best) {
            let c = &list[k];
            if steps[k] < c.min_step || !relevant(c, &best) {
                continue;
            }
            let from = place_of(k, &spec, &values, &gone);
            for dir in [1.0f32, -1.0] {
                let v = (from + dir * steps[k]).clamp(c.lo, c.hi);
                if (v - from).abs() < 1e-6 {
                    continue;
                }
                let Some((s2, v2)) = step_to(k, &spec, &values, from, v) else { continue };
                let d = deviation(&s2, &v2);
                let tried = cost(checker, i, states, &Trial { spec: Some(s2.clone()), values: v2.clone() }, &planted, d)?;
                *evaluations += 1;
                let gain = best.total - tried.total;
                if gain > 0.05 {
                    // What the move costs: how much further from the
                    // authored pose it takes the body. Both legs moved
                    // together are one move of the hand: priced as one bone.
                    let price = match &c.slot {
                        Slot::Group(parts) => TURN_COST * (v - from).abs() * if parts[0].1 == 0 { 1.0 } else { TWIST_FACTOR },
                        _ => (d - away).max(0.0),
                    };
                    let rate = gain / (price + MOVE_COST);
                    if pick.as_ref().is_none_or(|p| rate > p.0) {
                        pick = Some((rate, k, from, v, s2, v2, tried));
                    }
                }
                if std::time::Instant::now() > until {
                    out_of_time = true;
                    break 'rank;
                }
            }
        }
        let Some((_, k, from, v, s2, v2, tried)) = pick else {
            if out_of_time {
                break;
            }
            // Nothing helps at these step sizes: finer ones.
            let mut any = false;
            for (k, c) in list.iter().enumerate() {
                steps[k] *= 0.5;
                any |= steps[k] >= c.min_step;
            }
            if !any {
                break;
            }
            continue;
        };
        (spec, values, best) = (s2, v2, tried);
        // On the same way, faster, while it keeps getting better.
        let c = &list[k];
        let (dir, mut at, mut step) = ((v - from).signum(), v, steps[k] * 2.0);
        while !out_of_time && best.violation > 0.05 {
            let v = (at + dir * step).clamp(c.lo, c.hi);
            if (v - at).abs() < 1e-6 {
                break;
            }
            let Some((s2, v2)) = step_to(k, &spec, &values, at, v) else { break };
            let d = deviation(&s2, &v2);
            let tried = cost(checker, i, states, &Trial { spec: Some(s2.clone()), values: v2.clone() }, &planted, d)?;
            *evaluations += 1;
            if tried.total < best.total - 0.05 {
                (spec, values, best, at) = (s2, v2, tried, v);
                step *= 2.0;
            } else {
                break;
            }
            out_of_time = std::time::Instant::now() > until;
        }
        gone[k] = at;
        if out_of_time {
            break 'search;
        }
    }
    // Round to what a pack is written with: millimetres, tenths of a
    // degree, a knob's own step.
    let mut moved = Vec::new();
    let mut knobs = Params::new();
    let axis_name = ["x", "y", "z"];
    for c in &list {
        // A move of both legs shows in the bones it turned.
        if matches!(c.slot, Slot::Group(_)) {
            continue;
        }
        let now = slot_get(&c.slot, &spec, &values).unwrap_or(c.start);
        if (now - c.start).abs() < 1e-6 {
            continue;
        }
        let rounded = match &c.slot {
            Slot::Hips(_) => round_to(now, 0.001),
            Slot::Knob(key) => {
                let step = ranges.get(key).map_or(0.0, |r| r.2);
                let fine = round_to(now, 0.001).clamp(c.lo, c.hi);
                if step > 0.001 && step <= 0.01 {
                    // A knob's step can be coarser than the margin the
                    // search kept (10 mm against 3): of the two values on
                    // its grid either side, the nearer one that still keeps
                    // the margin; when neither does, the millimetre the
                    // search found (a knob may sit between its steps).
                    let near = round_to(now, step).clamp(c.lo, c.hi);
                    let far = (if near > now { near - step } else { near + step }).clamp(c.lo, c.hi);
                    let mut pick = (fine, f32::INFINITY);
                    for v in [near, far, fine] {
                        let (mut s2, mut v2) = (spec.clone(), values.clone());
                        slot_set(&c.slot, &mut s2, &mut v2, v);
                        let over = cost(checker, i, states, &Trial { spec: Some(s2), values: v2 }, &planted, 0.0)?.violation;
                        if over < pick.1 - 1e-3 {
                            pick = (v, over);
                        }
                        if over <= 1e-3 {
                            break;
                        }
                    }
                    pick.0
                } else {
                    fine
                }
            }
            Slot::Bone(..) | Slot::LoopBone(..) | Slot::Group(_) => round_to(now, 0.1),
        };
        slot_set(&c.slot, &mut spec, &mut values, rounded);
        if (rounded - c.start).abs() < 1e-6 {
            continue;
        }
        match &c.slot {
            Slot::Hips(axis) => {
                let way = match (axis, rounded > c.start) {
                    (0, true) => "to its left",
                    (0, false) => "to its right",
                    (1, true) => "up",
                    (1, false) => "down",
                    (_, true) => "forward",
                    (_, false) => "back",
                };
                moved.push(format!("hips {}: {:.3} → {:.3} ({} mm {way})", axis_name[*axis], c.start, rounded, ((rounded - c.start).abs() * 1000.0).round()));
            }
            Slot::Knob(key) => {
                knobs.insert(key.clone(), rounded);
                moved.push(format!("knob {key} (hips): {:.3} → {:.3} ({:+} mm)", c.start, rounded, ((rounded - c.start) * 1000.0).round()));
                if let Some(r) = ranges.get(key).filter(|r| rounded < r.0 - 1e-5 || rounded > r.1 + 1e-5) {
                    let (lo, hi) = range_with(r.0, r.1, rounded);
                    notes.push(format!("knob {key} left its range {:.3}–{:.3}: the range goes with it, {lo:.3}–{hi:.3}", r.0, r.1));
                }
            }
            Slot::Bone(name, axis) => moved.push(format!("{name} {}: {:.1}° → {:.1}°", axis_name[*axis], c.start, rounded)),
            Slot::LoopBone(name, axis) => moved.push(format!("loop {name} {}: {:.1}° → {:.1}°", axis_name[*axis], c.start, rounded)),
            Slot::Group(_) => {}
        }
    }
    let kept: Vec<&str> = (0..4).filter(|slot| planted.first().is_some_and(|p| p[*slot])).map(|slot| PLANT_NAMES[slot]).collect();
    if !kept.is_empty() {
        notes.push(format!("planted in the authored pose and kept on what they touch: {}", kept.join(", ")));
    }
    let trial = Trial { spec: Some(spec.clone()), values: values.clone() };
    let mut after = Vec::new();
    for s in states {
        after.push(checker.measure_state(i, s, (!moved.is_empty()).then_some(&trial), full)?.report(s));
    }
    let ok = after.iter().all(|s| s.ok);
    if !ok && out_of_time {
        notes.push("the pose search stopped at its time budget: ask again (with apply=1 it goes on from the pose it applied)".to_string());
    }
    if !ok && !out_of_time && !list.is_empty() {
        notes.push("the pose search found nothing better within what it may change (hips ±15 cm, the angles the pose already sets): look at what is left and change the pose's design (another way to sit, another seat)".to_string());
    }
    if !ok {
        let left = cost_of(checker, i, states, &trial, &planted, 0.0, true, MARGIN_MM)?;
        notes.extend(left.terms.iter().take(8).map(|(mm, what)| format!("in the way ({mm:.1}): {what}")));
    }
    if before.iter().all(|s| s.ok) {
        notes.push("the seated states already passed: the pose was not changed".to_string());
    }
    Ok(PoseFit { spec, values, knobs, moved, before, after, planted, notes })
}

/// For every knob that moves the pose: the values at which the seated
/// states still pass (found from the knob's value outward). Only knobs
/// whose range reaches past that are returned.
#[allow(clippy::too_many_arguments)]
fn fit_knob_ranges(checker: &mut Checker, i: usize, states: &[State], spec: &PoseSpec, values: &Params, ranges: &Ranges, planted: &[[bool; 4]], evaluations: &mut usize) -> Result<BTreeMap<String, KnobFit>, String> {
    let sway_key = spec.sway.as_ref().and_then(|s| num_key(&s.amplitude));
    let seat = states.iter().find(|s| s.name == "seat").cloned();
    let mut out = BTreeMap::new();
    for key in pose_keys(spec) {
        let (Some(&(min, max, step)), Some(&now)) = (ranges.get(&key), values.get(&key)) else { continue };
        if min >= max {
            continue;
        }
        let swaying = sway_key.as_deref() == Some(key.as_str());
        let mut violation = |v: f32, checker: &mut Checker| -> Result<f32, String> {
            let mut tried = values.clone();
            tried.insert(key.clone(), v);
            let trial = Trial { spec: Some(spec.clone()), values: tried };
            *evaluations += 1;
            // The sway's own knob: both ends of that sway.
            if swaying && let Some(seat) = &seat {
                let ends: Vec<State> = [-1.0f32, 1.0].iter().map(|side| State { sway: side * v.to_radians(), ..seat.clone() }).collect();
                let plants = vec![planted.first().copied().unwrap_or([false; 4]); 2];
                return Ok(cost_of(checker, i, &ends, &trial, &plants, 0.0, false, MARGIN_MM)?.violation);
            }
            Ok(cost_of(checker, i, states, &trial, planted, 0.0, false, MARGIN_MM)?.violation)
        };
        // A value passes when it keeps the search's margin inside the
        // check's limits, give or take what measuring roughly can be off
        // by: the check poses the ends of the range at whatever moment of
        // the idle sway it is asked, and the same pose reads up to 2 mm
        // deeper at one moment than at another (measured on a hard seat:
        // 12.4-14.3 mm over ten seconds). An end right on the limit passes
        // one time and fails the next.
        let limit = violation(now, checker)?.max(0.05) + 1.0;
        let mut passes = |v: f32, checker: &mut Checker| -> Result<bool, String> { Ok(violation(v, checker)? <= limit) };
        // The farthest passing value from `now` towards `end`.
        let mut reach = |end: f32, checker: &mut Checker| -> Result<f32, String> {
            if passes(end, checker)? {
                return Ok(end);
            }
            let (mut good, mut bad) = (now, end);
            for _ in 0..7 {
                let mid = (good + bad) * 0.5;
                if passes(mid, checker)? {
                    good = mid;
                } else {
                    bad = mid;
                }
            }
            Ok(good)
        };
        let (lo, hi) = (reach(min, checker)?, reach(max, checker)?);
        // Inward to the knob's step; never past the value itself.
        let unit = if step > 0.0 { step } else { 0.001 };
        let lo = (((lo / unit) - 1e-3).ceil() * unit).min(now).max(min);
        let hi = (((hi / unit) + 1e-3).floor() * unit).max(now).min(max);
        if (lo - min).abs() < 1e-5 && (hi - max).abs() < 1e-5 {
            continue;
        }
        let note = (hi - lo < unit * 1.5).then(|| "there is hardly any room: this number is set by where the seat is, not by taste. Take the knob off the card, or keep it for the customer's fine tuning within this range".to_string());
        out.insert(key, KnobFit { min: (lo * 10_000.0).round() / 10_000.0, max: (hi * 10_000.0).round() / 10_000.0, was: [min, max], note });
    }
    Ok(out)
}

/// Move each failing stop of the routine (where the character stands, and
/// how high a seat elsewhere is) until it clips nothing there.
fn fit_stops(checker: &mut Checker, i: usize, all: &[State], until: std::time::Instant, evaluations: &mut usize) -> Result<Vec<StopFit>, String> {
    let mut by_stop: BTreeMap<usize, Vec<State>> = BTreeMap::new();
    for s in all.iter().filter(|s| s.kind == Kind::Stop && !s.advisory) {
        if let Some(spot) = s.spot {
            by_stop.entry(spot.index).or_default().push(s.clone());
        }
    }
    let full = How { steps: SETTLE_STEPS, fast: false, plant: false };
    let mut out = Vec::new();
    for (index, states) in by_stop {
        let Some(spot) = states[0].spot else { continue };
        let plants = vec![[false; 4]; states.len()];
        let none = Trial::default();
        let mut score = |at: Vec2, dy: f32, checker: &mut Checker| -> Result<(f32, f32), String> {
            let moved: Vec<State> = states.iter().map(|s| s.moved(at, dy)).collect();
            *evaluations += 1;
            let c = cost(checker, i, &moved, &none, &plants, 0.0)?;
            let away = (at - spot.at).length() * 150.0 + (dy - spot.seat_dy).abs() * 150.0;
            Ok((c.violation + away, c.violation))
        };
        let (mut at, mut dy) = (spot.at, spot.seat_dy);
        let mut best = score(at, dy, checker)?;
        if best.1 <= 0.05 {
            continue;
        }
        let mut before = Vec::new();
        for s in &states {
            before.extend(checker.measure_state(i, s, None, full)?.report(s).clips.iter().take(2).map(Finding::line));
        }
        // x, z and (a seat) its height: the same search as the pose's.
        let axes = if spot.sit { 3 } else { 2 };
        let mut steps = [0.04f32, 0.04, 0.02];
        'search: while best.1 > 0.05 {
            let mut improved = false;
            for axis in 0..axes {
                for dir in [1.0f32, -1.0] {
                    let mut step = steps[axis];
                    let mut went = false;
                    loop {
                        let (mut a2, mut d2) = (at, dy);
                        match axis {
                            0 => a2.x += dir * step,
                            1 => a2.y += dir * step,
                            _ => d2 += dir * step,
                        }
                        if (a2 - spot.at).length() > 0.6 || (d2 - spot.seat_dy).abs() > 0.2 {
                            break;
                        }
                        let tried = score(a2, d2, checker)?;
                        if tried.0 < best.0 - 0.05 {
                            (at, dy, best) = (a2, d2, tried);
                            (improved, went) = (true, true);
                            step *= 2.0;
                        } else {
                            break;
                        }
                        if std::time::Instant::now() > until {
                            break 'search;
                        }
                    }
                    if went {
                        break;
                    }
                }
                if best.1 <= 0.05 {
                    break 'search;
                }
            }
            if !improved {
                for s in &mut steps {
                    *s *= 0.5;
                }
                if steps[0] < 0.005 {
                    break;
                }
            }
        }
        (at, dy) = (Vec2::new(round_to(at.x, 0.005), round_to(at.y, 0.005)), round_to(dy, 0.005));
        let mut left = Vec::new();
        let mut ok = true;
        for s in &states {
            let r = checker.measure_state(i, &s.moved(at, dy), None, full)?.report(s);
            ok &= r.ok;
            left.extend(r.clips.iter().take(2).map(Finding::line));
            if !r.support.ok {
                left.extend(r.support.note.clone());
            }
        }
        out.push(StopFit {
            stop: index,
            state: states[0].name.clone(),
            ok,
            was: spot.at.to_array(),
            at: at.to_array(),
            seat_dy: spot.sit.then_some(dy),
            moved_mm: ((at - spot.at).length() * 1000.0).round(),
            before,
            left,
        });
    }
    Ok(out)
}

/// Adjust character `row` until its motion passes the check, moving only
/// the character: its pose (see the text above), the ranges of the knobs
/// that move the pose, and where the stops of its routine are. Reads
/// `scene`; changes nothing in the window ([`Fit::edits`] is what to write).
pub fn fit(scene: &mut Scene, cache: &mut Cache, row: usize, budget: std::time::Duration) -> Result<Fit, String> {
    let started = std::time::Instant::now();
    let i = scene.rows.iter().position(|r| r.row == row).ok_or_else(|| format!("character row {row} shows no model that can move"))?;
    let pose = scene.pose_feature(row).map(|f| {
        let ranges: Ranges = f
            .feature
            .params
            .iter()
            .filter_map(|p| match p.kind {
                ParamKind::Float { min, max, step } => Some((p.key.clone(), (min as f32, max as f32, step as f32))),
                ParamKind::Int { min, max } => Some((p.key.clone(), (min as f32, max as f32, 1.0))),
                _ => None,
            })
            .collect();
        (f.feature.id.clone(), f.feature.poses.iter().find(|p| p.row == row).cloned(), f.values.clone(), ranges)
    });
    // The routine: its feature, and which stops are written as plain numbers.
    let routine = scene.routine(row).map(|(f, r)| {
        let plain: Vec<bool> = r.stops.iter().map(|s| s.at.as_ref().is_some_and(|at| at.iter().all(|n| matches!(n, Num::Value(_)))) && matches!(s.seat_dy, Num::Value(_))).collect();
        (f.feature.id.clone(), plain)
    });
    if pose.is_none() && routine.is_none() {
        return Err(format!("row {row} wears no pose from a feature pack and has no routine: there is nothing to adjust"));
    }
    let all = scene.states(&scene.rows[i], false);
    let mut checker = Checker::new(scene, cache);
    let mut edits = Vec::new();
    let mut range_edits = Vec::new();
    let mut evaluations = 0;
    let mut report = FitReport {
        row,
        feature: pose.as_ref().map(|p| p.0.clone()),
        changed: false,
        ok: true,
        before: Vec::new(),
        after: Vec::new(),
        moved: Vec::new(),
        knobs: BTreeMap::new(),
        knob_ranges: BTreeMap::new(),
        stops: Vec::new(),
        pose: serde_json::Value::Null,
        evaluations: 0,
        ms: 0.0,
        notes: Vec::new(),
    };
    if let Some((feature, Some(authored), values, ranges)) = pose {
        let states: Vec<State> = all.iter().filter(|s| s.kind == Kind::Seat).cloned().collect();
        let fitted = fit_pose(&mut checker, i, &states, &authored, &values, &ranges, started + budget.mul_f32(0.7), &mut evaluations)?;
        report.ok &= fitted.after.iter().all(|s| s.ok);
        if !fitted.moved.is_empty() {
            edits.push(MotionEdit::Pose { feature: feature.clone(), spec: Box::new(fitted.spec.clone()) });
            edits.extend(fitted.knobs.iter().map(|(key, value)| MotionEdit::Knob { feature: feature.clone(), key: key.clone(), value: *value }));
        }
        // A knob the search took past its range: the range went with it.
        let mut moved_ranges = ranges.clone();
        for (key, value) in &fitted.knobs {
            if let Some(r) = moved_ranges.get_mut(key) {
                (r.0, r.1) = range_with(r.0, r.1, *value);
            }
        }
        if report.ok {
            report.knob_ranges = fit_knob_ranges(&mut checker, i, &states, &fitted.spec, &fitted.values, &moved_ranges, &fitted.planted, &mut evaluations)?;
            for (key, moved) in &moved_ranges {
                let Some(was) = ranges.get(key).filter(|was| (was.0, was.1) != (moved.0, moved.1)) else { continue };
                match report.knob_ranges.get_mut(key) {
                    Some(k) => k.was = [was.0, was.1],
                    None => {
                        report.knob_ranges.insert(key.clone(), KnobFit { min: moved.0, max: moved.1, was: [was.0, was.1], note: None });
                    }
                }
            }
            range_edits.extend(report.knob_ranges.iter().map(|(key, k)| MotionEdit::KnobRange { feature: feature.clone(), key: key.clone(), min: k.min, max: k.max }));
        } else {
            report.notes.push("the knob ranges were left alone: the pose itself does not pass yet".to_string());
        }
        // What a hand holds goes where the hand goes: the search leaves it.
        let held: Vec<(&str, &str)> = checker
            .scene
            .props
            .iter()
            .filter(|p| matches!(p.prop.attach, Attach::Bone { row: r, .. } if r == row))
            .map(|p| (p.feature.as_str(), p.prop.id.as_str()))
            .collect();
        let in_hand: BTreeSet<String> = fitted
            .after
            .iter()
            .flat_map(|s| s.clips.iter())
            .filter(|f| held.contains(&(f.feature.as_str(), f.prop.as_str())))
            .map(|f| format!("{} in {}/{}", f.region, f.feature, f.prop))
            .collect();
        if !in_hand.is_empty() {
            report.notes.push(format!(
                "inside what the character holds ({}): the search does not touch that. Change where the prop sits in the hand (its `offset` / parts, measured on the T pose) or the arms that reach around it",
                in_hand.into_iter().collect::<Vec<_>>().join("; ")
            ));
        }
        report.before = fitted.before.iter().map(brief).collect();
        report.after = fitted.after.iter().map(brief).collect();
        report.moved = fitted.moved;
        report.knobs = fitted.knobs.iter().map(|(k, v)| (k.clone(), (*v * 10_000.0).round() / 10_000.0)).collect();
        report.pose = serde_json::to_value(&fitted.spec).unwrap_or(serde_json::Value::Null);
        report.notes.extend(fitted.notes);
    }
    if let Some((feature, plain)) = routine {
        for stop in fit_stops(&mut checker, i, &all, started + budget, &mut evaluations)? {
            report.ok &= stop.ok;
            if !plain.get(stop.stop).copied().unwrap_or(false) {
                report.notes.push(format!("stop {} is placed by a knob, not by plain numbers: it was not moved", stop.stop));
                report.ok = false;
                continue;
            }
            if stop.moved_mm > 0.0 || stop.seat_dy.is_some() {
                edits.push(MotionEdit::Stop { feature: feature.clone(), row, index: stop.stop, at: stop.at, seat_dy: stop.seat_dy.unwrap_or(0.0) });
            }
            report.stops.push(stop);
        }
    }
    report.changed = !edits.is_empty();
    report.evaluations = evaluations;
    report.ms = started.elapsed().as_secs_f64() * 1000.0;
    Ok(Fit { edits, ranges: range_edits, report })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::clip_check::Region;

    fn seat(top: f32) -> Solid {
        let part: Part = serde_json::from_value(serde_json::json!({
            "shape": "box", "size": [0.6, 0.1, 0.6], "pos": [0.0, top - 0.05, 0.0], "material": "fabric"
        }))
        .unwrap();
        clip_check::solids("chair", "seat", "", &[(0, &part)], Mat4::IDENTITY, None).pop().unwrap()
    }

    fn figure(hips_y: f32, feet_y: f32) -> (Skin, Vec<Vec3>) {
        let hips = Region { bone: "hips", secondary: false };
        let foot = Region { bone: "leftFoot", secondary: false };
        let skin = Skin::from_points(&[(Vec3::new(0.0, hips_y, 0.0), 0, hips), (Vec3::new(0.05, hips_y + 0.02, 0.0), 0, hips), (Vec3::new(0.0, feet_y, 0.35), 0, foot)]);
        let points = skin.posed(&[Mat4::IDENTITY]);
        (skin, points)
    }

    #[test]
    fn a_seated_body_must_rest_on_the_seat() {
        let s = seat(0.45);
        // Feet on the ground, pelvis on the cushion.
        let (skin, points) = figure(0.445, 0.0);
        let on = support(&skin, &points, &[&s], true, 0.3, 1);
        assert!(on.ok, "{on:?}");
        assert_eq!(on.seat_gap_mm, Some(0.0));
        // Feet on the ground, pelvis hovering 6 cm over the cushion.
        let (skin, points) = figure(0.51, 0.0);
        let off = support(&skin, &points, &[&s], true, 0.3, 1);
        assert!(!off.ok, "{off:?}");
        assert!((off.seat_gap_mm.unwrap() - 60.0).abs() < 1.0, "{off:?}");
        assert!(off.note.unwrap().contains("floats"));
        // Standing there is fine: only the feet have to touch.
        assert!(support(&skin, &points, &[&s], false, 0.3, 1).ok);
        // Pelvis on the cushion, feet hanging 12 cm over the ground (a
        // high seat): it sits, that is support enough.
        let (skin, points) = figure(0.445, 0.12);
        let high = support(&skin, &points, &[&s], true, 0.3, 1);
        assert!(high.ok, "{high:?}");
        assert!((high.gap_mm - 0.0).abs() < 0.5 && high.on.contains("chair/seat"), "{high:?}");
    }

    #[test]
    fn a_pose_that_only_moves_the_arms_stands_on_its_feet() {
        let pose = |bones: serde_json::Value| {
            let f: crate::feature::Feature = serde_json::from_value(serde_json::json!({ "id": "t", "title": "t", "poses": [{ "row": 0, "bones": bones }] })).unwrap();
            f.pose_for(0, &Default::default()).unwrap()
        };
        // Holding something up, one leg raised: on its feet.
        assert!(!off_its_feet(&pose(serde_json::json!({ "rightUpperArm": [0, 0, 60], "rightLowerArm": [0, -90, 0] }))));
        assert!(!off_its_feet(&pose(serde_json::json!({ "leftUpperLeg": [-80, 0, 0] }))));
        // Sitting (thighs level), kneeling (shins folded back), lying.
        assert!(off_its_feet(&pose(serde_json::json!({ "leftUpperLeg": [-85, 0, 4], "rightUpperLeg": [-85, 0, -4], "leftLowerLeg": [85, 0, 0], "rightLowerLeg": [85, 0, 0] }))));
        assert!(off_its_feet(&pose(serde_json::json!({ "leftLowerLeg": [100, 0, 0], "rightLowerLeg": [100, 0, 0] }))));
        assert!(off_its_feet(&pose(serde_json::json!({ "hips": [-90, 0, 0] }))));
    }

    #[test]
    fn a_floating_body_is_told_how_far() {
        let (skin, points) = figure(1.2, 0.3);
        let s = support(&skin, &points, &[], false, 0.3, 1);
        assert!(!s.ok);
        assert!((s.gap_mm - 300.0).abs() < 1.0, "{s:?}");
    }

    #[test]
    fn kneeling_rests_on_its_own_legs() {
        let hips = Region { bone: "hips", secondary: false };
        let shin = Region { bone: "leftLowerLeg", secondary: false };
        // Shins on the ground, pelvis 4 cm above them, nothing else around.
        let skin = Skin::from_points(&[(Vec3::new(0.0, 0.16, 0.0), 0, hips), (Vec3::new(0.0, 0.12, 0.0), 0, shin), (Vec3::new(0.0, 0.0, 0.1), 0, shin)]);
        let points = skin.posed(&[Mat4::IDENTITY]);
        let s = support(&skin, &points, &[], true, 0.3, 1);
        assert!(s.ok, "{s:?}");
        assert!(s.note.unwrap().contains("own legs"));
    }

    #[test]
    fn the_same_failure_in_several_states_is_one_line() {
        let f = Finding {
            region: "spine", secondary: false, node: None, feature: "sofa".into(), prop: "sofa".into(), group: String::new(), part: 2,
            part_label: "#2 soft_box".into(), soft: true, kind: "soft", points: 40, depth_mm: 98.0, allowed_mm: 20.0, clips: true, at: [0.0; 3], out: [0.0, 0.0, 1.0], exit_mm: 98.0,
        };
        let ok = Support { ok: true, gap_mm: 0.0, on: "seat".into(), seat_gap_mm: Some(0.0), note: None, on_own_legs: false };
        let state = |name: &str, depth: f32, advisory: bool| StateReport {
            state: name.into(), kind: Kind::Seat, advisory, ok: false, clips: vec![Finding { depth_mm: depth, ..f.clone() }], presses: 0, secondary: Vec::new(), support: ok.clone(), worst_mm: depth - 20.0,
        };
        let rows = vec![RowReport { row: 1, model: "m".into(), pose: None, roams: false, ok: false, states: vec![state("seat", 90.0, false), state("seat, loop at B", 98.0, false), state("sliding", 120.0, true)] }];
        let (summary, advisory) = summarise(&rows);
        assert_eq!(summary.len(), 1, "{summary:?}");
        assert!(summary[0].contains("[seat, seat, loop at B]") && summary[0].contains("spine 98 mm"), "{summary:?}");
        assert_eq!(advisory.len(), 1);
        assert!(advisory[0].contains("slide") && advisory[0].contains("120"), "{advisory:?}");
    }

    #[test]
    fn a_scenario_file_carries_the_pose_the_place_and_the_props() {
        // A file of two nodes (a root with a matrix, a child) and no mesh.
        let doc = serde_json::json!({
            "asset": {"version": "2.0"}, "scene": 0, "scenes": [{"nodes": [0]}],
            "nodes": [{"name": "root", "children": [1], "matrix": [1,0,0,0, 0,1,0,0, 0,0,1,0, 0,0,0,1]}, {"name": "hips"}],
        });
        let mut text = serde_json::to_vec(&doc).unwrap();
        while text.len() % 4 != 0 {
            text.push(b' ');
        }
        let mut file = Vec::new();
        file.extend_from_slice(b"glTF");
        file.extend_from_slice(&2u32.to_le_bytes());
        file.extend_from_slice(&((20 + text.len()) as u32).to_le_bytes());
        file.extend_from_slice(&(text.len() as u32).to_le_bytes());
        file.extend_from_slice(&0x4E4F_534Au32.to_le_bytes());
        file.extend_from_slice(&text);
        let cushion = seat(0.45);
        let locals = [(Vec3::ZERO, glam::Quat::IDENTITY, Vec3::ONE), (Vec3::new(0.0, 0.5, 0.1), glam::Quat::from_rotation_x(0.3), Vec3::ONE)];
        let place = Mat4::from_translation(Vec3::new(4.0, 0.0, -1.0));
        // The cushion stands in the world; a second one is held by node 1.
        let held = seat(0.9);
        let to_node = Mat4::from_translation(Vec3::new(0.0, -0.5, -0.1));
        let out = posed_glb(&file, &locals, place, &[(&cushion, None), (&held, Some((1, to_node)))]).unwrap();
        assert_eq!(&out[0..4], b"glTF");
        assert_eq!(u32::from_le_bytes([out[8], out[9], out[10], out[11]]) as usize, out.len());
        let (doc, bin) = rig::glb::split(&out).unwrap();
        let nodes = doc["nodes"].as_array().unwrap();
        // The file's two nodes, the place above them, the two cushions.
        assert_eq!(nodes.len(), 5);
        assert!(nodes[4]["name"].as_str().unwrap().starts_with("held chair/seat"));
        assert_eq!(nodes[1]["children"], serde_json::json!([4]), "the held one hangs from its bone");
        // Its corners are in that node's space: 0.5 m lower than in the world.
        assert!((doc["accessors"][1]["max"][1].as_f64().unwrap() - (0.9 - 0.5)).abs() < 1e-4);
        assert!(nodes[0].get("matrix").is_none(), "a posed node carries translation, rotation, scale");
        assert_eq!(nodes[1]["translation"], serde_json::json!([0.0, 0.5, 0.1f32]));
        assert_eq!(nodes[2]["name"], "yugodo_character");
        assert_eq!(nodes[2]["children"], serde_json::json!([0]));
        assert_eq!(nodes[2]["matrix"][12], 4.0);
        assert!(nodes[3]["name"].as_str().unwrap().starts_with("prop chair/seat") && nodes[3]["name"].as_str().unwrap().ends_with("(soft)"));
        assert_eq!(doc["scenes"][0]["nodes"], serde_json::json!([2, 3]));
        // The cushion: a box of 12 triangles, 36 corners of 12 bytes.
        let count = doc["accessors"][0]["count"].as_u64().unwrap() as usize;
        assert_eq!(count % 3, 0);
        assert_eq!(doc["buffers"][0]["byteLength"].as_u64().unwrap() as usize, bin.unwrap().len());
        assert!(bin.unwrap().len() >= count * 12);
    }

    #[test]
    fn the_legs_move_together_before_the_hips_slide() {
        let authored: PoseSpec = serde_json::from_value(serde_json::json!({
            "row": 0, "hips": [0, 0.5, 0.1],
            "bones": {
                "leftUpperLeg": [-80, 1, 7], "rightUpperLeg": [-80, -1, -7], "leftLowerLeg": [40, 0, 0], "rightLowerLeg": [20, 0, 0],
                "leftFoot": [24, 0, 0], "rightFoot": [24, 0, 0], "spine": [6, 0, 0]
            }
        }))
        .unwrap();
        let mut spec = authored.clone();
        let values = Params::new();
        let list = controls(&spec, &values, |_| None);
        // The order: both legs, the hips up or down, each bone, the hips
        // sideways and forward last.
        let at_slot = |want: &dyn Fn(&Control) -> bool| list.iter().position(want).unwrap();
        let last_group = list.iter().rposition(|c| matches!(c.slot, Slot::Group(_))).unwrap();
        let up = at_slot(&|c| c.slot == Slot::Hips(1));
        let first_bone = at_slot(&|c| matches!(c.slot, Slot::Bone(..)));
        let last_bone = list.iter().rposition(|c| matches!(c.slot, Slot::Bone(..))).unwrap();
        let (aside, forward) = (at_slot(&|c| c.slot == Slot::Hips(0)), at_slot(&|c| c.slot == Slot::Hips(2)));
        assert!(matches!(list[0].slot, Slot::Group(_)));
        assert!(last_group < up && up < first_bone && last_bone < aside && last_bone < forward, "{last_group} {up} {first_bone} {last_bone} {aside} {forward}");
        fn at(spec: &PoseSpec, bone: &str, axis: usize) -> f32 {
            slot_get(&Slot::Bone(bone.into(), axis), spec, &Params::new()).unwrap()
        }
        let moves: Vec<&Vec<(String, usize, f32)>> = list.iter().filter_map(|c| if let Slot::Group(parts) = &c.slot { Some(parts) } else { None }).collect();
        // The knees up 10 degrees: both thighs pitch, both knees bend as
        // much, so the shins (thigh + knee) keep their direction.
        turn_group(moves[0], &mut spec, -10.0);
        assert_eq!((at(&spec, "leftUpperLeg", 0), at(&spec, "rightUpperLeg", 0)), (-90.0, -90.0));
        assert_eq!((at(&spec, "leftLowerLeg", 0), at(&spec, "rightLowerLeg", 0)), (50.0, 30.0));
        // The knees bent 8 degrees more: the ankles give them back, so the
        // soles (thigh + knee + ankle) keep their angle.
        turn_group(moves[1], &mut spec, 8.0);
        assert_eq!((at(&spec, "leftLowerLeg", 0), at(&spec, "leftFoot", 0), at(&spec, "rightFoot", 0)), (58.0, 16.0, 16.0));
        // The thighs spread 3 degrees: mirrored.
        let spread = moves.iter().find(|parts| parts[0].1 == 2).unwrap();
        turn_group(spread, &mut spec, 3.0);
        assert_eq!((at(&spec, "leftUpperLeg", 2), at(&spec, "rightUpperLeg", 2)), (10.0, -10.0));
        // Neither knee bends backwards: the straighter one (20 degrees)
        // sets how far the moves go, and a pose past it is not tried.
        assert_eq!((list[0].lo, list[0].hi), (-30.0, 20.0));
        assert_eq!((list[1].lo, list[1].hi), (-20.0, 35.0));
        assert!(knees_hold(&authored, &spec));
        turn_group(moves[1], &mut spec, -40.0);
        assert!(!knees_hold(&authored, &spec));
        // The soles keep their angle through both moves; a thigh turned
        // on its own tips them, and that costs.
        let mut lifted = authored.clone();
        turn_group(moves[0], &mut lifted, -10.0);
        turn_group(moves[1], &mut lifted, 8.0);
        assert!(sole_cost(&authored, &lifted).abs() < 1e-4);
        slot_set(&Slot::Bone("leftUpperLeg".into(), 0), &mut lifted, &mut Params::new(), -95.0);
        assert!((sole_cost(&authored, &lifted) - 5.0 * SOLE_COST).abs() < 1e-3);
        // Moving the hips costs more than turning legs the way the user
        // did (44 mm of hips and 92 degrees, against a slide of 141 mm),
        // and past 5 cm every further millimetre costs twelve times as much.
        let hips = &list[aside];
        let turn = list.iter().find(|c| matches!(&c.slot, Slot::Bone(name, _) if name == "leftUpperLeg")).unwrap();
        assert_eq!(list[first_bone].unit_cost, TURN_COST * TRUNK_FACTOR, "the spine: a change of posture");
        assert!(away_cost(hips, 0.044) + away_cost(turn, 92.0) < away_cost(hips, 0.141));
        assert!((away_cost(hips, 0.05) - 0.05 * HIPS_COST).abs() < 1e-3 && (away_cost(hips, 0.15) - (0.05 + 0.1 * HIPS_FAR) * HIPS_COST).abs() < 1e-2);
        // ... and less than spreading one thigh 20 degrees.
        let spread_one = list.iter().find(|c| matches!(&c.slot, Slot::Bone(name, 2) if name == "leftUpperLeg")).unwrap();
        assert!(away_cost(hips, 0.044) < away_cost(spread_one, 20.0));
    }

    #[test]
    fn a_hips_knob_goes_past_its_range_and_takes_the_range_along() {
        let spec: PoseSpec = serde_json::from_value(serde_json::json!({ "row": 0, "hips": [0, "$seat", 0] })).unwrap();
        let mut values = Params::new();
        values.insert("seat".to_string(), 0.65);
        // The range an earlier fit left for a smaller body: one value.
        let list = controls(&spec, &values, |_| Some((0.65, 0.65)));
        let knob = list.iter().find(|c| c.slot == Slot::Knob("seat".into())).expect("the knob that sets the hips height is searched");
        assert!((knob.lo - (0.65 - HIPS_REACH)).abs() < 1e-6 && (knob.hi - (0.65 + HIPS_REACH)).abs() < 1e-6, "{} {}", knob.lo, knob.hi);
        // The range goes with the value, as wide as it was.
        let near = |a: (f32, f32), b: (f32, f32)| (a.0 - b.0).abs() < 1e-6 && (a.1 - b.1).abs() < 1e-6;
        assert!(near(range_with(0.64, 0.70, 0.75), (0.69, 0.75)));
        assert!(near(range_with(0.64, 0.70, 0.60), (0.60, 0.66)));
        assert!(near(range_with(0.65, 0.65, 0.75), (0.75, 0.75)));
        assert!(near(range_with(0.64, 0.70, 0.66), (0.64, 0.70)), "a value inside leaves it alone");
    }

    #[test]
    fn a_part_gets_out_at_its_own_joint_first() {
        let spec: PoseSpec = serde_json::from_value(serde_json::json!({
            "row": 0, "hips": [0, 0.5, 0.1],
            "bones": {
                "leftUpperLeg": [-80, 0, 0], "rightUpperLeg": [-80, 0, 0], "leftLowerLeg": [40, 0, 0], "rightLowerLeg": [40, 0, 0],
                "leftFoot": [10, 0, 0], "rightFoot": [10, 0, 0]
            }
        }))
        .unwrap();
        let list = controls(&spec, &Params::new(), |_| None);
        let wrong = |regions: &[&'static str]| Cost { total: 1.0, violation: 1.0, regions: regions.iter().copied().collect(), lost: [false; 4], push: None, terms: Vec::new() };
        // Only the left foot is in something: the moves of both legs are
        // not for that, the right leg is left alone, and the left one is
        // tried from the ankle up.
        let one = wrong(&["leftFoot"]);
        assert!(list.iter().filter(|c| matches!(c.slot, Slot::Group(_))).all(|c| !relevant(c, &one)));
        let tried: Vec<&str> = sweep_order(&list, &one)
            .into_iter()
            .filter(|k| relevant(&list[*k], &one))
            .filter_map(|k| match &list[k].slot {
                Slot::Bone(name, 0) => Some(name.as_str()),
                _ => None,
            })
            .collect();
        assert_eq!(tried, ["leftFoot", "leftLowerLeg", "leftUpperLeg"]);
        // Both thighs in the seat: the moves of both legs come first, and
        // bending the knees is not one of them (it moves no thigh).
        let both = wrong(&["leftUpperLeg", "rightUpperLeg"]);
        let order: Vec<usize> = sweep_order(&list, &both).into_iter().filter(|k| relevant(&list[*k], &both)).collect();
        assert!(matches!(&list[order[0]].slot, Slot::Group(parts) if parts[0].0 == "leftUpperLeg"));
        assert!(order.iter().all(|k| !matches!(&list[*k].slot, Slot::Group(parts) if parts[0].0 == "leftLowerLeg")));
    }

    #[test]
    fn thighs_on_the_cushion_do_not_seat_a_hovering_pelvis() {
        let s = seat(0.45);
        let hips = Region { bone: "hips", secondary: false };
        let thigh = Region { bone: "leftUpperLeg", secondary: false };
        let foot = Region { bone: "leftFoot", secondary: false };
        // The pelvis 8 cm over the cushion, the thigh sloping down onto it,
        // the foot on the ground.
        let skin = Skin::from_points(&[(Vec3::new(0.0, 0.53, 0.0), 0, hips), (Vec3::new(0.05, 0.55, 0.0), 0, hips), (Vec3::new(0.0, 0.45, 0.2), 0, thigh), (Vec3::new(0.0, 0.0, 0.5), 0, foot)]);
        let points = skin.posed(&[Mat4::IDENTITY]);
        let hover = support(&skin, &points, &[&s], true, 0.3, 1);
        assert!(!hover.ok, "{hover:?}");
        assert!((hover.seat_gap_mm.unwrap() - 80.0).abs() < 1.0 && hover.note.unwrap().contains("floats"));
    }

    #[test]
    fn timing_knobs_are_not_swept() {
        let spec: PoseSpec = serde_json::from_value(serde_json::json!({
            "row": 1, "hips": [0, "$height", "$back"], "bones": {"spine": ["$lean", 0, 0]},
            "loop": {"bones": {"head": [9, 0, 0]}, "period": "$every"}
        }))
        .unwrap();
        let keys: Vec<String> = pose_keys(&spec).into_iter().collect();
        assert_eq!(keys, ["back", "height", "lean"]);
    }
}
