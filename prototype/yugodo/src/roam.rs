//! Indoor roaming: background characters get up from their seats and walk
//! around a room on their own, the way people in a room do.
//!
//! A feature pack's `routines` give each character row a list of **stops**
//! (sit at the seat, browse the bookshelf, look out of a window, lean on the
//! sideboard, water the plant, watch the main character's monitor, go and
//! talk to someone…), each with a duration range and a weight. The window
//! works the rest out every frame, with no settings writes:
//!
//! - **choosing**: the next stop is picked at random by weight (not in
//!   order), never a spot another character is heading for; a "watch" stop
//!   is likelier when someone is already watching (people gather), a seat
//!   `with` another row likelier when that row is sitting there;
//! - **navigation**: an occupancy grid of the room built from the feature
//!   props near the floor (furniture, walls, seats) plus the main character,
//!   A* over it, then the path pulled straight where the line is free; a
//!   small extra cost keeps walkers out of the strip between the main
//!   character and the camera; characters slow down and step aside for
//!   each other and plan again when stuck;
//! - **walking**: a procedural walk cycle whose step length is worked out
//!   from the speed (the phase advances by distance walked, so feet do not
//!   slide), acceleration and braking, turning on the spot (with small
//!   steps) before setting off, hips bob, arm swing, head looking ahead and
//!   glancing at people;
//! - **sitting**: the row's feature pose (the seated activity: reading, tea…)
//!   blends in over ~0.6 s while the body slides from in front of the seat
//!   onto it, and out again when it gets up; props held in its hands
//!   (`attach: bone`) are hidden while it is away from the seat unless the
//!   routine `carry`s them;
//! - **social**: a `social` stop walks up to a free character (seated or
//!   standing) and chats: who talks alternates, the talker gestures and
//!   moves its mouth, the listener nods, both glance away now and then,
//!   sometimes they laugh together, one shows the other something or hands
//!   it over; walkers wave at people they pass, and everyone looks at the
//!   main character when she moves.

use glam::{Quat, Vec2, Vec3};
use rig::{HumanoidBone as B, HumanoidPose};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::feature::{Num, Params, Res};

pub const MAX_ROUTINES: usize = 8;
pub const MAX_STOPS: usize = 16;
/// Seconds to sit down or stand up.
pub const SIT_SECONDS: f32 = 0.65;
/// How far in front of the seat sitting down starts (metres).
const APPROACH: f32 = 0.45;
/// Grid cell (metres) and a walker's radius.
const CELL: f32 = 0.08;
const RADIUS: f32 = 0.2;

// ---------------------------------------------------------------------------
// The JSON.

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum StopKind {
    /// Stand around (idle shifts, looking about).
    #[default]
    Stand,
    /// Sit with the row's feature pose (its seated activity).
    Sit,
    /// Browse a shelf: scan it, reach up now and then.
    Browse,
    /// Look out of a window, hands behind the back.
    Window,
    /// Lean on furniture with one hand.
    Lean,
    /// Water a plant: arm out, head down.
    Water,
    /// Watch something (the main character's monitor), leaning in.
    Watch,
    /// Talk towards `look` (or the nearest character).
    Chat,
    /// Find a free character and go and talk to it.
    Social,
}

fn one() -> Num {
    Num::Value(1.0)
}

fn dur() -> [Num; 2] {
    [Num::Value(8.0), Num::Value(20.0)]
}

fn speed() -> Num {
    Num::Value(1.0)
}

fn yes() -> bool {
    true
}

/// One place to go and what to do there.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct StopSpec {
    #[serde(default)]
    pub kind: StopKind,
    /// World x, z of the spot. None: the row's own place (where its seat
    /// is) for `sit`, the current spot otherwise; ignored by `social`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub at: Option<[Num; 2]>,
    /// Facing (degrees, 0 = +Z, the character's own `yaw` convention).
    #[serde(default)]
    pub yaw: Num,
    /// Seconds there, picked between the two.
    #[serde(default = "dur")]
    pub dur: [Num; 2],
    /// How likely this stop is picked next (relative).
    #[serde(default = "one")]
    pub weight: Num,
    /// World point to look at there (window view, shelf, monitor).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub look: Option<[Num; 3]>,
    /// Another row this stop goes with: a seat beside it (sit and chat when
    /// it is sitting there), or who to talk to (`chat`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub with: Option<usize>,
    /// `sit` somewhere else than the home seat: how much higher (+) or
    /// lower that seat is than the home seat (metres).
    #[serde(default)]
    pub seat_dy: Num,
}

/// A character's day in the room.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct RoutineSpec {
    pub row: usize,
    pub stops: Vec<StopSpec>,
    /// Walking speed (m/s), 0.3–1.6.
    #[serde(default = "speed")]
    pub speed: Num,
    /// How sociable, 0–2: scales `social` stops and waving at people.
    #[serde(default = "one")]
    pub social: Num,
    /// Props `attach`ed to this character (`character`) stay at its seat
    /// while it walks about (true), or go with it (false).
    #[serde(default = "yes")]
    pub anchor_props: bool,
    /// Ids of props held in its hands (`attach: bone`) that it takes along;
    /// the others are left out of sight while it is away from the seat.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub carry: Vec<String>,
    /// Varies its random choices.
    #[serde(default)]
    pub seed: u32,
    /// Walkable area [x min, x max, z min, z max] (default: the room).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub area: Option<[f32; 4]>,
}

fn check_num(n: &Num, keys: &[String], what: &str) -> Res<()> {
    match n {
        Num::Value(v) if v.is_finite() => Ok(()),
        Num::Value(_) => Err(format!("{what}: not a finite number")),
        Num::Param(key) => {
            let key = key.strip_prefix('$').ok_or_else(|| format!("{what}: write a parameter as \"$key\""))?;
            if keys.iter().any(|k| k == key) { Ok(()) } else { Err(format!("{what}: no parameter {key}")) }
        }
    }
}

/// Check a feature's routines.
pub fn validate(list: &[RoutineSpec], keys: &[String]) -> Res<()> {
    if list.len() > MAX_ROUTINES {
        return Err(format!("at most {MAX_ROUTINES} routines"));
    }
    for r in list {
        let w = |f: &str| format!("routine for row {} {f}", r.row);
        if r.stops.is_empty() || r.stops.len() > MAX_STOPS {
            return Err(w(&format!("needs 1–{MAX_STOPS} stops")));
        }
        check_num(&r.speed, keys, &w("speed"))?;
        check_num(&r.social, keys, &w("social"))?;
        if let Some(a) = r.area
            && (a.iter().any(|v| !v.is_finite()) || a[1] - a[0] < 0.5 || a[3] - a[2] < 0.5 || a[1] - a[0] > 60.0 || a[3] - a[2] > 60.0)
        {
            return Err(w("area: [x min, x max, z min, z max], 0.5–60 m each way"));
        }
        for (i, s) in r.stops.iter().enumerate() {
            let w = |f: &str| w(&format!("stop {i} {f}"));
            for n in s.at.iter().flatten() {
                check_num(n, keys, &w("at"))?;
            }
            for n in s.look.iter().flatten() {
                check_num(n, keys, &w("look"))?;
            }
            for n in s.dur.iter().chain([&s.yaw, &s.weight, &s.seat_dy]) {
                check_num(n, keys, &w("number"))?;
            }
            if s.with == Some(r.row) {
                return Err(w("with: another row, not its own"));
            }
        }
    }
    Ok(())
}

/// A stop with its numbers read.
#[derive(Debug, Clone, PartialEq)]
pub struct Stop {
    pub kind: StopKind,
    pub at: Option<Vec2>,
    /// Radians.
    pub yaw: f32,
    pub dur: (f32, f32),
    pub weight: f32,
    pub look: Option<Vec3>,
    pub with: Option<usize>,
    pub seat_dy: f32,
}

/// A routine with its numbers read.
#[derive(Debug, Clone, PartialEq)]
pub struct Routine {
    pub row: usize,
    pub stops: Vec<Stop>,
    pub speed: f32,
    pub social: f32,
    pub anchor_props: bool,
    pub carry: Vec<String>,
    pub seed: u32,
    pub area: [f32; 4],
}

/// The room of the gaming-room set (10 x 6 m since the resize, see `target/room-resize.md`).
pub const ROOM: [f32; 4] = [-5.0, 5.0, -1.4, 4.6];

impl RoutineSpec {
    pub fn resolve(&self, p: &Params) -> Routine {
        let stops = self
            .stops
            .iter()
            .map(|s| {
                let (a, b) = (s.dur[0].get(p).max(0.5), s.dur[1].get(p).max(0.5));
                Stop {
                    kind: s.kind,
                    at: s.at.as_ref().map(|a| Vec2::new(a[0].get(p), a[1].get(p))),
                    yaw: s.yaw.get(p).to_radians(),
                    dur: (a.min(b), a.max(b)),
                    weight: s.weight.get(p).max(0.0),
                    look: s.look.as_ref().map(|l| Vec3::new(l[0].get(p), l[1].get(p), l[2].get(p))),
                    with: s.with,
                    seat_dy: s.seat_dy.get(p).clamp(-0.6, 0.6),
                }
            })
            .collect();
        Routine {
            row: self.row,
            stops,
            speed: self.speed.get(p).clamp(0.3, 1.6),
            social: self.social.get(p).clamp(0.0, 2.0),
            anchor_props: self.anchor_props,
            carry: self.carry.clone(),
            seed: self.seed,
            area: self.area.unwrap_or(ROOM),
        }
    }
}

// ---------------------------------------------------------------------------
// The room grid.

/// Walkable cells of the floor: a cell is blocked when a walker's centre
/// there would touch an obstacle.
#[derive(Debug, Clone, PartialEq)]
pub struct Grid {
    x0: f32,
    z0: f32,
    w: i32,
    h: i32,
    blocked: Vec<bool>,
}

/// An obstacle on the floor: a box from above (x/z min and max).
pub type Rect = [f32; 4];

impl Grid {
    pub fn new(area: [f32; 4]) -> Grid {
        let w = ((area[1] - area[0]) / CELL).ceil().max(1.0) as i32;
        let h = ((area[3] - area[2]) / CELL).ceil().max(1.0) as i32;
        let mut g = Grid { x0: area[0], z0: area[2], w, h, blocked: vec![false; (w * h) as usize] };
        // Keep off the edges of the area (the walls).
        for i in 0..w {
            for j in 0..h {
                let c = g.centre((i, j));
                if c.x - area[0] < RADIUS || area[1] - c.x < RADIUS || c.y - area[2] < RADIUS || area[3] - c.y < RADIUS * 0.5 {
                    g.blocked[(j * w + i) as usize] = true;
                }
            }
        }
        g
    }

    fn cell(&self, p: Vec2) -> (i32, i32) {
        (((p.x - self.x0) / CELL).floor() as i32, ((p.y - self.z0) / CELL).floor() as i32)
    }

