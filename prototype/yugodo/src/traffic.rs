//! A living Taiwan street on the road band outside the room (numbers from
//! `target/city-layout.md` and `target/city-plan.md`): cars, taxis, a bus
//! calling at the bus stop, scooters (some with a pillion, some delivering),
//! shared bikes, moving along lanes L1–L4 with car-following, a 60 s signal
//! cycle that stops them at the stop lines (two-wheelers filling the
//! scooter waiting box), and the signal lamps lit to match.
//!
//! Everything is flat-coloured boxes and cylinders, one instanced model per
//! part set ([`RigidMesh`], usable for any rigid prop), so a vehicle type
//! costs a few draw calls whatever the count. Riders are copies of one VRM
//! posed seated once at load (or simple box figures without one).
//!
//! Time is the window's elapsed seconds, the same clock the crowd gets, so
//! [`pedestrian_green`] read by the crowd matches the lamps drawn here.

use super::{Gpu, GpuModel, guarded};
use crate::Res;
use crate::feature::Part;
use crate::model::{Model, PaletteSlot};
use crate::vrm::AlphaMode;
use glam::{Mat4, Quat, Vec3};
use rig::{CollisionSettings, HumanoidBone, HumanoidPose, Rig};
use std::f32::consts::FRAC_PI_2;

// ---------------------------------------------------------------- signals