    fn centre(&self, c: (i32, i32)) -> Vec2 {
        Vec2::new(self.x0 + (c.0 as f32 + 0.5) * CELL, self.z0 + (c.1 as f32 + 0.5) * CELL)
    }

    fn index(&self, c: (i32, i32)) -> Option<usize> {
        (c.0 >= 0 && c.1 >= 0 && c.0 < self.w && c.1 < self.h).then_some((c.1 * self.w + c.0) as usize)
    }

    pub fn free(&self, p: Vec2) -> bool {
        self.index(self.cell(p)).is_some_and(|i| !self.blocked[i])
    }

    /// Block everything within `pad` of the rectangle.
    pub fn block_rect(&mut self, r: Rect, pad: f32) {
        let (a, b) = (self.cell(Vec2::new(r[0] - pad, r[2] - pad)), self.cell(Vec2::new(r[1] + pad, r[3] + pad)));
        for i in a.0.max(0)..=b.0.min(self.w - 1) {
            for j in a.1.max(0)..=b.1.min(self.h - 1) {
                let c = self.centre((i, j));
                let dx = (r[0] - c.x).max(c.x - r[1]).max(0.0);
                let dz = (r[2] - c.y).max(c.y - r[3]).max(0.0);
                if dx * dx + dz * dz <= pad * pad {
                    self.blocked[(j * self.w + i) as usize] = true;
                }
            }
        }
    }

    pub fn block_disc(&mut self, at: Vec2, r: f32) {
        self.block_rect([at.x, at.x, at.y, at.y], r);
    }

    /// The free point nearest to `p` (rings of cells outwards).
    pub fn nearest_free(&self, p: Vec2) -> Option<Vec2> {
        if self.free(p) {
            return Some(p);
        }
        let c = self.cell(p);
        for ring in 1i32..40 {
            let mut best: Option<(f32, Vec2)> = None;
            for i in -ring..=ring {
                for j in -ring..=ring {
                    if i.abs() != ring && j.abs() != ring {
                        continue;
                    }
                    let n = (c.0 + i, c.1 + j);
                    if self.index(n).is_some_and(|k| !self.blocked[k]) {
                        let q = self.centre(n);
                        let d = q.distance_squared(p);
                        if best.is_none_or(|(b, _)| d < b) {
                            best = Some((d, q));
                        }
                    }
                }
            }
            if let Some((_, q)) = best {
                return Some(q);
            }
        }
        None
    }

    /// Whether the straight line a→b crosses only free cells.
    pub fn line_free(&self, a: Vec2, b: Vec2) -> bool {
        let steps = (a.distance(b) / (CELL * 0.5)).ceil().max(1.0) as i32;
        (0..=steps).all(|k| self.free(a.lerp(b, k as f32 / steps as f32)))
    }

    /// A* from `a` to `b` (8 neighbours), `extra` adds a cost per cell
    /// entered; then pulled straight where the line is free. Both ends are
    /// moved to the nearest free cell first.
    pub fn path(&self, a: Vec2, b: Vec2, extra: &dyn Fn(Vec2) -> f32) -> Option<Vec<Vec2>> {
        use std::cmp::Reverse;
        use std::collections::BinaryHeap;
        let start = self.nearest_free(a)?;
        let goal = self.nearest_free(b)?;
        let (s, g) = (self.cell(start), self.cell(goal));
        let n = self.blocked.len();
        let mut cost = vec![f32::INFINITY; n];
        let mut from = vec![usize::MAX; n];
        let mut open = BinaryHeap::new();
        let si = self.index(s)?;
        let gi = self.index(g)?;
        cost[si] = 0.0;
        let hcost = |c: (i32, i32)| -> f32 {
            let (dx, dz) = ((c.0 - g.0).abs() as f32, (c.1 - g.1).abs() as f32);
            (dx.max(dz) + (std::f32::consts::SQRT_2 - 1.0) * dx.min(dz)) * CELL
        };
        open.push(Reverse(((hcost(s) * 1000.0) as u64, si)));
        while let Some(Reverse((_, i))) = open.pop() {
            if i == gi {
                break;
            }
            let c = ((i as i32) % self.w, (i as i32) / self.w);
            for (dx, dz) in [(1, 0), (-1, 0), (0, 1), (0, -1), (1, 1), (1, -1), (-1, 1), (-1, -1)] {
                let nc = (c.0 + dx, c.1 + dz);
                let Some(ni) = self.index(nc) else { continue };
                if self.blocked[ni] {
                    continue;
                }
                // No cutting corners past a blocked cell.
                if dx != 0 && dz != 0 {
                    let side = |c2| self.index(c2).is_none_or(|k| self.blocked[k]);
                    if side((c.0 + dx, c.1)) || side((c.0, c.1 + dz)) {
                        continue;
                    }
                }
                let step = if dx != 0 && dz != 0 { std::f32::consts::SQRT_2 } else { 1.0 } * CELL;
                let nc_cost = cost[i] + step * (1.0 + extra(self.centre(nc)).max(0.0));
                if nc_cost < cost[ni] {
                    cost[ni] = nc_cost;
                    from[ni] = i;
                    open.push(Reverse((((nc_cost + hcost(nc)) * 1000.0) as u64, ni)));
                }
            }
        }
        if !cost[gi].is_finite() {
            return None;
        }
        let mut cells = vec![gi];
        while let Some(&last) = cells.last() {
            if last == si {
                break;
            }
            cells.push(from[last]);
        }
        cells.reverse();
        let mut raw: Vec<Vec2> = cells.iter().map(|&i| self.centre(((i as i32) % self.w, (i as i32) / self.w))).collect();
        raw[0] = start;
        if let Some(l) = raw.last_mut() {
            *l = goal;
        }
        // String pulling.
        let mut out = vec![raw[0]];
        let mut k = 0;
        while k + 1 < raw.len() {
            let mut far = k + 1;
            for j in (k + 1..raw.len()).rev() {
                if self.line_free(raw[k], raw[j]) {
                    far = j;
                    break;
                }
            }
            out.push(raw[far]);
            k = far;
        }
        if a.distance(start) > 1e-3 {
            out.insert(0, a);
        }
        Some(out)
    }
}

// ---------------------------------------------------------------------------
// What the animation does with it.

/// A short gesture on top of everything else.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Gesture {
    Wave,
    /// Talking with one hand (true: the left).
    Talk(bool),
    Nod,
    Laugh,
    /// Holding something up to show (a phone, a book).
    Show,
    /// Holding out the right hand to give something / the left to take it.
    Give,
    Take,
    /// Reaching up to a shelf.
    Reach,
}

/// One frame of a roaming character for the rig: how much of the seated
/// feature pose, the walk cycle, the activity at the stop and a gesture,
/// and where the head looks.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct Layer {
    /// Weight of the row's feature pose (sitting), 0..1.
    pub seat: f32,
    /// Seat height difference (metres), added to the seated hips.
    pub seat_dy: f32,
    /// Weight of the walk cycle, its phase (radians) and step length (m).
    pub walk: f32,
    pub phase: f32,
    pub step: f32,
    /// Walking speed now (m/s), for leaning forward.
    pub speed: f32,
    pub activity: Option<StopKind>,
    pub activity_weight: f32,
    /// Seconds at the activity (its own small motions).
    pub clock: f32,
    pub gesture: Option<Gesture>,
    pub gesture_weight: f32,
    pub gesture_clock: f32,
    /// Weight shift while standing, -1..1 (onto the left leg +).
    pub shift: f32,
    /// Head turn (radians, + to its left) and tilt (+ down), and weight.
    pub look_yaw: f32,
    pub look_pitch: f32,
    pub look_weight: f32,
    /// Expressions to add (name, weight).
    pub expressions: Vec<(&'static str, f32)>,
    /// Hide props held in its hands (away from the seat).
    pub hide_held: bool,
}

fn smooth(x: f32) -> f32 {
    let x = x.clamp(0.0, 1.0);
    x * x * (3.0 - 2.0 * x)
}

fn rx(a: f32) -> Quat {
    Quat::from_rotation_x(a)
}
fn ry(a: f32) -> Quat {
    Quat::from_rotation_y(a)
}
fn rz(a: f32) -> Quat {
    Quat::from_rotation_z(a)
}

fn blend(pose: &mut HumanoidPose, bones: &[(B, Quat)], w: f32) {
    if w <= 0.0 {
        return;
    }
    let w = w.min(1.0);
    for &(b, q) in bones {
        let now = pose.get(b).unwrap_or(Quat::IDENTITY);
        pose.set(b, now.slerp(q, w));
    }
}

/// Arms hanging at the sides (left, right upper arm), slightly forward.
fn arms_down(fwd_l: f32, fwd_r: f32) -> [(B, Quat); 4] {
    [
        (B::LeftUpperArm, rx(fwd_l) * rz(-1.22)),
        (B::RightUpperArm, rx(fwd_r) * rz(1.22)),
        (B::LeftLowerArm, ry(-0.22)),
        (B::RightLowerArm, ry(0.22)),
    ]
}

/// Pose `pose` (the motion's, standing) with the layer's activity, walk and
/// gesture. `leg` is the hips' rest height (metres), `rest` its rest
/// position. The seated pose and the head look are done by the caller.
pub fn pose_standing(pose: &mut HumanoidPose, l: &Layer, leg: f32) {
    let leg = leg.clamp(0.4, 1.4);
    let rest_hips = pose.hips_position.unwrap_or(Vec3::new(0.0, leg, 0.0));
    let mut hips = rest_hips;
    // Activity at the stop.
    if let (Some(kind), w) = (l.activity, l.activity_weight)
        && w > 0.0
    {
        let t = l.clock;
        let slow = (t * 0.7).sin();
        let bones: Vec<(B, Quat)> = match kind {
            StopKind::Window => vec![
                (B::LeftUpperArm, rx(0.45) * rz(-1.3)),
                (B::RightUpperArm, rx(0.45) * rz(1.3)),
                (B::LeftLowerArm, ry(1.0)),
                (B::RightLowerArm, ry(-1.0)),
                (B::Spine, rx(-0.03)),
            ],
            StopKind::Lean => vec![
                (B::RightUpperArm, rx(-0.55) * rz(1.15)),
                (B::RightLowerArm, ry(0.12)),
                (B::LeftUpperArm, rx(0.1) * rz(-1.25)),
                (B::LeftLowerArm, ry(-0.5)),
                (B::Spine, rx(0.1) * rz(-0.05)),
                (B::Hips, rz(0.05)),
                (B::LeftUpperLeg, rz(0.04)),
                (B::RightLowerLeg, rx(0.18)),
            ],
            StopKind::Water => vec![
                (B::RightUpperArm, rx(-0.75 + 0.05 * slow) * rz(1.15)),
                (B::RightLowerArm, ry(0.55)),
                (B::LeftUpperArm, rx(-0.2) * rz(-1.25)),
                (B::LeftLowerArm, ry(-0.6)),
                (B::Spine, rx(0.16)),
            ],
            StopKind::Watch => vec![
                (B::Spine, rx(0.14)),
                (B::Chest, rx(0.05)),
                (B::LeftUpperArm, rx(-0.35) * rz(-1.2)),
                (B::RightUpperArm, rx(-0.35) * rz(1.2)),
                (B::LeftLowerArm, ry(-1.35)),
                (B::RightLowerArm, ry(1.35)),
            ],
            StopKind::Browse => vec![(B::Spine, rx(0.04)), (B::LeftUpperArm, rx(-0.1) * rz(-1.2)), (B::LeftLowerArm, ry(-0.4))],
            StopKind::Chat | StopKind::Social | StopKind::Stand | StopKind::Sit => {
                arms_down(-0.05, -0.05).to_vec()
            }
        };
        blend(pose, &bones, w);
    }
    // Weight shift while standing.
    let stand = 1.0 - l.walk;
    if stand > 0.0 && l.shift != 0.0 {
        let s = l.shift * stand;
        let hq = pose.get(B::Hips).unwrap_or(Quat::IDENTITY);
        pose.set(B::Hips, rz(-0.035 * s) * hq);
        hips.x += 0.025 * s;
        // The free leg bends a little.
        let (free, k) = if s > 0.0 { (B::RightLowerLeg, s) } else { (B::LeftLowerLeg, -s) };
        let q = pose.get(free).unwrap_or(Quat::IDENTITY);
        pose.set(free, rx(0.16 * k) * q);
    }
    // Walk cycle.
    if l.walk > 0.0 {
        let w = l.walk.min(1.0);
        let step = l.step.clamp(0.0, leg * 1.2);
        let a = (step / (2.0 * leg)).clamp(0.0, 0.7).asin();
        let (s, c) = l.phase.sin_cos();
        // Thighs: negative X is forward; the left leg forward while sin > 0.
        let thigh_l = -a * s;
        let thigh_r = a * s;
        let knee_l = 0.06 + 1.5 * a * c.max(0.0) + 0.25 * a * (-c).max(0.0) * s.abs();
        let knee_r = 0.06 + 1.5 * a * (-c).max(0.0) + 0.25 * a * c.max(0.0) * s.abs();
        let arm = 0.9 * a + 0.05;
        let spd = (l.speed / 1.2).clamp(0.0, 1.2);
        let mut bones = vec![
            (B::LeftUpperLeg, rx(thigh_l)),
            (B::RightUpperLeg, rx(thigh_r)),
            (B::LeftLowerLeg, rx(knee_l)),
            (B::RightLowerLeg, rx(knee_r)),
            (B::LeftFoot, rx(-(thigh_l + knee_l) * 0.75)),
            (B::RightFoot, rx(-(thigh_r + knee_r) * 0.75)),
            (B::Hips, ry(0.12 * a * s) * rz(0.04 * a * s)),
            (B::Spine, rx(0.05 * spd) * ry(-0.08 * a * s)),
            (B::Chest, ry(-0.12 * a * s)),
            (B::Head, ry(0.05 * a * s)),
        ];
        bones.extend(arms_down(arm * s * 0.9 - 0.04, -arm * s * 0.9 - 0.04));
        let n = bones.len();
        bones[n - 2] = (B::LeftLowerArm, ry(-0.25 - 0.3 * a * (-s).max(0.0)));
        bones[n - 1] = (B::RightLowerArm, ry(0.25 + 0.3 * a * s.max(0.0)));
        blend(pose, &bones, w);
        // Legs apart lower the hips; up again over the standing leg.
        let drop = leg * (1.0 - (a * s.abs()).cos()) + 0.006 * (2.0 * l.phase).cos().abs() * spd;
        let walk_hips = Vec3::new(0.015 * a * s, leg - drop + 0.012 * spd * (2.0 * l.phase).cos(), 0.0);
        hips = hips.lerp(Vec3::new(walk_hips.x, walk_hips.y, rest_hips.z * 0.3), w);
    }
    pose.hips_position = Some(hips);
    // Gesture.
    if let (Some(g), w) = (l.gesture, l.gesture_weight)
        && w > 0.0
    {
        let t = l.gesture_clock;
        let bones: Vec<(B, Quat)> = match g {
            Gesture::Wave => vec![
                (B::RightUpperArm, rx(-0.25) * rz(-1.05)),
                (B::RightLowerArm, rz(-0.55 + 0.35 * (t * 9.0).sin())),
                (B::RightHand, rz(0.1 * (t * 9.0).sin())),
            ],
            Gesture::Talk(left) => {
                let beat = (t * 3.1).sin() * 0.18 + (t * 5.3).sin() * 0.08;
                if left {
                    vec![(B::LeftUpperArm, rx(-0.4 + beat * 0.5) * rz(-1.2)), (B::LeftLowerArm, ry(-1.25 - beat)), (B::LeftHand, rx(0.2 * beat))]
                } else {
                    vec![(B::RightUpperArm, rx(-0.4 + beat * 0.5) * rz(1.2)), (B::RightLowerArm, ry(1.25 + beat)), (B::RightHand, rx(0.2 * beat))]
                }
            }
            Gesture::Nod => vec![(B::Neck, rx(0.13 * (t * 7.0).sin().max(0.0)))],
            Gesture::Laugh => vec![
                (B::Chest, rx(-0.06 + 0.04 * (t * 13.0).sin())),
                (B::Head, rx(-0.12 + 0.05 * (t * 13.0).sin())),
                (B::RightUpperArm, rx(-0.35) * rz(1.15)),
                (B::RightLowerArm, ry(1.7)),
            ],
            Gesture::Show => vec![
                (B::RightUpperArm, rx(-0.75) * rz(1.15)),
                (B::RightLowerArm, ry(1.25)),
                (B::RightHand, rz(-0.6)),
            ],
            Gesture::Give => vec![(B::RightUpperArm, rx(-1.05) * rz(1.2)), (B::RightLowerArm, ry(0.25)), (B::RightHand, rz(-0.5))],
            Gesture::Take => vec![(B::LeftUpperArm, rx(-1.0) * rz(-1.2)), (B::LeftLowerArm, ry(-0.3)), (B::LeftHand, rz(0.5))],
            Gesture::Reach => vec![(B::RightUpperArm, rx(-1.9) * rz(1.25)), (B::RightLowerArm, ry(0.2)), (B::Spine, rx(-0.06))],
        };
        blend(pose, &bones, w);
    }
}

/// Mix the seated pose `seated` into `pose` by `w` (bones missing on one
/// side count as rest; hips positions missing count as standing at rest).
pub fn mix(pose: &mut HumanoidPose, seated: &HumanoidPose, w: f32, leg: f32) {
    if w <= 0.0 {
        return;
    }
    let w = w.min(1.0);
    for &b in B::ALL {
        let (a, s) = (pose.get(b), seated.get(b));
        if a.is_none() && s.is_none() {
            continue;
        }
        let q = a.unwrap_or(Quat::IDENTITY).slerp(s.unwrap_or(Quat::IDENTITY), w);
        pose.set(b, q);
    }
    let rest = Vec3::new(0.0, leg, 0.0);
    pose.hips_position = Some(pose.hips_position.unwrap_or(rest).lerp(seated.hips_position.unwrap_or(rest), w));
}

/// Turn the head towards where the layer looks (neck 40 %, head 60 %).
pub fn apply_look(pose: &mut HumanoidPose, l: &Layer) {
    if l.look_weight <= 0.0 {
        return;
    }
    let (y, p) = (l.look_yaw * l.look_weight, l.look_pitch * l.look_weight);
    for (b, share) in [(B::Neck, 0.4), (B::Head, 0.6)] {
        let q = pose.get(b).unwrap_or(Quat::IDENTITY);
        pose.set(b, ry(y * share) * rx(p * share) * q);
    }
}

// ---------------------------------------------------------------------------
// The running characters.

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Mode {
    Seated,
    Rising,
    Walking,
    Turning,
    Sitting,
    At,
}

impl Mode {
    fn name(self) -> &'static str {
        match self {
            Mode::Seated => "seated",
            Mode::Rising => "standing_up",
            Mode::Walking => "walking",
            Mode::Turning => "turning",
            Mode::Sitting => "sitting_down",
            Mode::At => "at_stop",
        }
    }
}

/// Where it is heading and what for.
#[derive(Debug, Clone, PartialEq)]
struct Goal {
    stop: Option<usize>,
    kind: StopKind,
    /// Where to walk to (in front of the seat when sitting).
    to: Vec2,
    yaw: f32,
    /// Sitting: the seat spot.
    seat: Option<Vec2>,
    seat_dy: f32,
    look: Option<Vec3>,
    with: Option<usize>,
    /// Seconds to stay.
    stay: f32,
}

#[derive(Debug, Clone, Copy, PartialEq)]
struct Social {
    partner: usize,
    /// The one who came over (drives who talks).
    visitor: bool,
    /// Whether this one is talking now.
    talking: bool,
    switch: f32,
    /// Seconds left (visitor) / until a gesture (both).
    left: f32,
    next: f32,
    gave: bool,
}

/// What one character tells another (applied next frame).
#[derive(Debug, Clone, Copy, PartialEq)]
enum Event {
    /// `from` comes over to talk for about `secs`.
    Join { from: usize, secs: f32 },
    /// The talk is over.
    Leave { from: usize },
    /// It is your turn to talk (or listen).
    Talk { talking: bool },
    /// `from` waved at you.
    Greet { from: usize },
    /// Laugh along (after `delay`).
    Laugh { delay: f32 },
    /// Do this gesture now (take what is handed over, look at what is shown).
    Gesture { g: Gesture, look_at: Option<usize> },
}

/// Another character as seen this frame.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Other {
    pub row: usize,
    pub pos: Vec2,
    pub yaw: f32,
    pub head: Vec3,
    pub moving: bool,
    pub seated: bool,
    pub free: bool,
    pub goal: Option<Vec2>,
    pub watching: bool,
}

#[derive(Debug, Clone)]
pub struct Roamer {
    pub row: usize,
    rng: u64,
    pos: Vec2,
    yaw: f32,
    speed: f32,
    home: (Vec2, f32),
    mode: Mode,
    t: f32,
    left: f32,
    goal: Option<Goal>,
    /// Sitting: where the slide starts / ends, and the seat facing.
    from: Vec2,
    seat: Vec2,
    seat_yaw: f32,
    seat_dy: f32,
    path: Vec<Vec2>,
    path_i: usize,
    stuck: f32,
    last_stop: Option<usize>,
    personal: f32,
    // Layer state.
    phase: f32,
    step: f32,
    walk_w: f32,
    seat_w: f32,
    act: Option<StopKind>,
    act_w: f32,
    clock: f32,
    shift: f32,
    shift_to: f32,
    shift_t: f32,
    look_yaw: f32,
    look_pitch: f32,
    look_w: f32,
    glance: Option<(Vec3, f32)>,
    glance_row: Option<(usize, f32)>,
    glance_wait: f32,
    pending_glance: Option<(f32, usize)>,
    gesture: Option<(Gesture, f32, f32)>,
    gesture_wait: Option<(f32, Gesture)>,
    social: Option<Social>,
    social_cool: f32,
    wave_cool: f32,
    laugh: f32,
    mouth: f32,
    face: Option<usize>,
    pub layer: Layer,
}