/// One signal cycle (seconds): 0–30 vehicles green, 30–33 yellow, 33–35 all
/// red, 35–51 pedestrians green, 51–55 pedestrians flashing, 55–60 all red.
/// Both directions of the road share the vehicle phase.
pub const CYCLE: f64 = 60.0;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum VehicleLight {
    Green,
    Yellow,
    Red,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PedestrianLight {
    Red,
    Green,
    Flashing,
}

/// Seconds into the signal cycle at window time `t`.
pub fn cycle_time(t: f64) -> f64 {
    t.rem_euclid(CYCLE)
}

/// The vehicle signal (both directions) at window time `t`.
pub fn vehicle_light(t: f64) -> VehicleLight {
    match cycle_time(t) {
        c if c < 30.0 => VehicleLight::Green,
        c if c < 33.0 => VehicleLight::Yellow,
        _ => VehicleLight::Red,
    }
}

/// The pedestrian signal at window time `t`.
pub fn pedestrian_light(t: f64) -> PedestrianLight {
    match cycle_time(t) {
        c if (35.0..51.0).contains(&c) => PedestrianLight::Green,
        c if (51.0..55.0).contains(&c) => PedestrianLight::Flashing,
        _ => PedestrianLight::Red,
    }
}

/// Pedestrians may start crossing (steady green, 35–51 s of the cycle).
pub fn pedestrian_green(t: f64) -> bool {
    pedestrian_light(t) == PedestrianLight::Green
}

/// Pedestrians may still be on the crosswalk (green or flashing, 35–55 s):
/// those on it hurry across, nobody starts.
pub fn pedestrian_flashing(t: f64) -> bool {
    pedestrian_light(t) == PedestrianLight::Flashing
}

/// Seconds until pedestrians next get a steady green (0 while green).
pub fn until_pedestrian_green(t: f64) -> f64 {
    let c = cycle_time(t);
    if pedestrian_green(t) { 0.0 } else { (35.0 - c).rem_euclid(CYCLE) }
}

// ------------------------------------------------------------------ road

/// Lane centres (z): L1 scooters → +x, L2 cars → +x, L3 cars → -x, L4 scooters → -x.
pub const L1: f32 = -5.3;
pub const L2: f32 = -6.9;
pub const L3: f32 = -9.1;
pub const L4: f32 = -10.7;
/// Vehicles run from s = -HALF to +HALF along their direction, then wrap.
const HALF: f32 = 42.0;
const PERIOD: f32 = 2.0 * HALF;
const BRAKE: f32 = 4.0;
/// Side by side closer than half their widths minus this counts as in the
/// way (a scooter beside a car in the next lane does not).
const LATERAL_SLACK: f32 = 0.12;
/// Bus stop: the bus pulls in to the curb with its front at x 11.5 (its
/// rear door then at the shelter, x 4..7, its rear clear of the crosswalk).
const BUS_STOP_FRONT: f32 = 11.5;
const BUS_STOP_Z: f32 = -5.8;
/// The bus keeps to the middle side of L2 (it is wider than the lane).
const BUS_LANE_Z: f32 = -7.15;
/// Two-wheelers ride either half of their lane, this far from its centre.
const HALF_LANE: f32 = 0.35;
const BUS_DWELL: f32 = 10.0;
const BUS_EVERY: f64 = 120.0;
/// A taxi drops someone off on the far side (x -8, by the café) every 120 s.
const TAXI_STOP_FRONT: f32 = 8.0 + 2.25;
const TAXI_STOP_Z: f32 = -10.6;
const TAXI_DWELL: f32 = 6.0;
const TAXI_EVERY: f64 = 120.0;

/// Where cars stop (s along their direction): the stop line behind the
/// scooter box, x -5.5 for → +x and x 6.5 for → -x.
fn stop_line(dir: f32) -> f32 {
    if dir > 0.0 { -5.5 } else { -6.5 }
}

/// Where two-wheelers stop: the front of the waiting box, x -2.5 / 3.5.
fn box_front(dir: f32) -> f32 {
    if dir > 0.0 { -2.5 } else { -3.5 }
}

/// The waiting box's four columns across (z), two rows deep.
fn box_columns(dir: f32) -> [f32; 4] {
    if dir > 0.0 {
        [-5.25, -5.95, -6.7, -7.45]
    } else {
        [-10.75, -10.05, -9.3, -8.55]
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    Car,
    Suv,
    Taxi,
    Bus,
    Scooter,
    Delivery,
    Bike,
}

struct Spec {
    len: f32,
    width: f32,
    v0: (f32, f32),
    accel: f32,
    /// Standstill gap and time headway (car-following).
    s0: f32,
    headway: f32,
}

impl Kind {
    pub fn two_wheeler(self) -> bool {
        matches!(self, Kind::Scooter | Kind::Delivery | Kind::Bike)
    }

    fn spec(self) -> Spec {
        let (len, width, v0, accel, s0, headway) = match self {
            Kind::Car => (4.5, 1.8, (9.0, 12.0), 2.5, 2.0, 1.0),
            Kind::Suv => (4.7, 1.9, (9.0, 11.5), 2.5, 2.0, 1.0),
            Kind::Taxi => (4.5, 1.8, (10.0, 10.5), 2.5, 2.0, 1.0),
            Kind::Bus => (8.5, 2.4, (7.0, 7.0), 1.5, 2.5, 1.2),
            Kind::Scooter => (1.85, 0.7, (8.0, 11.0), 3.0, 0.8, 0.6),
            Kind::Delivery => (1.95, 0.7, (8.5, 11.0), 3.0, 0.8, 0.6),
            Kind::Bike => (1.75, 0.6, (3.8, 4.4), 1.2, 0.8, 0.8),
        };
        Spec { len, width, v0, accel, s0, headway }
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
enum Call {
    None,
    /// On its way to its stop (bus stop, taxi drop-off).
    Going,
    /// Standing at it, seconds left.
    Dwelling(f32),
    /// Served this pass.
    Done,
}

#[derive(Clone, Debug)]
pub struct Vehicle {
    pub kind: Kind,
    /// +1 runs → +x (L1/L2), -1 → -x (L3/L4).
    pub dir: f32,
    /// Front bumper along the direction of travel (x * dir).
    pub s: f32,
    pub z: f32,
    pub v: f32,
    /// The lane centre it belongs to, and the z it is steering to.
    home: f32,
    target: f32,
    v0: f32,
    /// Seconds after green before it moves off.
    reaction: f32,
    pub colour: usize,
    pub pillion: bool,
    pub passenger: bool,
    pub active: bool,
    slot: Option<usize>,
    call: Call,
}

impl Vehicle {
    fn new(kind: Kind, dir: f32, home: f32, s: f32, id: u32) -> Self {
        let spec = kind.spec();
        let v0 = spec.v0.0 + (spec.v0.1 - spec.v0.0) * varied(id, 1);
        let reaction = if kind.two_wheeler() { 0.1 + 0.5 * varied(id, 2) } else { 0.5 + 1.0 * varied(id, 2) };
        Self {
            kind,
            dir,
            s,
            z: home,
            v: v0 * 0.8,
            home,
            target: home,
            v0,
            reaction,
            colour: (varied(id, 3) * 8.0) as usize % 8,
            pillion: false,
            passenger: varied(id, 4) < 0.35,
            active: true,
            slot: None,
            call: Call::None,
        }
    }

    /// Ground under its middle, facing its way (local +Z forward, +X its left).
    pub fn placement(&self) -> Mat4 {
        let len = self.kind.spec().len;
        let x = self.dir * (self.s - len * 0.5);
        Mat4::from_translation(Vec3::new(x, 0.0, self.z)) * Mat4::from_rotation_y(self.dir * FRAC_PI_2)
    }
}

/// The traffic itself, without anything drawn (tested on its own).
pub struct Sim {
    pub vehicles: Vec<Vehicle>,
    next_bus: f64,
    next_taxi: f64,
    moves: Vec<(f32, f32, f32)>,
}

impl Sim {
    /// The plan's mix at `density` 1 (≈61 on the road), scaled.
    pub fn new(density: f32) -> Self {
        let n = |base: f32| (base * density).round().max(0.0) as usize;
        let mut vehicles = Vec::new();
        let mut id = 0u32;
        for dir in [1.0f32, -1.0] {
            // Car lane: cars (some SUVs) and taxis.
            let mut kinds = Vec::new();
            kinds.extend(std::iter::repeat_n(Kind::Car, n(4.5)));
            kinds.extend(std::iter::repeat_n(Kind::Suv, n(1.5)));
            kinds.extend(std::iter::repeat_n(Kind::Taxi, n(2.0)));
            let home = if dir > 0.0 { L2 } else { L3 };
            place_lane(&mut vehicles, &mut id, kinds, dir, home, &[0.0]);
            // Scooter lane: scooters (some with a pillion), delivery, bikes.
            let mut kinds = Vec::new();
            kinds.extend(std::iter::repeat_n(Kind::Scooter, n(17.0)));
            kinds.extend(std::iter::repeat_n(Kind::Delivery, n(3.0)));
            kinds.extend(std::iter::repeat_n(Kind::Bike, n(2.0)));
            let home = if dir > 0.0 { L1 } else { L4 };
            place_lane(&mut vehicles, &mut id, kinds, dir, home, &[HALF_LANE, -HALF_LANE]);
        }
        // Five pillions over the scooters.
        let scooters: Vec<usize> = (0..vehicles.len()).filter(|&i| vehicles[i].kind == Kind::Scooter).collect();
        let pillions = n(5.0).min(scooters.len());
        for k in 0..pillions {
            vehicles[scooters[k * scooters.len() / pillions.max(1)]].pillion = true;
        }
        // The bus: on its first call right away.
        if density > 0.0 {
            let mut bus = Vehicle::new(Kind::Bus, 1.0, BUS_LANE_Z, -24.0, id);
            bus.call = Call::Going;
            bus.colour = 0;
            // Keep clear of whoever was placed there.
            vehicles.retain(|v| !(v.dir > 0.0 && v.home == L2 && (v.s - -24.0).abs() < 7.0));
            vehicles.push(bus);
        }
        Self { vehicles, next_bus: BUS_EVERY, next_taxi: 50.0, moves: Vec::new() }
    }

    pub fn active(&self) -> usize {
        self.vehicles.iter().filter(|v| v.active).count()
    }

    /// The taxi standing at the drop-off: where its curb-side door opens
    /// onto the far sidewalk (for a passenger to step out), if one is there.
    pub fn taxi_drop(&self) -> Option<Vec3> {
        self.vehicles
            .iter()
            .find(|v| v.kind == Kind::Taxi && matches!(v.call, Call::Dwelling(_)))
            .map(|v| Vec3::new(v.dir * (v.s - 2.6), 0.0, -11.6))
    }

    /// The bus is standing at the bus stop.
    pub fn bus_at_stop(&self) -> bool {
        self.vehicles.iter().any(|v| v.kind == Kind::Bus && matches!(v.call, Call::Dwelling(_)))
    }

    /// Advance `h` seconds; `t` is the window time at the end of the step.
    pub fn step(&mut self, t: f64, h: f32) {
        if h <= 0.0 {
            return;
        }
        let light = vehicle_light(t);
        let c = cycle_time(t) as f32;
        self.schedule(t);
        self.assign_slots(light);
        let n = self.vehicles.len();
        let mut moves = std::mem::take(&mut self.moves);
        moves.clear();
        for i in 0..n {
            let me = &self.vehicles[i];
            if !me.active {
                moves.push((me.v, 0.0, me.z));
                continue;
            }
            let spec = me.kind.spec();
            let free = spec.accel * (1.0 - (me.v / me.v0).powi(4));
            let root = (spec.accel * BRAKE).sqrt();
            let idm = |gap: f32, v_lead: f32, s0: f32| -> f32 {
                let star = s0 + me.v * spec.headway + me.v * (me.v - v_lead) / (2.0 * root);
                free - spec.accel * (star.max(0.0) / gap.max(0.05)).powi(2)
            };
            let mut a = free;
            let mut room = f32::INFINITY;
            let mut lead_v = me.v;
            if let Some((gap, v)) = self.leader(i, me.z) {
                a = a.min(idm(gap, v, spec.s0));
                room = gap;
                lead_v = v;
            }
            if let Some(d) = line_gap(me, light, c) {
                a = a.min(idm(d, 0.0, 0.3));
            }
            match me.call {
                Call::Going => {
                    if let Some(stop) = call_stop(me.kind) {
                        let d = stop - me.s;
                        if d > -0.5 && d < 60.0 {
                            a = a.min(idm(d.max(0.0), 0.0, 0.2));
                        }
                    }
                }
                Call::Dwelling(_) => a = -2.0 * BRAKE,
                _ => {}
            }
            let a = a.clamp(-9.0, spec.accel);
            let mut v = (me.v + a * h).clamp(0.0, me.v0 * 1.1);
            let mut ds = v * h;
            let limit = (room - 0.05).max(0.0);
            if ds > limit {
                ds = limit;
                v = v.min(lead_v);
            }
            moves.push((v, ds, me.z));
        }
        for (vehicle, &(v, ds, _)) in self.vehicles.iter_mut().zip(&moves) {
            if vehicle.active {
                vehicle.v = v;
                vehicle.s += ds;
            }
        }
        // Steering toward the target z, one after another (so two never
        // slide into the same gap), when nobody is in the way.
        for i in 0..n {
            let me = &self.vehicles[i];
            if !me.active {
                continue;
            }
            let rate = if me.kind.two_wheeler() { 0.9 } else { 0.8 } * h;
            let dz = (me.target - me.z).clamp(-rate, rate);
            if dz != 0.0 && self.clear(i, me.z + dz) {
                self.vehicles[i].z += dz;
            }
        }
        for vehicle in &mut self.vehicles {
            if !vehicle.active {
                continue;
            }
            // Arrived at its stop: stand there a while.
            if vehicle.call == Call::Going
                && let Some(stop) = call_stop(vehicle.kind)
                && (stop - vehicle.s).abs() < 1.2
                && vehicle.v < 0.3
            {
                vehicle.call = Call::Dwelling(if vehicle.kind == Kind::Bus { BUS_DWELL } else { TAXI_DWELL });
            }
            if let Call::Dwelling(left) = vehicle.call {
                let left = left - h;
                if left <= 0.0 {
                    vehicle.call = Call::Done;
                    vehicle.target = vehicle.home;
                } else {
                    vehicle.call = Call::Dwelling(left);
                }
            }
            // Pulling in to the curb toward a stop.
            if vehicle.call == Call::Going
                && let Some(stop) = call_stop(vehicle.kind)
                && (0.0..40.0).contains(&(stop - vehicle.s))
            {
                vehicle.target = if vehicle.kind == Kind::Bus { BUS_STOP_Z } else { TAXI_STOP_Z };
            }
            if vehicle.s >= HALF {
                vehicle.s -= PERIOD;
                vehicle.call = Call::None;
                vehicle.target = vehicle.home;
                if vehicle.kind == Kind::Bus {
                    // Out of sight until its next call.
                    vehicle.active = false;
                }
            }
        }
        self.moves = moves;
    }

    /// The bus's next call, and a taxi's drop-off.
    fn schedule(&mut self, t: f64) {
        if t >= self.next_bus {
            let entry = -HALF + 0.5;
            let free = self.vehicles.iter().all(|v| {
                !(v.active && v.dir > 0.0 && (v.z - BUS_LANE_Z).abs() < 2.0 && {
                    let ahead = wrapped(v.s - entry);
                    ahead > -9.0 && ahead - v.kind.spec().len < 12.0
                })
            });
            if let Some(bus) = self.vehicles.iter_mut().find(|v| v.kind == Kind::Bus && !v.active) {
                if free {
                    bus.active = true;
                    bus.s = entry;
                    bus.z = BUS_LANE_Z;
                    bus.target = BUS_LANE_Z;
                    bus.v = bus.v0;
                    bus.call = Call::Going;
                    self.next_bus = t + BUS_EVERY;
                }
            } else {
                self.next_bus = t + BUS_EVERY;
            }
        }
        if t >= self.next_taxi {
            let pick = self.vehicles.iter_mut().find(|v| {
                v.kind == Kind::Taxi && v.dir < 0.0 && v.active && v.call == Call::None && (-40.0..-8.0).contains(&v.s)
            });
            if let Some(taxi) = pick {
                taxi.call = Call::Going;
                taxi.passenger = true;
                self.next_taxi = t + TAXI_EVERY;
            }
        }
    }

    /// At yellow and red, two-wheelers coming up to the box take one of its
    /// columns (two deep) and drift into it; they leave it when they go.
    fn assign_slots(&mut self, light: VehicleLight) {
        let mut taken = [[0u8; 4]; 2];
        for v in &self.vehicles {
            if let Some(slot) = v.slot {
                taken[(v.dir < 0.0) as usize][slot] += 1;
            }
        }
        for v in &mut self.vehicles {
            if !v.active || !v.kind.two_wheeler() {
                continue;
            }
            let d = box_front(v.dir) - v.s;
            let side = (v.dir < 0.0) as usize;
            let columns = box_columns(v.dir);
            if let Some(slot) = v.slot {
                if d < -0.5 || (light == VehicleLight::Green && d > 8.0) {
                    v.slot = None;
                    taken[side][slot] -= 1;
                    // Back to the nearer half of its lane.
                    let a = v.home + HALF_LANE;
                    let b = v.home - HALF_LANE;
                    v.target = if (v.z - a).abs() < (v.z - b).abs() { a } else { b };
                    if v.kind == Kind::Bike {
                        v.target = v.home + HALF_LANE * v.dir;
                    }
                }
            } else if light != VehicleLight::Green && (0.0..30.0).contains(&d) {
                let best = (0..4)
                    .filter(|&k| taken[side][k] < 2)
                    .min_by(|&a, &b| {
                        let key = |k: usize| taken[side][k] as f32 * 10.0 + (columns[k] - v.z).abs();
                        key(a).total_cmp(&key(b))
                    });
                if let Some(k) = best {
                    v.slot = Some(k);
                    v.target = columns[k];
                    taken[side][k] += 1;
                }
            }
        }
        // Scooters stuck behind a slow bike or a slower scooter: use the
        // other half of the lane.
        for i in 0..self.vehicles.len() {
            let v = &self.vehicles[i];
            if !v.active || v.kind == Kind::Bike || !v.kind.two_wheeler() || v.slot.is_some() {
                continue;
            }
            if let Some((gap, lead_v)) = self.leader(i, v.z)
                && gap < 8.0
                && lead_v < v.v0 - 2.0
                && (v.target - v.z).abs() < 0.05
            {
                let other = if v.z > v.home { v.home - HALF_LANE } else { v.home + HALF_LANE };
                self.vehicles[i].target = other;
            }
        }
    }

    /// The nearest vehicle ahead in the way: gap to its rear, its speed.
    fn leader(&self, i: usize, z: f32) -> Option<(f32, f32)> {
        let me = &self.vehicles[i];
        let width = me.kind.spec().width;
        let mut best: Option<(f32, f32)> = None;
        for (j, other) in self.vehicles.iter().enumerate() {
            if j == i || !other.active || other.dir != me.dir {
                continue;
            }
            let spec = other.kind.spec();
            if (other.z - z).abs() >= (width + spec.width) * 0.5 - LATERAL_SLACK {
                continue;
            }
            let ahead = (other.s - me.s).rem_euclid(PERIOD);
            if ahead > HALF || (ahead == 0.0 && j < i) {
                continue;
            }
            let gap = ahead - spec.len;
            if best.is_none_or(|(g, _)| gap < g) {
                best = Some((gap, other.v));
            }
        }
        best
    }

    /// Vehicle `i` could stand at `z` without touching anyone it does not
    /// already touch.
    fn clear(&self, i: usize, z: f32) -> bool {
        let me = &self.vehicles[i];
        let mine = me.kind.spec();
        self.vehicles.iter().enumerate().all(|(j, other)| {
            if j == i || !other.active || other.dir != me.dir {
                return true;
            }
            let spec = other.kind.spec();
            let ahead = wrapped(other.s - me.s);
            let along = ahead > -mine.len - 0.3 && ahead - spec.len < 0.3;
            let reach = (mine.width + spec.width) * 0.5 - LATERAL_SLACK;
            let now = (other.z - me.z).abs() < reach;
            let then = (other.z - z).abs() < reach;
            !(along && then && !now)
        })
    }
}

/// `d` wrapped into -HALF..HALF.
fn wrapped(d: f32) -> f32 {
    (d + HALF).rem_euclid(PERIOD) - HALF
}

/// Distance to where the signal holds this vehicle, when it does.
fn line_gap(me: &Vehicle, light: VehicleLight, c: f32) -> Option<f32> {
    let stop = if me.kind.two_wheeler() { box_front(me.dir) } else { stop_line(me.dir) } - 0.1;
    let d = stop - me.s;
    if !(-0.05..60.0).contains(&d) {
        return None;
    }
    let halt = match light {
        VehicleLight::Red => true,
        // Stop if it comfortably can; otherwise carry on through.
        VehicleLight::Yellow => d > me.v * me.v / (2.0 * BRAKE) + 0.5,
        // Just turned green: a moment before the waiting ones move off.
        VehicleLight::Green => c < me.reaction && me.v < 1.0,
    };
    halt.then_some(d.max(0.0))
}

/// Where a calling bus or taxi stops (s of its front).
fn call_stop(kind: Kind) -> Option<f32> {
    match kind {
        Kind::Bus => Some(BUS_STOP_FRONT),
        Kind::Taxi => Some(TAXI_STOP_FRONT),
        _ => None,
    }
}

fn place_lane(out: &mut Vec<Vehicle>, id: &mut u32, mut kinds: Vec<Kind>, dir: f32, home: f32, halves: &[f32]) {
    if kinds.is_empty() {
        return;
    }
    // A fixed shuffle, so the mix is spread along the lane.
    let base = *id;
    let mut order: Vec<(f32, Kind)> = kinds.drain(..).enumerate().map(|(k, kind)| (varied(base + k as u32, 9), kind)).collect();
    order.sort_by(|a, b| a.0.total_cmp(&b.0));
    let count = order.len();
    let spacing = PERIOD / count as f32;
    for (k, (_, kind)) in order.into_iter().enumerate() {
        let s = -HALF + (k as f32 + 0.15 + 0.4 * varied(*id, 10)) * spacing;
        let mut v = Vehicle::new(kind, dir, home, s, *id);
        if halves.len() > 1 {
            let half = if kind == Kind::Bike { HALF_LANE * dir } else { halves[k % halves.len()] };
            v.z = home + half;
            v.target = v.z;
        }
        out.push(v);
        *id += 1;
    }
}

fn varied(id: u32, channel: u32) -> f32 {
    let mut value = id.wrapping_mul(0x2c1b_3c6d).wrapping_add(channel.wrapping_mul(0x9e37_79b9));
    value = (value ^ (value >> 16)).wrapping_mul(0x7feb_352d);
    value = (value ^ (value >> 15)).wrapping_mul(0x846c_a68b);
    ((value ^ (value >> 16)) >> 8) as f32 / 16_777_216.0
}

// ------------------------------------------------------------- drawing

/// One rigid part set drawn as many instances: a world matrix per instance
/// each frame ([`RigidMesh::push`]), unused instances collapsed to nothing.
pub struct RigidMesh {
    pub model: GpuModel,
    rest: Vec<Mat4>,
    capacity: usize,
    palette: Vec<Mat4>,
    used: usize,
    shown: usize,
}

impl RigidMesh {
    /// `parts` as in a feature pack (local metres); `glass` makes every
    /// part see-through.
    pub fn new(gpu: &mut Gpu, name: &str, parts: &[Part], capacity: usize, glass: bool) -> Res<Self> {
        let refs: Vec<&Part> = parts.iter().collect();
        let bytes = crate::feature::group_glb(&refs);
        let mut model = crate::feature::group_model(&bytes, name)?;
        if glass {
            for m in &mut model.materials {
                m.alpha_mode = AlphaMode::Blend;
                m.base_color[3] = 0.55;
                m.z_write = false;
                m.render_queue = 3000;
            }
        }
        // Two at least: a single instance would start at its file place.
        let capacity = capacity.max(2);
        let gpu_model = guarded("traffic upload", || gpu.upload_inner(&model, false, capacity as u32, capacity as u32))?;
        let rest = gpu_model.rest_palette.clone();
        let palette = vec![Mat4::ZERO; rest.len() * capacity];
        gpu.queue.write_buffer(&gpu_model.palette_buffer, 0, bytemuck::cast_slice(&palette));
        Ok(Self { model: gpu_model, rest, capacity, palette, used: 0, shown: 0 })
    }

    /// One more instance this frame at `world` (ignored when full).
    pub fn push(&mut self, world: Mat4) {
        if self.used >= self.capacity {
            return;
        }
        let len = self.rest.len();
        for (out, rest) in self.palette[self.used * len..(self.used + 1) * len].iter_mut().zip(&self.rest) {
            *out = world * *rest;
        }
        self.used += 1;
    }

    /// Send this frame's instances; the rest of last frame's disappear.
    pub fn upload(&mut self, gpu: &Gpu) {
        let len = self.rest.len();
        if self.shown > self.used {
            self.palette[self.used * len..self.shown * len].fill(Mat4::ZERO);
        }
        let end = self.used.max(self.shown) * len;
        if end > 0 {
            gpu.queue.write_buffer(&self.model.palette_buffer, 0, bytemuck::cast_slice(&self.palette[..end])); self.model.palette_written();
        }
        self.shown = self.used;
        self.used = 0;
    }

    /// Instances drawn now.
    pub fn shown(&self) -> usize {
        self.shown
    }
}

/// Where someone sits in a vehicle this frame: `world` is the hip point,
/// facing the way the vehicle goes (+Z of the matrix forward, +Y up).
/// The list keeps one order (vehicle by vehicle) for the whole run;
/// `visible` is false while that vehicle is off the road (the bus between
/// calls).
#[derive(Clone, Copy, Debug)]
pub struct Seat {
    pub world: Mat4,
    pub kind: SeatKind,
    pub visible: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SeatKind {
    Scooter,
    Pillion,
    Bike,
    Car,
    Bus,
}

/// Copies of one VRM posed seated (one pose for riders, one for pillions),
/// placed per seat.
struct VrmRiders {
    model: GpuModel,
    /// Per pose: the palette before placement, and its hip point and head
    /// (centre of a helmet) relative to the hips, in the rider's own frame.
    poses: [(Vec<Mat4>, Vec3, Vec3); 2],
    normalization: Mat4,
    capacity: usize,
    palette: Vec<Mat4>,
    used: usize,
    shown: usize,
}

impl VrmRiders {
    fn new(gpu: &mut Gpu, model: &Model, capacity: usize) -> Res<Self> {
        let mut rig = Rig::from_glb(&model.data)?;
        rig.set_collision(CollisionSettings::off());
        let hips = rig.bone_map().get(HumanoidBone::Hips).ok_or("the rider needs a humanoid VRM")?;
        let head = rig.bone_map().get(HumanoidBone::Head).ok_or("the rider needs a head bone")?;
        if model.palette.is_empty() {
            return Err("the rider needs a skinned VRM".into());
        }
        let capacity = capacity.max(2);
        let gpu_model = guarded("rider upload", || gpu.upload_inner(model, true, capacity as u32, capacity as u32))?;
        let normalization = model.root_transform;
        let layout = gpu_model.palette_layout.clone();
        let mut pose = |p: &HumanoidPose| {
            rig.apply_pose(p);
            rig.update_joint_matrices();
            let palette: Vec<Mat4> = layout
                .iter()
                .map(|slot| {
                    match *slot {
                        PaletteSlot::Joint { skin, joint } => rig.joint_matrices(skin).get(joint),
                        PaletteSlot::Node(node) => rig.world().get(node),
                    }
                    .copied()
                    .unwrap_or(Mat4::IDENTITY)
                })
                .collect();
            let at = |node: usize| {
                let p = rig.world().get(node).map_or(Vec3::ZERO, |m| m.w_axis.truncate());
                normalization.transform_point3(p)
            };
            let (h, top) = (at(hips), at(head));
            (palette, h, top - h + Vec3::new(0.0, 0.1, 0.02))
        };
        let poses = [pose(&riding_pose(false)), pose(&riding_pose(true))];
        let palette = vec![Mat4::ZERO; gpu_model.palette_len * capacity];
        gpu.queue.write_buffer(&gpu_model.palette_buffer, 0, bytemuck::cast_slice(&palette));
        Ok(Self { model: gpu_model, poses, normalization, capacity, palette, used: 0, shown: 0 })
    }

    /// A rider at `seat` (hip point); returns where the helmet goes.
    fn push(&mut self, seat: Mat4, pillion: bool) -> Mat4 {
        let (local, hips, head) = &self.poses[pillion as usize];
        let helmet = seat * Mat4::from_translation(*head);
        if self.used >= self.capacity {
            return helmet;
        }
        let root = seat * Mat4::from_translation(-*hips) * self.normalization;
        let len = local.len();
        for (out, m) in self.palette[self.used * len..(self.used + 1) * len].iter_mut().zip(local) {
            *out = root * *m;
        }
        self.used += 1;
        helmet
    }

    fn upload(&mut self, gpu: &Gpu) {
        let len = self.model.palette_len;
        if self.shown > self.used {
            self.palette[self.used * len..self.shown * len].fill(Mat4::ZERO);
        }
        let end = self.used.max(self.shown) * len;
        if end > 0 {
            gpu.queue.write_buffer(&self.model.palette_buffer, 0, bytemuck::cast_slice(&self.palette[..end])); self.model.palette_written();
        }
        self.shown = self.used;
        self.used = 0;
    }
}

/// Seated on a scooter: thighs forward (-70°), shins down, leaning a
/// little, hands forward on the bars; a pillion's hands rest on the thighs.
fn riding_pose(pillion: bool) -> HumanoidPose {
    use HumanoidBone::*;
    let mut p = HumanoidPose::new();
    p.set(Spine, Quat::from_rotation_x(if pillion { 0.1 } else { 0.25 }));
    p.set(Head, Quat::from_rotation_x(if pillion { -0.05 } else { -0.2 }));
    for (upper, lower, side) in [(LeftUpperLeg, LeftLowerLeg, 1.0f32), (RightUpperLeg, RightLowerLeg, -1.0)] {
        p.set(upper, Quat::from_rotation_x(-1.22) * Quat::from_rotation_z(side * 0.1));
        p.set(lower, Quat::from_rotation_x(1.15));
    }
    let (forward, down, bend) = if pillion { (0.5, 1.2, 0.2) } else { (1.25, 0.4, 0.25) };
    p.set(LeftUpperArm, Quat::from_rotation_y(-forward) * Quat::from_rotation_z(-down));
    p.set(RightUpperArm, Quat::from_rotation_y(forward) * Quat::from_rotation_z(down));
    p.set(LeftLowerArm, Quat::from_rotation_y(-bend));
    p.set(RightLowerArm, Quat::from_rotation_y(bend));
    p
}

enum Riders {
    /// CrowdLife seats its own people (see [`Traffic::seats`]).
    None,
    Simple,
    Vrm(Box<VrmRiders>),
}

/// The meshes, by index into `Traffic::meshes`.
struct Ids {
    car_common: usize,
    car_glass: usize,
    car_bodies: Vec<usize>,
    taxi_body: usize,
    scooter_common: usize,
    scooter_bodies: Vec<usize>,
    boxes: Vec<usize>,
    bike: usize,
    bus: usize,
    bus_glass: usize,
    occupant: usize,
    rider: usize,
    helmets: Vec<usize>,
    /// Red, yellow, green vehicle lamps; red, green pedestrian lamps.
    lamps: [usize; 5],
}

pub struct Traffic {
    pub sim: Sim,
    meshes: Vec<RigidMesh>,
    ids: Ids,
    riders: Riders,
    seats: Vec<Seat>,
    last: Option<f64>,
    density: f32,
    rider_name: Option<String>,
}

impl Traffic {
    /// Traffic at `density` (1: the plan's ~61 vehicles). `riders`: who sits
    /// on the two-wheelers and in the cars — copies of `rider` (a VRM)
    /// when given, simple figures otherwise; `false` draws nobody (the
    /// crowd seats its own people at [`Traffic::seats`]).
    pub fn new(gpu: &mut Gpu, density: f32, riders: bool, rider: Option<(&Model, String)>) -> Res<Self> {
        let sim = Sim::new(density.clamp(0.0, 3.0));
        let count = |f: &dyn Fn(&Vehicle) -> bool| sim.vehicles.iter().filter(|v| f(v)).count();
        let cars = count(&|v| matches!(v.kind, Kind::Car | Kind::Suv | Kind::Taxi));
        let two = count(&|v| v.kind.two_wheeler()) + count(&|v| v.pillion);
        let mut meshes = Vec::new();
        let mut add = |name: &str, parts: Vec<Part>, capacity: usize, glass: bool| -> Res<usize> {
            meshes.push(RigidMesh::new(gpu, name, &parts, capacity, glass)?);
            Ok(meshes.len() - 1)
        };
        let car_common = add("traffic/car", car_common(), cars, false)?;
        let car_glass = add("traffic/car-glass", car_glass(), cars, true)?;
        let mut car_bodies = Vec::new();
        for (k, colour) in CAR_COLOURS.iter().enumerate() {
            let n = count(&|v| matches!(v.kind, Kind::Car | Kind::Suv) && v.colour == k);
            car_bodies.push(add("traffic/car-body", car_body(colour), n, false)?);
        }
        let mut taxi = car_body("f2c200");
        taxi.push(part("box", [0.5, 0.16, 0.24], [0.0, 1.6, -0.2], [0.0; 3], "f4f4ee"));
        let taxi_body = add("traffic/taxi", taxi, count(&|v| v.kind == Kind::Taxi), false)?;
        let scooters = count(&|v| matches!(v.kind, Kind::Scooter | Kind::Delivery));
        let scooter_common = add("traffic/scooter", scooter_common(), scooters, false)?;
        let mut scooter_bodies = Vec::new();
        for (k, colour) in SCOOTER_COLOURS.iter().enumerate() {
            let n = count(&|v| matches!(v.kind, Kind::Scooter | Kind::Delivery) && v.colour == k);
            scooter_bodies.push(add("traffic/scooter-body", scooter_body(colour), n, false)?);
        }
        let deliveries = count(&|v| v.kind == Kind::Delivery);
        let mut boxes = Vec::new();
        for colour in ["e0457b", "2eb872"] {
            let parts = vec![
                part("box", [0.46, 0.44, 0.42], [0.0, 1.08, -0.7], [0.0; 3], colour),
                part("box", [0.48, 0.04, 0.44], [0.0, 1.31, -0.7], [0.0; 3], "f2f2f2"),
            ];
            boxes.push(add("traffic/delivery-box", parts, deliveries, false)?);
        }
        let bike = add("traffic/bike", bike_parts(), count(&|v| v.kind == Kind::Bike), false)?;
        let bus = add("traffic/bus", bus_parts(), 1, false)?;
        let bus_glass = add("traffic/bus-glass", bus_glass(), 1, true)?;
        let occupant = add("traffic/occupant", occupant_parts(), cars * 2 + 6, false)?;
        let rider_mesh = add("traffic/rider", simple_rider(), if riders { two } else { 0 }, false)?;
        let mut helmets = Vec::new();
        for colour in ["f2f2f0", "1d1e22", "b3262b", "f2c230"] {
            helmets.push(add("traffic/helmet", helmet_parts(colour), two, false)?);
        }
        let lamp = |colour: &str| vec![part("cylinder", [1.0, 0.1, 1.0], [0.0; 3], [0.0, 0.0, 90.0], colour)];
        let flat = |colour: &str| vec![part("box", [1.0, 1.0, 1.0], [0.0; 3], [0.0; 3], colour)];
        let lamps = [
            add("traffic/lamp-red", lamp("ff3b2a"), 2, false)?,
            add("traffic/lamp-yellow", lamp("ffc21a"), 2, false)?,
            add("traffic/lamp-green", lamp("19e6a0"), 2, false)?,
            add("traffic/walk-red", flat("ff3b2a"), 4, false)?,
            add("traffic/walk-green", flat("19e6a0"), 4, false)?,
        ];
        let (riders_drawn, rider_name) = match (riders, rider) {
            (false, _) => (Riders::None, None),
            (true, Some((model, name))) => match VrmRiders::new(gpu, model, two) {
                Ok(vrm) => (Riders::Vrm(Box::new(vrm)), Some(name)),
                Err(e) => {
                    eprintln!("traffic: riders as simple figures ({name}: {e})");
                    (Riders::Simple, None)
                }
            },
            (true, None) => (Riders::Simple, None),
        };
        Ok(Self {
            sim,
            meshes,
            ids: Ids {
                car_common,
                car_glass,
                car_bodies,
                taxi_body,
                scooter_common,
                scooter_bodies,
                boxes,
                bike,
                bus,
                bus_glass,
                occupant,
                rider: rider_mesh,
                helmets,
                lamps,
            },
            riders: riders_drawn,
            seats: Vec::new(),
            last: None,
            density,
            rider_name,
        })
    }

    /// Move everything to window time `now` (seconds) and send it to the GPU.
    pub fn update(&mut self, gpu: &Gpu, now: f64) {
        let dt = match self.last {
            Some(last) if (0.0..0.5).contains(&(now - last)) => (now - last) as f32,
            _ => 0.0,
        };
        self.last = Some(now);
        let steps = (dt / 0.05).ceil().max(1.0) as usize;
        let h = dt / steps as f32;
        for k in 0..steps {
            let t = now - f64::from(h * (steps - 1 - k) as f32);
            self.sim.step(t, h);
        }
        self.draw(now);
        for mesh in &mut self.meshes {
            mesh.upload(gpu);
        }
        if let Riders::Vrm(vrm) = &mut self.riders {
            vrm.upload(gpu);
        }
    }

    fn draw(&mut self, now: f64) {
        let ids = &self.ids;
        let meshes = &mut self.meshes;
        self.seats.clear();
        let riders = !matches!(self.riders, Riders::None);
        for v in &self.sim.vehicles {
            let place = v.placement();
            let seat = |x: f32, y: f32, z: f32| place * Mat4::from_translation(Vec3::new(x, y, z));
            let mut seats: [Option<(Mat4, SeatKind)>; 2] = [None, None];
            match v.kind {
                Kind::Car | Kind::Suv | Kind::Taxi => {
                    let place = if v.kind == Kind::Suv {
                        place * Mat4::from_scale(Vec3::new(1.04, 1.12, 1.04))
                    } else {
                        place
                    };
                    if v.active {
                        meshes[ids.car_common].push(place);
                        meshes[ids.car_glass].push(place);
                        let body = if v.kind == Kind::Taxi { ids.taxi_body } else { ids.car_bodies[v.colour] };
                        meshes[body].push(place);
                    }
                    let lift = if v.kind == Kind::Suv { 0.12 } else { 0.0 };
                    seats[0] = Some((seat(0.37, 0.55 + lift, -0.15), SeatKind::Car));
                    if v.passenger {
                        seats[1] = Some((seat(-0.37, 0.55 + lift, -1.05), SeatKind::Car));
                    }
                }
                Kind::Bus => {
                    if v.active {
                        meshes[ids.bus].push(place);
                        meshes[ids.bus_glass].push(place);
                        // A few passengers through the windows.
                        if riders {
                            for (x, z) in [(-0.6, 2.0), (0.6, 0.6), (-0.6, -1.0), (0.6, -2.6)] {
                                meshes[ids.occupant].push(seat(x, 1.0, z));
                            }
                        }
                    }
                    seats[0] = Some((seat(0.75, 0.95, 3.5), SeatKind::Bus));
                }
                Kind::Scooter | Kind::Delivery => {
                    if v.active {
                        meshes[ids.scooter_common].push(place);
                        meshes[ids.scooter_bodies[v.colour]].push(place);
                        if v.kind == Kind::Delivery {
                            meshes[ids.boxes[v.colour % 2]].push(place);
                        }
                    }
                    seats[0] = Some((seat(0.0, 0.92, -0.12), SeatKind::Scooter));
                    if v.pillion {
                        seats[1] = Some((seat(0.0, 0.98, -0.58), SeatKind::Pillion));
                    }
                }
                Kind::Bike => {
                    if v.active {
                        meshes[ids.bike].push(place);
                    }
                    seats[0] = Some((seat(0.0, 1.0, -0.3), SeatKind::Bike));
                }
            }
            for (k, (world, kind)) in seats.into_iter().flatten().enumerate() {
                self.seats.push(Seat { world, kind, visible: v.active });
                if !v.active || !riders {
                    continue;
                }
                let helmet_colour = ids.helmets[(v.colour + k * 3) % ids.helmets.len()];
                match kind {
                    SeatKind::Car | SeatKind::Bus => meshes[ids.occupant].push(world),
                    _ => {
                        let helmet = match &mut self.riders {
                            Riders::Vrm(vrm) => vrm.push(world, kind == SeatKind::Pillion),
                            _ => {
                                meshes[ids.rider].push(world);
                                world * Mat4::from_translation(Vec3::new(0.0, 0.74, 0.06))
                            }
                        };
                        meshes[helmet_colour].push(helmet);
                    }
                }
            }
        }
        draw_lamps(meshes, &ids.lamps, now);
    }

    /// Every model to draw this frame (empty ones left out).
    pub fn models(&self) -> Vec<&GpuModel> {
        let mut out: Vec<&GpuModel> = self.meshes.iter().filter(|m| m.shown() > 0).map(|m| &m.model).collect();
        if let Riders::Vrm(vrm) = &self.riders
            && vrm.shown > 0
        {
            out.push(&vrm.model);
        }
        out
    }

    /// Where people sit this frame, in a fixed order (see [`Seat`]).
    pub fn seats(&self) -> &[Seat] {
        &self.seats
    }

    /// For `GET /api/window`.
    pub fn status(&self, now: f64) -> serde_json::Value {
        let kinds = |k: Kind| self.sim.vehicles.iter().filter(|v| v.active && v.kind == k).count();
        let triangles: u64 = self.meshes.iter().map(|m| m.model.stats.triangles * m.shown() as u64).sum::<u64>()
            + match &self.riders {
                Riders::Vrm(vrm) => vrm.model.stats.triangles * vrm.shown as u64,
                _ => 0,
            };
        serde_json::json!({
            "density": self.density,
            "vehicles": self.sim.active(),
            "scooters": kinds(Kind::Scooter),
            "delivery": kinds(Kind::Delivery),
            "bikes": kinds(Kind::Bike),
            "cars": kinds(Kind::Car) + kinds(Kind::Suv),
            "taxis": kinds(Kind::Taxi),
            "bus": kinds(Kind::Bus),
            "seats": self.seats.len(),
            "riders": match &self.riders {
                Riders::None => serde_json::Value::Null,
                Riders::Simple => "simple".into(),
                Riders::Vrm(_) => self.rider_name.clone().into(),
            },
            "light": format!("{:?}", vehicle_light(now)).to_lowercase(),
            "pedestrian": format!("{:?}", pedestrian_light(now)).to_lowercase(),
            "cycle_s": (cycle_time(now) * 10.0).round() / 10.0,
            "bus_at_stop": self.sim.bus_at_stop(),
            "draws": self.models().len(),
            "triangles": triangles,
        })
    }
}

/// Lit lamps over CityStreet's dark lenses (positions from its `signals`
/// and `busstop-pedsignals` props).
fn draw_lamps(meshes: &mut [RigidMesh], lamps: &[usize; 5], now: f64) {
    let lit = match vehicle_light(now) {
        VehicleLight::Red => 0,
        VehicleLight::Yellow => 1,
        VehicleLight::Green => 2,
    };
    // Per head: lens centres (red, yellow, green), the way it faces (x), size.
    let heads: [([Vec3; 3], f32, f32); 4] = [
        ([Vec3::new(-2.21, 5.55, -6.58), Vec3::new(-2.21, 5.55, -7.0), Vec3::new(-2.21, 5.55, -7.42)], -1.0, 0.26),
        ([Vec3::new(-2.5, 3.55, -4.4), Vec3::new(-2.5, 3.2, -4.4), Vec3::new(-2.5, 2.85, -4.4)], -1.0, 0.23),
        ([Vec3::new(3.21, 5.55, -9.42), Vec3::new(3.21, 5.55, -9.0), Vec3::new(3.21, 5.55, -8.58)], 1.0, 0.26),
        ([Vec3::new(3.5, 3.55, -11.6), Vec3::new(3.5, 3.2, -11.6), Vec3::new(3.5, 2.85, -11.6)], 1.0, 0.23),
    ];
    for (lenses, _, size) in heads {
        meshes[lamps[lit]].push(Mat4::from_translation(lenses[lit]) * Mat4::from_scale(Vec3::splat(size)));
    }
    let blink = (cycle_time(now) * 2.0).fract() < 0.5;
    let (red, green) = match pedestrian_light(now) {
        PedestrianLight::Red => (true, false),
        PedestrianLight::Green => (false, true),
        PedestrianLight::Flashing => (false, blink),
    };
    for (x, z) in [(-2.0, -4.752), (2.8, -4.752), (3.0, -11.248), (-1.8, -11.248)] {
        let size = Vec3::new(0.29, 0.29, 0.014);
        if red {
            meshes[lamps[3]].push(Mat4::from_translation(Vec3::new(x, 2.57, z)) * Mat4::from_scale(size));
        }
        if green {
            meshes[lamps[4]].push(Mat4::from_translation(Vec3::new(x, 2.23, z)) * Mat4::from_scale(size));
        }
    }
}

// --------------------------------------------------------------- shapes
// Local frame: origin on the ground under the middle, +Z forward, +X the
// vehicle's left (the driver's side in Taiwan), +Y up.

const CAR_COLOURS: [&str; 8] = ["f2f2f0", "b8bcc0", "1e1f22", "6b6f74", "1f3554", "9e1b1e", "c8b89a", "2f5d62"];
const SCOOTER_COLOURS: [&str; 8] = ["f0f0ec", "1d1e22", "7d8187", "b3262b", "8fb8d8", "a8d5ba", "d9c9a3", "2b3f66"];

fn part(shape: &str, size: [f32; 3], pos: [f32; 3], rot: [f32; 3], color: &str) -> Part {
    serde_json::from_value(serde_json::json!({
        "shape": shape, "size": size, "pos": pos, "rot": rot, "color": color,
    }))
    .expect("a traffic part is a valid feature part")
}

fn shiny(mut p: Part, metallic: f32, roughness: f32) -> Part {
    p.metallic = metallic;
    p.roughness = roughness;
    p
}

fn wheels(out: &mut Vec<Part>, x: f32, zs: &[f32], diameter: f32, width: f32) {
    let r = diameter * 0.5;
    for &z in zs {
        for side in [-1.0, 1.0] {
            if x == 0.0 && side > 0.0 {
                continue;
            }
            out.push(part("cylinder", [diameter, width, diameter], [side * x, r, z], [0.0, 0.0, 90.0], "17181a"));
        }
    }
}

fn car_common() -> Vec<Part> {
    let mut p = vec![
        part("box", [1.6, 0.22, 4.0], [0.0, 0.32, 0.0], [0.0; 3], "1c1d20"),
        part("box", [1.62, 0.2, 0.12], [0.0, 0.45, 2.22], [0.0; 3], "26282b"),
        part("box", [1.62, 0.2, 0.12], [0.0, 0.45, -2.22], [0.0; 3], "26282b"),
        part("box", [0.34, 0.12, 0.05], [0.6, 0.76, 2.25], [0.0; 3], "fff4d6"),
        part("box", [0.34, 0.12, 0.05], [-0.6, 0.76, 2.25], [0.0; 3], "fff4d6"),
        part("box", [0.36, 0.13, 0.05], [0.62, 0.84, -2.25], [0.0; 3], "d0141a"),
        part("box", [0.36, 0.13, 0.05], [-0.62, 0.84, -2.25], [0.0; 3], "d0141a"),
        part("box", [0.34, 0.15, 0.02], [0.0, 0.6, -2.27], [0.0; 3], "e8e8e0"),
    ];
    wheels(&mut p, 0.78, &[1.42, -1.42], 0.62, 0.22);
    p
}

fn car_glass() -> Vec<Part> {
    vec![shiny(part("box", [1.5, 0.46, 2.2], [0.0, 1.21, -0.15], [0.0; 3], "1b232b"), 0.0, 0.1)]
}

fn car_body(colour: &str) -> Vec<Part> {
    vec![
        shiny(part("box", [1.78, 0.6, 4.5], [0.0, 0.69, 0.0], [0.0; 3], colour), 0.3, 0.35),
        shiny(part("box", [1.44, 0.08, 1.95], [0.0, 1.48, -0.2], [0.0; 3], colour), 0.3, 0.35),
        // Pillars at the windscreen.
        shiny(part("box", [1.5, 0.46, 0.07], [0.0, 1.21, 0.93], [0.0; 3], colour), 0.3, 0.35),
    ]
}

fn scooter_common() -> Vec<Part> {
    let mut p = vec![
        part("box", [0.4, 0.08, 0.55], [0.0, 0.34, 0.12], [0.0; 3], "2b2b2d"),
        part("box", [0.34, 0.12, 0.7], [0.0, 0.8, -0.3], [0.0; 3], "1c1c1e"),
        part("box", [0.66, 0.05, 0.05], [0.0, 1.02, 0.56], [0.0; 3], "303033"),
        part("box", [0.08, 0.1, 0.02], [0.28, 1.2, 0.58], [0.0; 3], "3c3d40"),
        part("box", [0.08, 0.1, 0.02], [-0.28, 1.2, 0.58], [0.0; 3], "3c3d40"),
        part("box", [0.02, 0.18, 0.02], [0.26, 1.1, 0.57], [0.0; 3], "303033"),
        part("box", [0.02, 0.18, 0.02], [-0.26, 1.1, 0.57], [0.0; 3], "303033"),
        part("box", [0.16, 0.1, 0.06], [0.0, 0.92, 0.76], [0.0; 3], "fff4d6"),
        part("box", [0.16, 0.06, 0.04], [0.0, 0.7, -0.78], [0.0; 3], "d0141a"),
        part("box", [0.07, 0.6, 0.07], [0.0, 0.55, 0.66], [20.0, 0.0, 0.0], "303033"),
    ];
    wheels(&mut p, 0.0, &[0.64, -0.62], 0.44, 0.11);
    p
}

fn scooter_body(colour: &str) -> Vec<Part> {
    vec![
        shiny(part("box", [0.42, 0.6, 0.12], [0.0, 0.64, 0.46], [-15.0, 0.0, 0.0], colour), 0.2, 0.4),
        shiny(part("box", [0.36, 0.34, 0.85], [0.0, 0.57, -0.32], [0.0; 3], colour), 0.2, 0.4),
        shiny(part("box", [0.24, 0.16, 0.26], [0.0, 0.96, 0.62], [0.0; 3], colour), 0.2, 0.4),
    ]
}

fn bike_parts() -> Vec<Part> {
    let orange = "e8731c";
    let mut p = vec![
        part("box", [0.05, 0.05, 0.82], [0.0, 0.56, 0.08], [28.0, 0.0, 0.0], orange),
        part("box", [0.05, 0.58, 0.05], [0.0, 0.62, -0.22], [-15.0, 0.0, 0.0], orange),
        part("box", [0.05, 0.05, 0.5], [0.0, 0.36, -0.4], [0.0; 3], orange),
        part("box", [0.04, 0.48, 0.04], [0.0, 0.8, 0.44], [-10.0, 0.0, 0.0], orange),
        part("box", [0.16, 0.06, 0.26], [0.0, 0.94, -0.3], [0.0; 3], "1a1a1c"),
        part("box", [0.56, 0.04, 0.04], [0.0, 1.04, 0.42], [0.0; 3], "2a2a2c"),
        part("box", [0.32, 0.22, 0.26], [0.0, 0.9, 0.62], [0.0; 3], "3a3c40"),
        part("box", [0.1, 0.04, 0.5], [0.0, 0.7, -0.52], [0.0; 3], orange),
    ];
    wheels(&mut p, 0.0, &[0.55, -0.55], 0.66, 0.05);
    p
}

fn bus_parts() -> Vec<Part> {
    let green = "2e8b57";
    let white = "f2f2ee";
    let mut p = vec![
        shiny(part("box", [2.4, 1.2, 8.5], [0.0, 0.95, 0.0], [0.0; 3], green), 0.2, 0.4),
        shiny(part("box", [2.4, 0.55, 8.5], [0.0, 2.78, 0.0], [0.0; 3], white), 0.2, 0.4),
        part("box", [2.42, 0.12, 8.52], [0.0, 1.5, 0.0], [0.0; 3], white),
        part("box", [1.3, 0.24, 0.06], [0.0, 2.7, 4.26], [0.0; 3], "1a1a1a"),
        part("box", [1.1, 0.14, 0.07], [0.0, 2.7, 4.27], [0.0; 3], "ff9b21"),
        // Doors on the right (curb) side.
        part("box", [0.04, 1.9, 0.95], [-1.21, 1.3, 2.9], [0.0; 3], "26343a"),
        part("box", [0.04, 1.9, 0.95], [-1.21, 1.3, -0.6], [0.0; 3], "26343a"),
        part("box", [0.3, 0.15, 0.05], [0.85, 0.75, 4.26], [0.0; 3], "fff4d6"),
        part("box", [0.3, 0.15, 0.05], [-0.85, 0.75, 4.26], [0.0; 3], "fff4d6"),
        part("box", [0.3, 0.2, 0.05], [0.9, 0.85, -4.26], [0.0; 3], "d0141a"),
        part("box", [0.3, 0.2, 0.05], [-0.9, 0.85, -4.26], [0.0; 3], "d0141a"),
    ];
    wheels(&mut p, 1.05, &[2.9, -2.6], 0.9, 0.3);
    p
}

fn bus_glass() -> Vec<Part> {
    vec![shiny(part("box", [2.42, 0.95, 8.46], [0.0, 2.03, 0.0], [0.0; 3], "1b262c"), 0.0, 0.1)]
}

/// Head and shoulders, origin at the hip point.
fn occupant_parts() -> Vec<Part> {
    vec![
        part("box", [0.42, 0.5, 0.24], [0.0, 0.3, 0.0], [0.0; 3], "3a4a5a"),
        part("sphere", [0.19, 0.23, 0.21], [0.0, 0.68, 0.02], [0.0; 3], "e0b89a"),
        part("sphere", [0.2, 0.14, 0.22], [0.0, 0.76, 0.0], [0.0; 3], "1c1410"),
    ]
}

/// A seated figure for when there is no VRM to use, origin at the hip point.
fn simple_rider() -> Vec<Part> {
    let cloth = "3b4a63";
    let legs = "2a2f3a";
    let mut p = vec![
        part("box", [0.36, 0.5, 0.22], [0.0, 0.28, 0.04], [10.0, 0.0, 0.0], cloth),
        part("sphere", [0.19, 0.23, 0.21], [0.0, 0.66, 0.08], [0.0; 3], "e0b89a"),
    ];
    for side in [-1.0f32, 1.0] {
        p.push(part("box", [0.14, 0.14, 0.45], [side * 0.11, 0.0, 0.2], [0.0; 3], legs));
        p.push(part("box", [0.12, 0.48, 0.12], [side * 0.11, -0.24, 0.42], [0.0; 3], legs));
        p.push(part("box", [0.09, 0.09, 0.5], [side * 0.22, 0.34, 0.3], [25.0, 0.0, 0.0], cloth));
    }
    p
}

fn helmet_parts(colour: &str) -> Vec<Part> {
    vec![
        shiny(part("sphere", [0.27, 0.25, 0.29], [0.0; 3], [0.0; 3], colour), 0.1, 0.3),
        part("box", [0.2, 0.07, 0.03], [0.0, -0.01, 0.135], [0.0; 3], "202428"),
    ]
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn signal_cycle_phases() {
        assert_eq!(vehicle_light(5.0), VehicleLight::Green);
        assert_eq!(vehicle_light(31.0), VehicleLight::Yellow);
        assert_eq!(vehicle_light(34.0), VehicleLight::Red);
        assert_eq!(vehicle_light(62.0), VehicleLight::Green);
        assert!(!pedestrian_green(20.0) && !pedestrian_green(34.9));
        assert!(pedestrian_green(35.0) && pedestrian_green(50.9));
        assert!(pedestrian_flashing(52.0) && !pedestrian_green(52.0));
        assert_eq!(pedestrian_light(56.0), PedestrianLight::Red);
        // Pedestrians and vehicles are never both allowed.
        for k in 0..600 {
            let t = k as f64 * 0.1;
            assert!(!(vehicle_light(t) != VehicleLight::Red && pedestrian_light(t) != PedestrianLight::Red), "t {t}");
        }
        assert_eq!(until_pedestrian_green(30.0), 5.0);
    }

    #[test]
    fn nobody_runs_the_red_or_overlaps() {
        let mut sim = Sim::new(1.0);
        assert!(sim.vehicles.len() >= 55, "{}", sim.vehicles.len());
        let dt = 1.0 / 60.0;
        let mut stopped_at_red = 0;
        let mut crossed = 0;
        let mut bus_called = false;
        let mut worst = std::time::Duration::ZERO;
        for frame in 0..(240 * 60) {
            let t = (frame + 1) as f64 * f64::from(dt);
            let before: Vec<f32> = sim.vehicles.iter().map(|v| v.s).collect();
            let started = std::time::Instant::now();
            sim.step(t, dt);
            worst = worst.max(started.elapsed());
            bus_called |= sim.bus_at_stop();
            let c = cycle_time(t);
            for (v, s0) in sim.vehicles.iter().zip(before) {
                if !v.active || v.s < s0 {
                    continue;
                }
                let line = if v.kind.two_wheeler() { box_front(v.dir) } else { stop_line(v.dir) };
                // Well into red (anyone caught by the yellow is through by now).
                if s0 < line && v.s >= line {
                    crossed += 1;
                }
                if (36.0..59.0).contains(&c) {
                    assert!(!(s0 < line && v.s >= line), "{:?} ran the red at t {t:.2}", v.kind);
                    if v.v < 0.1 && (line - v.s) < 1.0 && (line - v.s) >= 0.0 {
                        stopped_at_red += 1;
                    }
                }
            }
            // No two in the same lane overlap.
            for (i, a) in sim.vehicles.iter().enumerate() {
                for b in sim.vehicles.iter().skip(i + 1) {
                    if !a.active || !b.active || a.dir != b.dir {
                        continue;
                    }
                    let (sa, sb) = (a.kind.spec(), b.kind.spec());
                    if (a.z - b.z).abs() >= (sa.width + sb.width) * 0.5 - LATERAL_SLACK {
                        continue;
                    }
                    let d = wrapped(b.s - a.s);
                    let overlap = d > -sa.len + 0.05 && d - sb.len < -0.05;
                    assert!(!overlap, "{:?} and {:?} overlap at t {t:.2} (d {d:.2})", a.kind, b.kind);
                }
            }
            assert!(sim.vehicles.iter().all(|v| v.s.is_finite() && v.z.is_finite()));
        }
        assert!(stopped_at_red > 100, "{stopped_at_red}");
        // And they do get through: four green phases, dozens each.
        assert!(crossed > 120, "only {crossed} crossed in 240 s");
        assert!(bus_called, "the bus never stopped at the bus stop");
        // Generous (debug builds and busy machines): the window runs release.
        assert!(worst.as_secs_f64() < 0.02, "a step took {worst:?}");
    }

    #[test]
    fn waiting_box_fills_at_red() {
        let mut sim = Sim::new(1.0);
        let dt = 1.0 / 60.0;
        let mut most = 0;
        for frame in 0..(60 * 60) {
            let t = (frame + 1) as f64 * f64::from(dt);
            sim.step(t, dt);
            if (45.0..58.0).contains(&cycle_time(t)) {
                let in_box = sim
                    .vehicles
                    .iter()
                    .filter(|v| v.kind.two_wheeler() && v.slot.is_some() && box_front(v.dir) - v.s < 3.5 && v.v < 0.2)
                    .count();
                most = most.max(in_box);
            }
        }
        assert!(most >= 4, "only {most} two-wheelers waited in the boxes");
    }

    /// Uploads, updates and draws on a real GPU (skipped without one), with
    /// VRM riders when the sample model is there; leaves a picture of the
    /// waiting box at red in `target/traffic-red.png`.
    #[test]
    fn draws_on_the_gpu() {
        let mut gpu = match Gpu::new() {
            Ok(gpu) => gpu,
            Err(error) => {
                eprintln!("SKIP: no GPU ({error})");
                return;
            }
        };
        let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR"));
        let rider = crate::model::load_file(&root.join("models/vroid-hairsample-female/HairSample_Female.vrm")).ok();
        let mut traffic = Traffic::new(&mut gpu, 1.0, true, rider.as_ref().map(|m| (m, "HairSample_Female".to_string())))
            .expect("traffic builds");
        let mut worst = 0.0f64;
        let mut total = 0.0f64;
        for frame in 0..(46 * 30) {
            let started = std::time::Instant::now();
            traffic.update(&gpu, frame as f64 / 30.0);
            let ms = started.elapsed().as_secs_f64() * 1000.0;
            total += ms;
            if frame > 0 {
                worst = worst.max(ms);
            }
        }
        let status = traffic.status(46.0);
        assert_eq!(status["light"], "red");
        assert!(traffic.models().len() > 20);
        assert_eq!(traffic.seats().len(), status["seats"].as_u64().unwrap_or(0) as usize);
        let mean = total / (46.0 * 30.0);
        eprintln!("traffic: update mean {mean:.3} ms, worst after the first {worst:.3} ms, {status}");
        let subject = crate::camera::Subject {
            min: Vec3::new(-7.0, 0.0, -11.5),
            max: Vec3::new(5.0, 2.0, -4.5),
            head: None,
            eyes: None,
        };
        let view = crate::camera::View { pitch_degrees: 25.0, ..Default::default() };
        let frame = gpu
            .render_scene(&traffic.models(), &subject, &view, &crate::light::Lighting::default(), 1280, 720, [40, 44, 50], 4, &super::super::plain_fx())
            .expect("renders");
        if let Ok(png) = super::super::encode_png(&frame) {
            let _ = std::fs::write(root.join("target/traffic-red.png"), png);
        }
    }
}