/// xorshift64: the next value in 0..1 (pet.rs uses it too).
pub(crate) fn rand(rng: &mut u64) -> f32 {
    *rng ^= *rng << 13;
    *rng ^= *rng >> 7;
    *rng ^= *rng << 17;
    ((*rng >> 40) as f32) / ((1u64 << 24) as f32)
}

pub(crate) fn range(rng: &mut u64, a: f32, b: f32) -> f32 {
    a + (b - a) * rand(rng)
}

pub(crate) fn forward(yaw: f32) -> Vec2 {
    Vec2::new(yaw.sin(), yaw.cos())
}

/// Where a character stands up to from a seat at `seat` facing `yaw`
/// (radians), and sits down from: the first free spot in front of the seat,
/// else to one side. Also read by the motion check (src/motion_check.rs),
/// which poses the slide between this spot and the seat.
pub fn approach_point(grid: &Grid, seat: Vec2, yaw: f32) -> Vec2 {
    for a in [0.0f32, 0.6, -0.6, 1.1, -1.1, 1.57, -1.57] {
        for d in [APPROACH, APPROACH + 0.15] {
            let p = seat + forward(yaw + a) * d;
            if grid.free(p) {
                return p;
            }
        }
    }
    grid.nearest_free(seat + forward(yaw) * APPROACH).unwrap_or(seat + forward(yaw) * APPROACH)
}

fn yaw_to(d: Vec2) -> f32 {
    d.x.atan2(d.y)
}

fn wrap(a: f32) -> f32 {
    crate::feature::wrap_angle(a)
}

impl Roamer {
    fn new(row: usize, seed: u32, home: (Vec2, f32), seated: bool) -> Roamer {
        let mut rng = 0x9E37_79B9_7F4A_7C15u64 ^ ((row as u64 + 1) * 0x1000_0001) ^ ((seed as u64) << 20);
        for _ in 0..4 {
            rand(&mut rng);
        }
        let left = range(&mut rng, 4.0, 14.0);
        let personal = range(&mut rng, 0.9, 1.1);
        Roamer {
            row,
            rng,
            pos: home.0,
            yaw: home.1,
            speed: 0.0,
            home,
            mode: if seated { Mode::Seated } else { Mode::At },
            t: 0.0,
            left,
            goal: None,
            from: home.0,
            seat: home.0,
            seat_yaw: home.1,
            seat_dy: 0.0,
            path: Vec::new(),
            path_i: 0,
            stuck: 0.0,
            last_stop: None,
            personal,
            phase: 0.0,
            step: 0.0,
            walk_w: 0.0,
            seat_w: if seated { 1.0 } else { 0.0 },
            act: None,
            act_w: 0.0,
            clock: 0.0,
            shift: 0.0,
            shift_to: 0.0,
            shift_t: 2.0,
            look_yaw: 0.0,
            look_pitch: 0.0,
            look_w: 0.0,
            glance: None,
            glance_row: None,
            glance_wait: 3.0 + row as f32,
            pending_glance: None,
            gesture: None,
            gesture_wait: None,
            social: None,
            social_cool: range(&mut rng, 6.0, 20.0),
            wave_cool: 4.0,
            laugh: 0.0,
            mouth: 0.0,
            face: None,
            layer: Layer::default(),
        }
    }

    /// Where it stands and its facing (radians).
    pub fn place(&self) -> (Vec2, f32) {
        (self.pos, self.yaw)
    }

    fn other(&self, head: Vec3) -> Other {
        Other {
            row: self.row,
            pos: self.pos,
            yaw: self.yaw,
            head,
            moving: matches!(self.mode, Mode::Walking | Mode::Turning | Mode::Rising | Mode::Sitting),
            seated: self.mode == Mode::Seated,
            free: self.social.is_none() && self.social_cool <= 0.0 && matches!(self.mode, Mode::Seated | Mode::At) && self.left > 4.0,
            goal: self.goal.as_ref().map(|g| g.seat.unwrap_or(g.to)),
            watching: self.mode == Mode::At && self.act == Some(StopKind::Watch),
        }
    }

    fn start_gesture(&mut self, g: Gesture, len: f32) {
        self.gesture = Some((g, 0.0, len));
    }
}

/// Inputs of one frame.
pub struct Frame<'a> {
    pub dt: f32,
    pub routines: &'a [Routine],
    /// Each row's own place (its seat): (x, z), yaw radians.
    pub homes: &'a [Option<(Vec2, f32)>],
    /// Each row's head now (world).
    pub heads: &'a [Option<Vec3>],
    /// The main character (row 0): feet and head, if shown.
    pub main: Option<(Vec2, Vec3)>,
    /// Whether the row has a feature pose (a seated activity).
    pub has_pose: &'a [bool],
}

/// All roaming characters of the window.
#[derive(Debug, Clone, Default)]
pub struct Roam {
    roamers: Vec<Roamer>,
    grid: Option<Grid>,
    grid_from: Vec<Rect>,
    main_seen: Option<Vec3>,
    main_still: f32,
}

impl Roam {
    pub fn is_empty(&self) -> bool {
        self.roamers.is_empty()
    }

    pub fn get(&self, row: usize) -> Option<&Roamer> {
        self.roamers.iter().find(|r| r.row == row)
    }

    /// New obstacles (feature props near the floor, x/z boxes); the grid is
    /// built again only when they changed. `main` is the main character's
    /// feet (kept clear).
    pub fn set_obstacles(&mut self, rects: Vec<Rect>, main: Option<Vec2>, area: [f32; 4]) {
        let mut key = rects.clone();
        if let Some(m) = main {
            key.push([m.x, m.x, m.y, m.y]);
        }
        key.push(area);
        let close = |a: &Rect, b: &Rect| a.iter().zip(b).all(|(x, y)| (x - y).abs() < 0.03);
        if self.grid.is_some() && key.len() == self.grid_from.len() && key.iter().zip(&self.grid_from).all(|(a, b)| close(a, b)) {
            return;
        }
        let mut g = Grid::new(area);
        for r in &rects {
            g.block_rect(*r, RADIUS);
        }
        if let Some(m) = main {
            g.block_disc(m, 0.35 + RADIUS);
        }
        self.grid = Some(g);
        self.grid_from = key;
    }

    pub fn grid(&self) -> Option<&Grid> {
        self.grid.as_ref()
    }

    /// Advance every routine by one frame.
    pub fn step(&mut self, f: &Frame) {
        let dt = f.dt.clamp(0.0, 0.1);
        // Characters with a routine (first routine per row wins); a row
        // without a place yet waits.
        let mut wanted: Vec<&Routine> = Vec::new();
        for r in f.routines {
            if r.row != 0 && !wanted.iter().any(|w| w.row == r.row) && f.homes.get(r.row).copied().flatten().is_some() {
                wanted.push(r);
            }
        }
        self.roamers.retain(|m| wanted.iter().any(|r| r.row == m.row));
        for r in &wanted {
            let home = f.homes[r.row].unwrap_or_default();
            match self.roamers.iter_mut().find(|m| m.row == r.row) {
                Some(m) => {
                    // The seat was moved by hand: start over there.
                    if m.home.0.distance(home.0) > 0.05 || wrap(m.home.1 - home.1).abs() > 0.05 {
                        let seated = f.has_pose.get(r.row).copied().unwrap_or(false);
                        *m = Roamer::new(r.row, r.seed, home, seated);
                    }
                }
                None => {
                    let seated = f.has_pose.get(r.row).copied().unwrap_or(false);
                    self.roamers.push(Roamer::new(r.row, r.seed, home, seated));
                }
            }
        }
        if self.roamers.is_empty() {
            return;
        }
        // Did the main character move?
        let mut main_moved = false;
        if let Some((_, head)) = f.main {
            if let Some(seen) = self.main_seen {
                if head.distance(seen) > 0.12 {
                    if self.main_still > 1.5 {
                        main_moved = true;
                    }
                    self.main_still = 0.0;
                    self.main_seen = Some(head);
                } else {
                    self.main_still += dt;
                }
            } else {
                self.main_seen = Some(head);
            }
        }
        let head_of = |row: usize, pos: Vec2| f.heads.get(row).copied().flatten().unwrap_or(Vec3::new(pos.x, 1.4, pos.y));
        let others: Vec<Other> = self.roamers.iter().map(|m| m.other(head_of(m.row, m.pos))).collect();
        let grid = self.grid.clone().unwrap_or_else(|| Grid::new(ROOM));
        let mut events: Vec<(usize, Event)> = Vec::new();
        for m in self.roamers.iter_mut() {
            let Some(r) = wanted.iter().find(|r| r.row == m.row) else { continue };
            let has_pose = f.has_pose.get(m.row).copied().unwrap_or(false);
            let ctx = Ctx { r, others: &others, grid: &grid, main: f.main, main_moved, has_pose, head_of: &head_of };
            m.step(&ctx, dt, &mut events);
        }
        for (to, ev) in events {
            if let Some(m) = self.roamers.iter_mut().find(|m| m.row == to) {
                m.receive(ev, &others);
            }
        }
    }

    /// For `GET /api/window`: each roaming character's state.
    pub fn status(&self) -> Value {
        let round = |v: f32| (v * 100.0).round() / 100.0;
        self.roamers
            .iter()
            .map(|m| {
                json!({
                    "row": m.row,
                    "mode": m.mode.name(),
                    "pos": [round(m.pos.x), round(m.pos.y)],
                    "yaw_deg": round(m.yaw.to_degrees()),
                    "speed": round(m.speed),
                    "activity": m.goal.as_ref().map(|g| format!("{:?}", g.kind).to_lowercase()),
                    "stop": m.goal.as_ref().and_then(|g| g.stop),
                    "seat_weight": round(m.seat_w),
                    "partner": m.social.map(|s| s.partner),
                    "gesture": m.gesture.map(|g| format!("{:?}", g.0).to_lowercase()),
                    "left_s": round(m.left),
                })
            })
            .collect::<Vec<_>>()
            .into()
    }
}

struct Ctx<'a> {
    r: &'a Routine,
    others: &'a [Other],
    grid: &'a Grid,
    main: Option<(Vec2, Vec3)>,
    main_moved: bool,
    has_pose: bool,
    head_of: &'a dyn Fn(usize, Vec2) -> Vec3,
}

impl Ctx<'_> {
    fn other(&self, row: usize) -> Option<&Other> {
        self.others.iter().find(|o| o.row == row)
    }
}

impl Roamer {
    fn receive(&mut self, ev: Event, others: &[Other]) {
        match ev {
            Event::Join { from, secs } => {
                self.social = Some(Social { partner: from, visitor: false, talking: false, switch: 99.0, left: secs, next: 1.5, gave: false });
                self.left = self.left.max(secs + 2.0);
                self.face = (self.mode == Mode::At).then_some(from);
            }
            Event::Leave { from } => {
                if self.social.is_some_and(|s| s.partner == from) {
                    self.end_social();
                }
            }
            Event::Talk { talking } => {
                if let Some(s) = &mut self.social {
                    s.talking = talking;
                }
            }
            Event::Greet { from } => {
                self.glance_row = Some((from, range(&mut self.rng, 1.2, 2.2)));
                if self.gesture.is_none() && self.mode != Mode::Seated && self.social.is_none() && rand(&mut self.rng) < 0.55 {
                    self.gesture_wait = Some((0.4, Gesture::Wave));
                } else if self.gesture.is_none() {
                    self.gesture_wait = Some((0.3, Gesture::Nod));
                }
            }
            Event::Laugh { delay } => {
                self.gesture_wait = Some((delay, Gesture::Laugh));
            }
            Event::Gesture { g, look_at } => {
                if let Some(row) = look_at
                    && let Some(o) = others.iter().find(|o| o.row == row)
                {
                    // Look at the other's hands.
                    let p = o.pos + forward(o.yaw) * 0.35;
                    self.glance = Some((Vec3::new(p.x, o.head.y - 0.45, p.y), 1.8));
                }
                if g == Gesture::Take && self.mode == Mode::At {
                    self.start_gesture(g, 1.8);
                } else if g != Gesture::Take && self.gesture.is_none() {
                    self.start_gesture(g, d_gesture_len(g).1);
                }
            }
        }
    }

    fn end_social(&mut self) {
        self.social = None;
        self.face = None;
        self.social_cool = range(&mut self.rng, 20.0, 40.0);
        if self.mode == Mode::At {
            self.left = self.left.min(range(&mut self.rng, 1.0, 4.0));
        }
    }

    fn step(&mut self, c: &Ctx, dt: f32, ev: &mut Vec<(usize, Event)>) {
        self.t += dt;
        self.clock += dt;
        self.social_cool = (self.social_cool - dt).max(0.0);
        self.wave_cool = (self.wave_cool - dt).max(0.0);
        let mut want_walk = false;
        let mut target_step = 0.0;
        match self.mode {
            Mode::Seated => {
                self.seat_w = (self.seat_w + dt / SIT_SECONDS).min(1.0);
                if self.social.is_none_or(|s| s.visitor) {
                    self.left -= dt;
                }
                if self.left <= 0.0 {
                    match self.social {
                        None => self.choose(c, ev),
                        Some(s) if s.visitor => {
                            ev.push((s.partner, Event::Leave { from: self.row }));
                            self.end_social();
                            self.choose(c, ev);
                        }
                        // Someone came over: stay until they leave.
                        Some(_) => self.left = 2.0,
                    }
                }
            }
            Mode::Rising => {
                let u = smooth(self.t / SIT_SECONDS);
                self.seat_w = 1.0 - u;
                self.pos = self.seat.lerp(self.from, u);
                if self.t >= SIT_SECONDS {
                    self.seat_w = 0.0;
                    self.plan(c);
                }
            }
            Mode::Walking => {
                want_walk = true;
                target_step = self.walk(c, dt, ev);
            }
            Mode::Turning => {
                want_walk = true;
                let goal_yaw = self.goal.as_ref().map_or(self.yaw, |g| g.yaw);
                let err = wrap(goal_yaw - self.yaw);
                let rate = 2.6 * dt;
                self.yaw = wrap(self.yaw + err.clamp(-rate, rate));
                self.speed = 0.0;
                target_step = if err.abs() > 0.05 { 0.14 } else { 0.0 };
                self.phase += std::f32::consts::PI * 1.6 * dt;
                if err.abs() < 0.05 {
                    self.arrive(c, ev);
                }
            }
            Mode::Sitting => {
                let u = smooth(self.t / SIT_SECONDS);
                self.seat_w = u;
                self.pos = self.from.lerp(self.seat, u);
                if self.t >= SIT_SECONDS {
                    self.pos = self.seat;
                    self.mode = Mode::Seated;
                    self.t = 0.0;
                    // A seat beside someone sitting there: talk.
                    if let Some(w) = self.goal.as_ref().and_then(|g| g.with)
                        && let Some(o) = c.other(w)
                        && o.seated
                        && o.pos.distance(self.pos) < 2.5
                        && self.social.is_none()
                    {
                        let secs = self.left.min(range(&mut self.rng, 10.0, 20.0));
                        self.social = Some(Social { partner: w, visitor: true, talking: true, switch: 2.5, left: secs, next: 1.0, gave: false });
                        ev.push((w, Event::Join { from: self.row, secs }));
                    }
                }
            }
            Mode::At => {
                self.left -= dt;
                // Face a partner that came over.
                if let Some(o) = self.face.and_then(|row| c.other(row)) {
                    let want = yaw_to(o.pos - self.pos);
                    let err = wrap(want - self.yaw);
                    if err.abs() > 0.35 {
                        let rate = 2.2 * dt;
                        self.yaw = wrap(self.yaw + err.clamp(-rate, rate));
                        want_walk = true;
                        target_step = 0.12;
                        self.phase += std::f32::consts::PI * 1.6 * dt;
                    }
                }
                if self.left <= 0.0 {
                    match self.social {
                        None => self.choose(c, ev),
                        Some(s) if s.visitor => {
                            ev.push((s.partner, Event::Leave { from: self.row }));
                            self.end_social();
                            self.choose(c, ev);
                        }
                        Some(_) => self.left = 2.0,
                    }
                }
            }
        }
        self.social_step(c, dt, ev);
        self.layer(c, dt, want_walk, target_step);
    }

    /// Pick the next stop and set off.
    fn choose(&mut self, c: &Ctx, ev: &mut Vec<(usize, Event)>) {
        let stops = &c.r.stops;
        // A spot someone is at or heading for (a seat beside someone: only
        // the very same spot).
        let taken = |p: Vec2, near: f32| {
            c.others.iter().any(|o| o.row != self.row && (o.goal.is_some_and(|g| g.distance(p) < near) || o.pos.distance(p) < near.min(0.45)))
        };
        let free_partners: Vec<&Other> = c.others.iter().filter(|o| o.row != self.row && o.free).collect();
        let watching = c.others.iter().any(|o| o.row != self.row && o.watching);
        let weights: Vec<f32> = stops
            .iter()
            .enumerate()
            .map(|(i, s)| {
                if Some(i) == self.last_stop && stops.len() > 1 {
                    return 0.0;
                }
                let mut w = s.weight;
                match s.kind {
                    StopKind::Social => {
                        if free_partners.is_empty() || self.social_cool > 0.0 {
                            return 0.0;
                        }
                        w *= c.r.social;
                    }
                    StopKind::Sit => {
                        if s.at.is_some() && !c.has_pose {
                            return 0.0;
                        }
                        if let Some(o) = s.with.and_then(|row| c.other(row)) {
                            w *= if o.seated { 3.0 } else { 0.3 };
                        }
                    }
                    StopKind::Watch if watching => w *= 3.0,
                    _ => {}
                }
                let spot = match s.kind {
                    StopKind::Sit => Some(s.at.unwrap_or(self.home.0)),
                    StopKind::Social => None,
                    _ => s.at,
                };
                let near = if s.kind == StopKind::Sit && s.with.is_some() { 0.38 } else { 0.55 };
                if spot.is_some_and(|p| taken(p, near)) {
                    return 0.0;
                }
                w
            })
            .collect();
        let total: f32 = weights.iter().sum();
        let pick = if total > 0.0 {
            let mut x = rand(&mut self.rng) * total;
            let mut pick = weights.len() - 1;
            for (i, w) in weights.iter().enumerate() {
                if *w > 0.0 && x < *w {
                    pick = i;
                    break;
                }
                x -= w;
            }
            Some(pick)
        } else {
            None
        };
        let goal = match pick.map(|i| (i, &stops[i])) {
            None => Goal { stop: None, kind: StopKind::Stand, to: self.pos, yaw: self.yaw, seat: None, seat_dy: 0.0, look: None, with: None, stay: range(&mut self.rng, 2.0, 5.0) },
            Some((i, s)) => {
                let stay = range(&mut self.rng, s.dur.0, s.dur.1);
                match s.kind {
                    StopKind::Sit => {
                        let (seat, yaw) = match s.at {
                            Some(at) => (at, s.yaw),
                            None => self.home,
                        };
                        let to = self.approach(c.grid, seat, yaw);
                        Goal { stop: Some(i), kind: StopKind::Sit, to, yaw, seat: Some(seat), seat_dy: if s.at.is_some() { s.seat_dy } else { 0.0 }, look: s.look, with: s.with, stay }
                    }
                    StopKind::Social => {
                        // The nearest free character, a bit at random.
                        let mut best: Option<(f32, &Other)> = None;
                        for o in &free_partners {
                            let d = o.pos.distance(self.pos) * range(&mut self.rng, 0.6, 1.4);
                            if best.is_none_or(|(b, _)| d < b) {
                                best = Some((d, o));
                            }
                        }
                        let o = best.map(|(_, o)| *o).expect("free partner");
                        let side = if rand(&mut self.rng) < 0.5 { -1.0 } else { 1.0 };
                        let spot = if o.seated {
                            // In front of it, a little to one side, facing it.
                            let f = forward(o.yaw);
                            o.pos + f * 0.85 + Vec2::new(f.y, -f.x) * 0.35 * side
                        } else {
                            let d = (self.pos - o.pos).normalize_or(forward(o.yaw));
                            o.pos + Vec2::from_angle(0.3 * side).rotate(d) * 0.95
                        };
                        let to = c.grid.nearest_free(spot).unwrap_or(spot);
                        let yaw = yaw_to(o.head.truncate_xz() - to);
                        let secs = stay;
                        self.social = Some(Social { partner: o.row, visitor: true, talking: true, switch: range(&mut self.rng, 2.0, 4.0), left: secs, next: 1.2, gave: false });
                        ev.push((o.row, Event::Join { from: self.row, secs: secs + o.pos.distance(self.pos) / c.r.speed + 3.0 }));
                        Goal { stop: Some(i), kind: StopKind::Social, to, yaw, seat: None, seat_dy: 0.0, look: None, with: Some(o.row), stay }
                    }
                    kind => {
                        let at = s.at.unwrap_or(self.pos);
                        let to = c.grid.nearest_free(at).unwrap_or(at);
                        Goal { stop: Some(i), kind, to, yaw: s.yaw, seat: None, seat_dy: 0.0, look: s.look, with: s.with, stay }
                    }
                }
            }
        };
        self.last_stop = goal.stop;
        // Staying on the seat it is on: just stay longer.
        if self.mode == Mode::Seated && goal.seat.is_some_and(|s| s.distance(self.pos) < 0.05) {
            self.left = goal.stay;
            self.goal = Some(goal);
            return;
        }
        self.goal = Some(goal);
        if self.mode == Mode::Seated {
            // Stand up first, forward off the seat.
            self.from = self.approach(c.grid, self.pos, self.yaw);
            self.seat = self.pos;
            self.mode = Mode::Rising;
            self.t = 0.0;
        } else {
            self.plan(c);
        }
    }

    /// A free place to stand up to / sit down from: in front of the seat,
    /// else to one side.
    fn approach(&self, grid: &Grid, seat: Vec2, yaw: f32) -> Vec2 {
        approach_point(grid, seat, yaw)
    }

    fn plan(&mut self, c: &Ctx) {
        let Some(goal) = &self.goal else { return };
        let to = goal.to;
        let path = self.path_to(c, to, false);
        self.path = path.unwrap_or_else(|| vec![self.pos, to]);
        self.path_i = 1.min(self.path.len() - 1);
        self.mode = Mode::Walking;
        self.t = 0.0;
        self.stuck = 0.0;
    }

    fn path_to(&self, c: &Ctx, to: Vec2, others_block: bool) -> Option<Vec<Vec2>> {
        let others: Vec<Vec2> = c.others.iter().filter(|o| o.row != self.row && (!o.moving || others_block)).map(|o| o.pos).collect();
        let main = c.main.map(|m| m.0);
        let extra = |p: Vec2| {
            let mut e = 0.0;
            for o in &others {
                let d = o.distance(p);
                if others_block && d < 0.42 {
                    e += f32::INFINITY;
                } else if d < 0.55 {
                    e += if others_block { 60.0 } else { 6.0 } * (1.0 - d / 0.55);
                }
            }
            // Out of the strip between the main character and the camera.
            if let Some(m) = main
                && p.y > m.y + 0.3
                && (p.x - m.x).abs() < 0.5
            {
                e += 3.0;
            }
            e
        };
        c.grid.path(self.pos, to, &extra)
    }

    /// Follow the path; returns the step length for the walk cycle.
    fn walk(&mut self, c: &Ctx, dt: f32, ev: &mut Vec<(usize, Event)>) -> f32 {
        // Partner gone while walking over: give up.
        if let Some(s) = self.social
            && s.visitor
            && c.other(s.partner).is_none_or(|o| o.moving && !o.seated && o.pos.distance(self.goal.as_ref().map_or(o.pos, |g| g.to)) > 1.4)
        {
            ev.push((s.partner, Event::Leave { from: self.row }));
            self.end_social();
            self.goal = Some(Goal { stop: None, kind: StopKind::Stand, to: self.pos, yaw: self.yaw, seat: None, seat_dy: 0.0, look: None, with: None, stay: 2.0 });
            self.path = vec![self.pos];
            self.path_i = 0;
        }
        let end = *self.path.last().unwrap_or(&self.pos);
        // Next corner once it is close, or the one after is in plain view.
        while self.path_i + 1 < self.path.len()
            && (self.pos.distance(self.path[self.path_i]) < 0.1 || c.grid.line_free(self.pos, self.path[self.path_i + 1]))
        {
            self.path_i += 1;
        }
        let aim = self.path.get(self.path_i).copied().unwrap_or(end);
        let mut remaining = self.pos.distance(aim);
        for w in self.path.windows(2).skip(self.path_i) {
            remaining += w[0].distance(w[1]);
        }
        if remaining < 0.04 {
            self.speed = 0.0;
            self.mode = Mode::Turning;
            self.t = 0.0;
            return 0.0;
        }
        let d = aim - self.pos;
        let want = yaw_to(d);
        let err = wrap(want - self.yaw);
        let turn_rate = if self.speed < 0.25 { 2.8 } else { 3.6 };
        self.yaw = wrap(self.yaw + err.clamp(-turn_rate * dt, turn_rate * dt));
        let vmax = c.r.speed * self.personal;
        let mut v = if err.abs() > 0.9 { 0.0 } else { vmax * err.cos().max(0.0).powf(2.0) };
        v = v.min((2.0 * 1.0 * remaining).sqrt());
        // Make way for others.
        let f = forward(self.yaw);
        let mut side = 0.0;
        for o in c.others.iter().filter(|o| o.row != self.row) {
            let to = o.pos - self.pos;
            let dist = to.length();
            if dist < 1.0 && dist > 1e-3 {
                let ahead = f.dot(to / dist);
                if ahead > 0.3 {
                    // Creep past a lower row that is moving too (no deadlock);
                    // never into someone standing or sitting.
                    v *= ((dist - 0.45) / 0.5).clamp(0.0, 1.0).max(if o.moving && o.row < self.row { 0.15 } else { 0.0 });
                    side += f.perp_dot(to).signum() * (1.0 - dist);
                }
            }
        }
        if let Some((m, _)) = c.main {
            let dist = m.distance(self.pos);
            if dist < 0.9 && f.dot((m - self.pos).normalize_or_zero()) > 0.3 {
                v *= ((dist - 0.55) / 0.35).clamp(0.15, 1.0);
            }
        }
        self.yaw = wrap(self.yaw + side * 0.9 * dt);
        let accel = if v > self.speed { 1.2 } else { 2.2 };
        self.speed += (v - self.speed).clamp(-accel * dt, accel * dt);
        let step = forward(self.yaw) * self.speed * dt;
        let next = self.pos + step;
        if c.grid.free(next) || !c.grid.free(self.pos) {
            self.pos = next;
        } else if c.grid.free(self.pos + Vec2::new(step.x, 0.0)) {
            // Slide along what is in the way.
            self.pos.x += step.x;
        } else if c.grid.free(self.pos + Vec2::new(0.0, step.y)) {
            self.pos.y += step.y;
        } else {
            self.speed *= 0.5;
        }
        // Stuck: plan again, around the others this time.
        if self.speed < 0.08 && err.abs() < 0.9 {
            self.stuck += dt;
            if self.stuck > 1.8 {
                self.stuck = 0.0;
                let to = self.goal.as_ref().map_or(end, |g| g.to);
                if let Some(p) = self.path_to(c, to, true) {
                    self.path = p;
                    self.path_i = 1.min(self.path.len() - 1);
                }
            }
        } else {
            self.stuck = 0.0;
        }
        // Wave at someone met on the way.
        if self.wave_cool <= 0.0 && self.gesture.is_none() {
            for o in c.others.iter().filter(|o| o.row != self.row) {
                let to = o.pos - self.pos;
                if to.length() < 3.0 && f.dot(to.normalize_or_zero()) > 0.5 && self.social.is_none_or(|s| s.partner != o.row) {
                    self.wave_cool = range(&mut self.rng, 25.0, 50.0);
                    if rand(&mut self.rng) < 0.55 * c.r.social.min(1.5) {
                        let g = if self.speed > 0.2 && rand(&mut self.rng) < 0.5 { Gesture::Nod } else { Gesture::Wave };
                        self.start_gesture(g, 1.6);
                        self.glance_row = Some((o.row, 1.8));
                        ev.push((o.row, Event::Greet { from: self.row }));
                    }
                    break;
                }
            }
        }
        // Step length from speed: about 1.2 + 0.5·v steps a second, the
        // phase advances by distance walked (no sliding).
        let cadence = 1.2 + 0.5 * self.speed;
        let len = self.speed / cadence;
        if len > 0.02 {
            self.phase += std::f32::consts::PI * self.speed * dt / len;
        } else if err.abs() > 0.05 {
            // Turning on the spot: small steps.
            self.phase += std::f32::consts::PI * 1.6 * dt;
            return 0.12;
        }
        len
    }

    fn arrive(&mut self, c: &Ctx, ev: &mut Vec<(usize, Event)>) {
        let Some(goal) = self.goal.clone() else {
            self.mode = Mode::At;
            return;
        };
        self.t = 0.0;
        self.clock = 0.0;
        if let Some(seat) = goal.seat {
            self.from = self.pos;
            self.seat = seat;
            self.seat_yaw = goal.yaw;
            self.seat_dy = goal.seat_dy;
            self.mode = Mode::Sitting;
            self.left = goal.stay;
        } else {
            self.mode = Mode::At;
            self.left = goal.stay;
            self.act = Some(goal.kind);
            if let Some(s) = &mut self.social
                && s.visitor
            {
                s.left = goal.stay;
                ev.push((s.partner, Event::Talk { talking: false }));
            }
            let _ = c;
        }
    }

    /// Talking, gestures and laughs while in a social.
    fn social_step(&mut self, c: &Ctx, dt: f32, ev: &mut Vec<(usize, Event)>) {
        let Some(mut s) = self.social else { return };
        let Some(o) = c.other(s.partner) else {
            self.end_social();
            return;
        };
        let together = o.pos.distance(self.pos) < 1.6 && matches!(self.mode, Mode::At | Mode::Seated);
        if !together {
            return;
        }
        if s.visitor {
            s.left -= dt;
            s.switch -= dt;
            if s.switch <= 0.0 {
                s.talking = !s.talking;
                s.switch = range(&mut self.rng, 2.0, 5.0);
                ev.push((s.partner, Event::Talk { talking: !s.talking }));
            }
            if s.left <= 0.0 {
                self.left = 0.0;
            }
        }
        s.next -= dt;
        if s.next <= 0.0 && self.gesture.is_none() {
            s.next = range(&mut self.rng, 1.5, 4.0);
            let x = rand(&mut self.rng);
            let can_arms = self.mode == Mode::At;
            if s.talking {
                if x < 0.12 {
                    self.start_gesture(Gesture::Laugh, 1.6);
                    ev.push((s.partner, Event::Laugh { delay: range(&mut self.rng, 0.1, 0.4) }));
                } else if x < 0.22 && can_arms {
                    self.start_gesture(Gesture::Show, 2.4);
                    ev.push((s.partner, Event::Gesture { g: Gesture::Nod, look_at: Some(self.row) }));
                } else if x < 0.3 && can_arms && !s.gave && s.visitor {
                    s.gave = true;
                    self.start_gesture(Gesture::Give, 1.8);
                    ev.push((s.partner, Event::Gesture { g: Gesture::Take, look_at: Some(self.row) }));
                } else if can_arms {
                    let left = rand(&mut self.rng) < 0.4;
                    let len = range(&mut self.rng, 1.2, 2.6);
                    self.start_gesture(Gesture::Talk(left), len);
                }
            } else if x < 0.5 {
                self.start_gesture(Gesture::Nod, 1.0);
            } else if x < 0.75 {
                // Glance away for a moment.
                let away = self.yaw + range(&mut self.rng, -1.2, 1.2);
                let p = self.pos + forward(away) * 3.0;
                self.glance = Some((Vec3::new(p.x, 1.3, p.y), range(&mut self.rng, 0.8, 1.6)));
            }
        }
        self.social = Some(s);
    }

    /// Smooth everything into this frame's layer.
    fn layer(&mut self, c: &Ctx, dt: f32, walking: bool, target_step: f32) {
        let k = |rate: f32| 1.0 - (-dt * rate).exp();
        self.walk_w += ((if walking { 1.0 } else { 0.0 }) - self.walk_w) * k(if walking { 10.0 } else { 5.0 });
        self.step += (target_step - self.step) * k(20.0);
        let at = self.mode == Mode::At;
        self.act_w += ((if at { 1.0 } else { 0.0 }) - self.act_w) * k(2.5);
        if !at && self.act_w < 0.01 {
            self.act = None;
        }
        // Weight shift every few seconds while standing.
        self.shift_t -= dt;
        if self.shift_t <= 0.0 {
            self.shift_t = range(&mut self.rng, 3.0, 8.0);
            self.shift_to = range(&mut self.rng, -1.0, 1.0);
        }
        self.shift += (self.shift_to - self.shift) * k(1.5);
        // Gesture clock.
        if let Some((d, g)) = self.gesture_wait {
            let d = d - dt;
            if d <= 0.0 {
                self.gesture_wait = None;
                if self.gesture.is_none() {
                    self.start_gesture(g, d_gesture_len(g).1);
                }
            } else {
                self.gesture_wait = Some((d, g));
            }
        }
        let mut gesture_weight = 0.0;
        if let Some((g, t, len)) = self.gesture {
            let t = t + dt;
            if t >= len {
                self.gesture = None;
            } else {
                self.gesture = Some((g, t, len));
                gesture_weight = smooth(t / 0.35).min(smooth((len - t) / 0.35));
            }
        }
        // Seated arms belong to the activity: only head gestures there.
        if self.mode == Mode::Seated && !matches!(self.gesture, Some((Gesture::Nod | Gesture::Laugh, ..))) {
            gesture_weight *= 1.0 - self.seat_w;
        }
        if matches!(self.gesture, Some((Gesture::Laugh, ..))) {
            self.laugh = 1.6;
        }
        self.laugh = (self.laugh - dt).max(0.0);
        // Where to look.
        if let Some((p, t)) = self.glance {
            self.glance = (t > dt).then_some((p, t - dt));
        }
        if let Some((row, t)) = self.glance_row {
            self.glance_row = (t > dt).then_some((row, t - dt));
        }
        if c.main_moved && self.pending_glance.is_none() && rand(&mut self.rng) < 0.25 {
            self.pending_glance = Some((range(&mut self.rng, 0.1, 0.8), 0));
        }
        if let Some((d, row)) = self.pending_glance {
            if d <= dt {
                self.pending_glance = None;
                if row == 0
                    && let Some((_, head)) = c.main
                {
                    self.glance = Some((head, range(&mut self.rng, 1.5, 3.0)));
                }
            } else {
                self.pending_glance = Some((d - dt, row));
            }
        }
        // Now and then look at someone near.
        self.glance_wait -= dt;
        if self.glance_wait <= 0.0 {
            self.glance_wait = range(&mut self.rng, 5.0, 12.0);
            let near: Vec<&Other> = c.others.iter().filter(|o| o.row != self.row && o.pos.distance(self.pos) < 4.0).collect();
            if !near.is_empty() && rand(&mut self.rng) < 0.6 {
                let o = near[(rand(&mut self.rng) * near.len() as f32) as usize % near.len()];
                self.glance_row = Some((o.row, range(&mut self.rng, 1.0, 2.5)));
            } else if let Some((_, head)) = c.main.filter(|_| rand(&mut self.rng) < 0.15) {
                self.glance = Some((head, range(&mut self.rng, 1.0, 2.0)));
            }
        }
        let my_head = (c.head_of)(self.row, self.pos);
        let partner_head = self.social.and_then(|s| c.other(s.partner)).map(|o| o.head);
        let goal_look = self.goal.as_ref().and_then(|g| g.look).filter(|_| self.mode == Mode::At);
        let watch_main = (self.mode == Mode::At && self.act == Some(StopKind::Watch)).then(|| c.main.map(|m| m.1)).flatten();
        let browse = (self.mode == Mode::At && self.act == Some(StopKind::Browse)).then(|| {
            let f = forward(self.yaw);
            let side = Vec2::new(f.y, -f.x) * (self.clock * 0.45).sin() * 0.5;
            let p = self.pos + f * 0.7 + side;
            Vec3::new(p.x, my_head.y - 0.2 + 0.45 * (self.clock * 0.23).sin(), p.y)
        });
        let ahead = (self.mode == Mode::Walking).then(|| {
            let p = self.path.get(self.path_i).copied().unwrap_or(self.pos);
            let d = (p - self.pos).normalize_or(forward(self.yaw));
            let q = self.pos + d * 2.5;
            Vec3::new(q.x, my_head.y - 0.25, q.y)
        });
        let glance_row = self.glance_row.and_then(|(row, _)| c.other(row)).map(|o| o.head);
        let chat_with = (self.mode == Mode::At && self.act == Some(StopKind::Chat))
            .then(|| self.goal.as_ref().and_then(|g| g.with).and_then(|row| c.other(row)).map(|o| o.head))
            .flatten();
        let target = self.glance.map(|g| g.0).or(glance_row).or(partner_head).or(chat_with).or(browse).or(goal_look).or(watch_main).or(ahead);
        let (mut yaw, mut pitch, mut weight) = (0.0, 0.0, 0.0);
        if let Some(t) = target {
            let d = t - my_head;
            let flat = Vec2::new(d.x, d.z);
            let rel = wrap(yaw_to(flat) - self.yaw);
            if rel.abs() < 1.9 && flat.length() > 0.2 {
                yaw = rel.clamp(-1.15, 1.15);
                pitch = (-d.y).atan2(flat.length()).clamp(-0.45, 0.55);
                weight = if self.mode == Mode::Seated { 0.75 } else { 1.0 };
            }
        }
        let kl = k(4.0);
        self.look_yaw += (yaw - self.look_yaw) * kl;
        self.look_pitch += (pitch - self.look_pitch) * kl;
        self.look_w += (weight - self.look_w) * k(3.0);
        // Mouth while talking, happy while laughing, relaxed in company.
        let talking = self.social.is_some_and(|s| s.talking) && matches!(self.mode, Mode::At | Mode::Seated);
        let mouth = if talking { (0.5 + 0.5 * (self.clock * 11.0).sin() * (self.clock * 3.7).sin().abs()).clamp(0.0, 1.0) * 0.45 } else { 0.0 };
        self.mouth += (mouth - self.mouth) * k(18.0);
        let mut expressions = Vec::new();
        if self.mouth > 0.02 {
            expressions.push(("aa", self.mouth));
        }
        if self.laugh > 0.0 {
            expressions.push(("happy", 0.75 * smooth(self.laugh / 0.4)));
        } else if self.social.is_some() {
            expressions.push(("relaxed", 0.3));
        }
        let hide_held = !matches!(self.mode, Mode::Seated) && self.seat_w < 0.5;
        // Browsing reaches up now and then.
        if self.mode == Mode::At && self.act == Some(StopKind::Browse) && self.gesture.is_none() && rand(&mut self.rng) < dt / 6.0 {
            self.start_gesture(Gesture::Reach, 1.8);
        }
        self.layer = Layer {
            seat: self.seat_w,
            seat_dy: self.seat_dy,
            walk: self.walk_w,
            phase: self.phase,
            step: self.step,
            speed: self.speed,
            activity: self.act,
            activity_weight: self.act_w,
            clock: self.clock,
            gesture: self.gesture.map(|g| g.0),
            gesture_weight,
            gesture_clock: self.gesture.map_or(0.0, |g| g.1),
            shift: self.shift,
            look_yaw: self.look_yaw,
            look_pitch: self.look_pitch,
            look_weight: self.look_w,
            expressions,
            hide_held,
        };
    }
}

fn d_gesture_len(g: Gesture) -> (Gesture, f32) {
    let len = match g {
        Gesture::Wave => 1.6,
        Gesture::Nod => 1.0,
        Gesture::Laugh => 1.6,
        _ => 1.8,
    };
    (g, len)
}

trait XZ {
    fn truncate_xz(self) -> Vec2;
}

impl XZ for Vec3 {
    fn truncate_xz(self) -> Vec2 {
        Vec2::new(self.x, self.z)
    }
}

/// Floor footprints (x/z boxes) of a prop group's parts that stand on or
/// near the floor (0.06–1.3 m), placed by `matrix`.
pub fn footprints(parts: &[&crate::feature::Part], matrix: glam::Mat4, out: &mut Vec<Rect>) {
    for part in parts {
        let half = Vec3::from_array(part.size) * 0.5;
        let local = glam::Mat4::from_rotation_translation(crate::feature::euler_quat(Vec3::from_array(part.rot)), Vec3::from_array(part.pos));
        let m = matrix * local;
        let mut lo = Vec3::splat(f32::MAX);
        let mut hi = Vec3::splat(f32::MIN);
        for i in 0..8 {
            let c = Vec3::new(
                if i & 1 == 0 { -half.x } else { half.x },
                if i & 2 == 0 { -half.y } else { half.y },
                if i & 4 == 0 { -half.z } else { half.z },
            );
            let p = m.transform_point3(c);
            lo = lo.min(p);
            hi = hi.max(p);
        }
        if !lo.is_finite() || !hi.is_finite() {
            continue;
        }
        if lo.y < 1.3 && hi.y > 0.06 && hi.x - lo.x < 20.0 && hi.z - lo.z < 20.0 {
            out.push([lo.x, hi.x, lo.z, hi.z]);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn routine(text: &str) -> Routine {
        let spec: RoutineSpec = serde_json::from_str(text).unwrap();
        validate(std::slice::from_ref(&spec), &[]).unwrap();
        spec.resolve(&Params::new())
    }

    #[test]
    fn path_goes_around_a_table_and_stays_free() {
        let mut g = Grid::new(ROOM);
        g.block_rect([-0.5, 0.5, -0.3, 0.3], RADIUS);
        let p = g.path(Vec2::new(-1.5, 0.0), Vec2::new(1.5, 0.0), &|_| 0.0).unwrap();
        assert!(p.len() >= 3, "{p:?}");
        for w in p.windows(2) {
            assert!(g.line_free(w[0], w[1]), "{w:?}");
        }
        assert!(p.last().unwrap().distance(Vec2::new(1.5, 0.0)) < 0.1);
    }

    #[test]
    fn walker_gets_up_walks_over_and_sits_back_without_sliding() {
        let r = routine(r#"{"row":1,"speed":1.1,"stops":[
            {"kind":"window","at":[1.5,-0.9],"yaw":180,"dur":[2,3]},
            {"kind":"sit","dur":[2,3]}]}"#);
        let homes = vec![None, Some((Vec2::new(-1.5, 0.5), 0.0))];
        let heads = vec![None, None];
        let mut roam = Roam::default();
        let mut table = Vec::new();
        table.push([-0.4, 0.4, -0.6, 0.2]);
        roam.set_obstacles(table, None, ROOM);
        let has_pose = vec![false, true];
        let mut seen = std::collections::BTreeSet::new();
        let mut last = Vec2::new(-1.5, 0.5);
        let mut max_speed: f32 = 0.0;
        let mut slide: f32 = 0.0;
        let mut last_phase = 0.0;
        for _ in 0..(60 * 60) {
            roam.step(&Frame { dt: 1.0 / 60.0, routines: std::slice::from_ref(&r), homes: &homes, heads: &heads, main: None, has_pose: &has_pose });
            let m = roam.get(1).unwrap();
            seen.insert(m.mode.name());
            if std::env::var("ROAM_DEBUG").is_ok() && (m.t * 60.0).round() as i32 % 30 == 0 {
                eprintln!("{} {:?} pos={:?} yaw={:.2} v={:.2} path_i={} path={:?} left={:.1}", m.mode.name(), m.goal.as_ref().map(|g| g.to), m.pos, m.yaw, m.speed, m.path_i, m.path, m.left);
            }
            let moved = m.pos.distance(last);
            max_speed = max_speed.max(moved * 60.0);
            assert!(roam.grid().unwrap().free(m.pos) || m.mode != Mode::Walking || m.pos.distance(m.path[0]) < 0.3);
            // Walking: the phase moved by π per step length walked.
            if m.mode == Mode::Walking && m.layer.step > 0.1 && moved > 0.0 {
                let expect = std::f32::consts::PI * moved / (m.speed / (1.2 + 0.5 * m.speed)).max(1e-3);
                slide = slide.max(((m.phase - last_phase) - expect).abs());
            }
            last = m.pos;
            last_phase = m.phase;
        }
        for mode in ["seated", "standing_up", "walking", "turning", "at_stop", "sitting_down"] {
            assert!(seen.contains(mode), "{mode}: {seen:?}");
        }
        assert!(max_speed < 1.6, "{max_speed}");
        assert!(slide < 0.05, "{slide}");
    }

    #[test]
    fn two_characters_meet_and_talk() {
        let a = routine(r#"{"row":1,"social":2,"stops":[{"kind":"social","weight":10,"dur":[6,8]},{"kind":"stand","dur":[3,4]}]}"#);
        let b = routine(r#"{"row":2,"social":0,"stops":[{"kind":"sit","dur":[60,80]}]}"#);
        let homes = vec![None, Some((Vec2::new(-1.5, -0.5), 0.0)), Some((Vec2::new(1.5, -0.5), 0.0))];
        let heads = vec![None, None, None];
        let has_pose = vec![false, true, true];
        let mut roam = Roam::default();
        roam.set_obstacles(vec![], Some(Vec2::new(0.0, 1.0)), ROOM);
        let mut talked = false;
        let mut gestured = false;
        let rs = vec![a, b];
        for _ in 0..(60 * 50) {
            roam.step(&Frame { dt: 1.0 / 60.0, routines: &rs, homes: &homes, heads: &heads, main: Some((Vec2::new(0.0, 1.0), Vec3::new(0.0, 1.2, 1.0))), has_pose: &has_pose });
            let m = roam.get(1).unwrap();
            if m.social.is_some() && m.mode == Mode::At && roam.get(2).unwrap().social.is_some() {
                talked = true;
                assert!(m.pos.distance(Vec2::new(1.5, -0.5)) < 1.4);
            }
            gestured |= m.gesture.is_some() && m.social.is_some();
        }
        assert!(talked && gestured);
    }

    #[test]
    fn layers_pose_a_walk_and_blend_a_seat() {
        let l = Layer { walk: 1.0, phase: 1.2, step: 0.6, speed: 1.0, ..Default::default() };
        let mut pose = HumanoidPose::new();
        pose_standing(&mut pose, &l, 0.85);
        let thigh = pose.get(B::LeftUpperLeg).unwrap();
        assert!(thigh.angle_between(Quat::IDENTITY) > 0.2);
        assert!(pose.hips_position.unwrap().y < 0.85);
        let mut seated = HumanoidPose::new();
        seated.hips_position = Some(Vec3::new(0.0, 0.5, -0.05));
        seated.set(B::LeftUpperLeg, rx(-1.5));
        mix(&mut pose, &seated, 1.0, 0.85);
        assert!((pose.hips_position.unwrap().y - 0.5).abs() < 1e-4);
        assert!(pose.get(B::LeftUpperLeg).unwrap().angle_between(rx(-1.5)) < 1e-3);
    }

    /// `ROAM_CHECK=<feature.json> cargo test roam`: check a feature file.
    #[test]
    fn feature_file_from_env_is_valid() {
        let Ok(path) = std::env::var("ROAM_CHECK") else { return };
        let text = std::fs::read_to_string(path).unwrap();
        let f: crate::feature::Feature = serde_json::from_str(&text).unwrap();
        f.validate().unwrap();
        assert!(!f.routines.is_empty());
    }

    /// `ROAM_SIM=<settings.json> ROAM_CHECK=<feature.json> cargo test roam -- --nocapture`:
    /// four minutes in that room with those routines, printed.
    #[test]
    fn room_simulation_from_env() {
        let (Ok(settings), Ok(routines)) = (std::env::var("ROAM_SIM"), std::env::var("ROAM_CHECK")) else { return };
        let settings: Value = serde_json::from_str(&std::fs::read_to_string(settings).unwrap()).unwrap();
        let feature: crate::feature::Feature = serde_json::from_str(&std::fs::read_to_string(routines).unwrap()).unwrap();
        let rs: Vec<Routine> = feature.routines.iter().map(|r| r.resolve(&Params::new())).collect();
        let homes: Vec<Option<(Vec2, f32)>> = settings["characters"]
            .as_array()
            .unwrap()
            .iter()
            .map(|c| {
                let p = &c["placement"];
                Some((Vec2::new(p["x"].as_f64()? as f32, p["z"].as_f64()? as f32), (p["yaw"].as_f64()? as f32).to_radians()))
            })
            .collect();
        let mut rects = Vec::new();
        let mut has_pose = vec![false; homes.len()];
        for f in settings["features"].as_array().unwrap() {
            let Ok(f) = serde_json::from_value::<crate::feature::Feature>(f.clone()) else { continue };
            let params = f.values(None);
            for p in &f.poses {
                if let Some(h) = has_pose.get_mut(p.row) {
                    *h = true;
                }
            }
            for prop in &f.props {
                let place = match prop.attach {
                    crate::feature::Attach::World => None,
                    crate::feature::Attach::Character { row } => homes.get(row).copied().flatten().map(|(at, yaw)| {
                        glam::Mat4::from_translation(Vec3::new(at.x, 0.0, at.y)) * glam::Mat4::from_rotation_y(yaw)
                    }),
                    crate::feature::Attach::Bone { .. } => continue,
                };
                let mut groups: Vec<&str> = prop.parts.iter().map(|p| p.group.as_str()).collect();
                groups.dedup();
                for g in groups {
                    let m = crate::feature::group_matrix(prop, g, &params, place, |_| None);
                    let parts: Vec<&crate::feature::Part> = prop.parts.iter().filter(|p| p.group == g).collect();
                    footprints(&parts, m, &mut rects);
                }
            }
        }
        let main = homes[0].map(|(at, _)| (at, Vec3::new(at.x, 1.2, at.y)));
        let mut roam = Roam::default();
        roam.set_obstacles(rects.clone(), main.map(|m| m.0), ROOM);
        let heads = vec![None; homes.len()];
        let dt = 1.0 / 30.0;
        let mut modes: std::collections::BTreeMap<(usize, &str), u32> = Default::default();
        let mut stops: std::collections::BTreeMap<(usize, String), u32> = Default::default();
        let mut stuck = vec![0.0f32; homes.len()];
        let mut worst_stuck = vec![0.0f32; homes.len()];
        let mut blocked = 0;
        let mut closest = f32::MAX;
        let mut socials = 0;
        let mut was_social = vec![false; homes.len()];
        let mut gestures: std::collections::BTreeMap<String, u32> = Default::default();
        for frame in 0..(30 * 240) {
            // The main character moves now and then.
            let main_now = main.map(|(f, h)| (f, h + Vec3::X * if (frame / 300) % 2 == 0 { 0.0 } else { 0.2 }));
            roam.step(&Frame { dt, routines: &rs, homes: &homes, heads: &heads, main: main_now, has_pose: &has_pose });
            let walkers: Vec<&Roamer> = roam.roamers.iter().collect();
            for m in &walkers {
                *modes.entry((m.row, m.mode.name())).or_default() += 1;
                if m.mode == Mode::Walking {
                    if !roam.grid().unwrap().free(m.pos) && m.pos.distance(m.path[0]) > 0.3 {
                        blocked += 1;
                    }
                    if m.speed < 0.05 {
                        stuck[m.row] += dt;
                        if (stuck[m.row] - 3.0).abs() < dt * 0.5 {
                            eprintln!("t={:.1} row {} stuck at {:?} goal {:?} path {:?}", frame as f32 * dt, m.row, m.pos, m.goal.as_ref().map(|g| (g.kind, g.to)), m.path);
                        }
                        worst_stuck[m.row] = worst_stuck[m.row].max(stuck[m.row]);
                    } else {
                        stuck[m.row] = 0.0;
                    }
                }
                if m.mode == Mode::At && m.t < dt * 1.5 {
                    *stops.entry((m.row, format!("{:?}", m.goal.as_ref().map(|g| g.kind)))).or_default() += 1;
                }
                if let Some((g, t, _)) = m.gesture && t < dt * 1.5 {
                    *gestures.entry(format!("{g:?}")).or_default() += 1;
                }
                let social = m.social.is_some_and(|s| s.visitor);
                if social && !was_social[m.row] {
                    socials += 1;
                }
                was_social[m.row] = social;
                for o in &walkers {
                    if o.row > m.row && (m.mode == Mode::Walking || o.mode == Mode::Walking) {
                        let d = o.pos.distance(m.pos);
                        if d < 0.35 && closest >= 0.35 {
                            eprintln!("t={:.1} close {d:.2}: row {} {} {:?} goal {:?} / row {} {} {:?} goal {:?}", frame as f32 * dt, m.row, m.mode.name(), m.pos, m.goal.as_ref().map(|g| (g.kind, g.to)), o.row, o.mode.name(), o.pos, o.goal.as_ref().map(|g| (g.kind, g.to)));
                        }
                        closest = closest.min(d);
                    }
                }
            }
        }
        eprintln!("obstacles {}", rects.len());
        eprintln!("modes {modes:?}");
        eprintln!("arrived at {stops:?}");
        eprintln!("gestures {gestures:?}");
        eprintln!("longest stand-still while walking {worst_stuck:?} s; walking frames in blocked cells {blocked}; closest pass {closest:.2} m; socials {socials}");
        assert_eq!(blocked, 0);
    }

    #[test]
    fn bad_routines_are_refused() {
        let spec: RoutineSpec = serde_json::from_str(r#"{"row":1,"stops":[]}"#).unwrap();
        assert!(validate(&[spec], &[]).is_err());
        let spec: RoutineSpec = serde_json::from_str(r#"{"row":1,"stops":[{"kind":"sit","weight":"$nope"}]}"#).unwrap();
        assert!(validate(&[spec], &[]).is_err());
        assert!(serde_json::from_str::<RoutineSpec>(r#"{"row":1,"stops":[{"kind":"fly"}]}"#).is_err());
    }
}
