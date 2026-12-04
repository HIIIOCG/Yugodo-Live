//! Fits the skirt of a seated character: poses the skeleton from a feature
//! pack's pose, runs the spring bones with the seat colliders until they
//! rest, skins the real mesh and measures the skirt:
//!
//! * from the viewer's angles (front, slightly above), how much of the
//!   crotch (underwear) and of the upper thighs' skin is not covered by the
//!   cloth (a ray from each skin vertex towards the camera that hits no cloth
//!   triangle: skin poking through or a gap);
//! * hem over the thighs and not curling up, sides outside the thighs, back
//!   on the seat, front roots in front of the belly, round hem.
//!
//! It then searches the few free parameters (skirt root angles, the front
//! spring joint's rest angle, how far the front/back roots follow the
//! thighs, thigh collider radii, skirt gravity) by coordinate descent.
//!
//! Usage:
//!   cargo run --release --example skirt_seat_fit -- <model.vrm> <feature.json> [seat_top_y] [--eval]
//!
//! `--eval` only measures the pack as it is (its angles, follow, colliders,
//! skirt_gravity). Prints the measurements and the best values as feature
//! pack JSON. Writes nothing to disk.

#![allow(clippy::chunks_exact_to_as_chunks)]

use rig::{HumanoidBone, HumanoidPose, Mat4, Quat, RestCollider, Rig, Vec3};
use serde_json::{Value, json};

const FRAMES: usize = 240;
const DT: f64 = 1.0 / 60.0;
/// Viewer directions (yaw, pitch above the horizon; degrees): the close-up
/// from above, level front views, and level views from both front corners.
const VIEWS: [(f32, f32); 7] = [(-5.0, 28.0), (-5.0, 10.0), (-5.0, 5.0), (-5.0, 0.0), (-45.0, 10.0), (45.0, 10.0), (-25.0, 5.0)];

fn euler(d: Vec3) -> Quat {
    Quat::from_euler(glam::EulerRot::XYZ, d.x.to_radians(), d.y.to_radians(), d.z.to_radians())
}

fn v3(v: &Value) -> Option<Vec3> {
    let a = v.as_array()?;
    Some(Vec3::new(a.first()?.as_f64()? as f32, a.get(1)?.as_f64()? as f32, a.get(2)?.as_f64()? as f32))
}

/// Free parameters.
#[derive(Clone, Copy, Debug)]
struct P {
    /// Front0 / Back0 / Side0 rest angles (degrees, standard frame).
    front_x: f32,
    front_z: f32,
    back_x: f32,
    back_z: f32,
    side_x: f32,
    side_z: f32,
    /// Rest angle (X) of the front spring joints Front1 and Front2.
    front1_x: f32,
    front2_x: f32,
    /// How far the front / back roots follow the thighs (0..1).
    follow_front: f32,
    follow_back: f32,
    /// Thigh capsule radius at the hip and at the knee (two capsules,
    /// hip → middle → knee), metres.
    thigh_r: f32,
    knee_r: f32,
    /// Skirt gravity (power per second).
    gravity: f32,
    /// Front roots moved up (y) and forward (z) from their rest place,
    /// metres on the standing model.
    off_y: f32,
    off_z: f32,
}

const COUNT: usize = 15;
const STEPS: [f32; COUNT] = [6.0, 4.0, 6.0, 4.0, 6.0, 4.0, 6.0, 0.05, 0.1, 0.005, 0.005, 0.15, 0.01, 0.01, 6.0];
const LO: [f32; COUNT] = [-120.0, -40.0, -90.0, -40.0, -90.0, -40.0, -60.0, 0.0, 0.0, 0.08, 0.06, 0.0, 0.0, -0.08, -60.0];
const HI: [f32; COUNT] = [60.0, 40.0, 60.0, 40.0, 60.0, 40.0, 60.0, 1.0, 1.0, 0.11, 0.10, 3.0, 0.16, 0.04, 60.0];

impl P {
    fn get(&self, i: usize) -> f32 {
        [
            self.front_x,
            self.front_z,
            self.back_x,
            self.back_z,
            self.side_x,
            self.side_z,
            self.front1_x,
            self.follow_front,
            self.follow_back,
            self.thigh_r,
            self.knee_r,
            self.gravity,
            self.off_y,
            self.off_z,
            self.front2_x,
        ][i]
    }
    fn set(&mut self, i: usize, v: f32) {
        let v = v.clamp(LO[i], HI[i]);
        match i {
            0 => self.front_x = v,
            1 => self.front_z = v,
            2 => self.back_x = v,
            3 => self.back_z = v,
            4 => self.side_x = v,
            5 => self.side_z = v,
            6 => self.front1_x = v,
            7 => self.follow_front = v,
            8 => self.follow_back = v,
            9 => self.thigh_r = v,
            10 => self.knee_r = v,
            11 => self.gravity = v,
            12 => self.off_y = v,
            13 => self.off_z = v,
            _ => self.front2_x = v,
        }
    }
    fn clamped(mut self) -> Self {
        for i in 0..COUNT {
            self.set(i, self.get(i));
        }
        self
    }
}

/// The skinned mesh: shared vertex columns, the cloth's triangles and the
/// skin vertices to keep covered.
struct Mesh {
    skin: usize,
    positions: Vec<Vec3>,
    joints: Vec<[usize; 4]>,
    weights: Vec<[f32; 4]>,
    /// Triangles of the primitive holding the skirt.
    cloth: Vec<[usize; 3]>,
    /// Vertices of the other primitives (body skin, underwear).
    body: Vec<usize>,
    /// Triangles of the other primitives (the body hides itself too).
    body_tris: Vec<[usize; 3]>,
}

impl Mesh {
    /// The skinned mesh whose primitives use the skirt joints.
    fn load(bytes: &[u8], rig: &Rig) -> Mesh {
        let (json, bin) = rig::glb::split(bytes).expect("glb");
        let bin = bin.expect("bin");
        let names: Vec<String> = rig.skeleton().nodes.iter().map(|n| n.name.clone()).collect();
        for node in json["nodes"].as_array().unwrap() {
            let (Some(mesh), Some(skin)) = (node["mesh"].as_u64(), node["skin"].as_u64()) else { continue };
            let joints_of_skin = &rig.skins()[skin as usize].joints;
            let prims = json["meshes"][mesh as usize]["primitives"].as_array().unwrap();
            let a = &prims[0]["attributes"];
            let read = |k: &str| rig::glb::read_accessor(&json, bin, a[k].as_u64().unwrap() as usize).unwrap();
            let positions: Vec<Vec3> = read("POSITION").iter().map(|p| Vec3::new(p[0], p[1], p[2])).collect();
            let joints: Vec<[usize; 4]> = read("JOINTS_0").iter().map(|j| j.map(|x| x as usize)).collect();
            let weights: Vec<[f32; 4]> = read("WEIGHTS_0");
            let skirt_weight = |v: usize| -> f32 { (0..4).filter(|&k| names[joints_of_skin[joints[v][k]]].contains("Skirt")).map(|k| weights[v][k]).sum() };
            // The primitive with the most skirt-weighted vertices is the cloth.
            let mut best: Option<(usize, usize)> = None;
            let mut tris_of = Vec::new();
            for (pi, prim) in prims.iter().enumerate() {
                if prim["attributes"]["POSITION"] != a["POSITION"] {
                    continue;
                }
                let idx: Vec<usize> = rig::glb::read_accessor(&json, bin, prim["indices"].as_u64().unwrap() as usize).unwrap().iter().map(|i| i[0] as usize).collect();
                let count = idx.iter().filter(|&&v| skirt_weight(v) > 0.05).count();
                if count > 0 && best.is_none_or(|b| count > b.1) {
                    best = Some((pi, count));
                }
                tris_of.push((pi, idx));
            }
            let Some((cloth_prim, _)) = best else { continue };
            let mut cloth = Vec::new();
            let mut body = std::collections::BTreeSet::new();
            let mut body_tris = Vec::new();
            for (pi, idx) in &tris_of {
                if *pi == cloth_prim {
                    cloth.extend(idx.chunks_exact(3).map(|t| [t[0], t[1], t[2]]));
                } else {
                    body.extend(idx.iter().copied());
                    body_tris.extend(idx.chunks_exact(3).map(|t| [t[0], t[1], t[2]]));
                }
            }
            return Mesh { skin: skin as usize, positions, joints, weights, cloth, body: body.into_iter().collect(), body_tris };
        }
        panic!("no skinned mesh with skirt joints");
    }

    /// Positions skinned with the rig's current joint matrices (standard frame).
    fn skinned(&self, rig: &Rig) -> Vec<Vec3> {
        let palette = rig.joint_matrices(self.skin);
        self.positions
            .iter()
            .zip(&self.joints)
            .zip(&self.weights)
            .map(|((p, j), w)| {
                let mut m = Mat4::ZERO;
                for k in 0..4 {
                    if w[k] > 0.0 {
                        m += palette[j[k]] * w[k];
                    }
                }
                rig.to_standard(m.transform_point3(*p))
            })
            .collect()
    }

    /// Weight of the vertex on these skeleton nodes.
    fn weight_on(&self, rig: &Rig, v: usize, nodes: &[usize]) -> f32 {
        let joints = &rig.skins()[self.skin].joints;
        (0..4).filter(|&k| nodes.contains(&joints[self.joints[v][k]])).map(|k| self.weights[v][k]).sum()
    }
}

/// Body vertices that should be covered while seated: `crotch` (underwear
/// at the front between the thighs) and `lap` (top of the upper thighs).
struct Targets {
    crotch: Vec<usize>,
    lap: Vec<usize>,
}

fn targets(mesh: &Mesh, rig: &Rig, pos: &[Vec3]) -> Targets {
    let node = |b: HumanoidBone| rig.bone_map().get(b).unwrap();
    let bone = |b: HumanoidBone| rig.to_standard(rig.bone_world(b).unwrap().w_axis.truncate());
    let hips = bone(HumanoidBone::Hips);
    let legs = [node(HumanoidBone::LeftUpperLeg), node(HumanoidBone::RightUpperLeg)];
    let thighs = [
        (bone(HumanoidBone::LeftUpperLeg), bone(HumanoidBone::LeftLowerLeg)),
        (bone(HumanoidBone::RightUpperLeg), bone(HumanoidBone::RightLowerLeg)),
    ];
    let mut crotch = Vec::new();
    let mut lap = Vec::new();
    for &v in &mesh.body {
        let p = pos[v];
        let on_hips = mesh.weight_on(rig, v, &[node(HumanoidBone::Hips)]);
        let on_legs = mesh.weight_on(rig, v, &legs);
        if on_hips + on_legs > 0.8 && p.z > hips.z + 0.03 && p.z < hips.z + 0.22 && p.x.abs() < 0.07 && p.y < hips.y + 0.04 && p.y > hips.y - 0.12 {
            crotch.push(v);
            continue;
        }
        for (i, (a, b)) in thighs.iter().enumerate() {
            if mesh.weight_on(rig, v, &[legs[i]]) < 0.6 {
                continue;
            }
            let ab = *b - *a;
            let t = (p - *a).dot(ab) / ab.length_squared();
            let radial = p - (*a + ab * t);
            if (0.05..0.7).contains(&t) && radial.normalize_or_zero().y > 0.35 {
                lap.push(v);
            }
        }
    }
    Targets { crotch, lap }
}

/// Ray–triangle (Möller–Trumbore), any hit in front of the origin.
fn hits(o: Vec3, d: Vec3, a: Vec3, b: Vec3, c: Vec3) -> bool {
    let e1 = b - a;
    let e2 = c - a;
    let p = d.cross(e2);
    let det = e1.dot(p);
    if det.abs() < 1e-12 {
        return false;
    }
    let inv = 1.0 / det;
    let s = o - a;
    let u = s.dot(p) * inv;
    if !(0.0..=1.0).contains(&u) {
        return false;
    }
    let q = s.cross(e1);
    let v = d.dot(q) * inv;
    if v < 0.0 || u + v > 1.0 {
        return false;
    }
    e2.dot(q) * inv > 1e-4
}

/// Share of `verts` with nothing (cloth or body) between them and the
/// viewer (both views). `near` limits the occluders to a box around them.
fn uncovered(verts: &[usize], pos: &[Vec3], tris: &[[usize; 3]]) -> f32 {
    if verts.is_empty() {
        return 0.0;
    }
    let (mut lo, mut hi) = (Vec3::splat(f32::MAX), Vec3::splat(f32::MIN));
    for &v in verts {
        lo = lo.min(pos[v]);
        hi = hi.max(pos[v]);
    }
    let (lo, hi) = (lo - Vec3::new(0.15, 0.05, 0.05), hi + Vec3::new(0.15, 0.6, 0.6));
    let inside = |p: Vec3| p.cmpge(lo).all() && p.cmple(hi).all();
    let cloth: Vec<[usize; 3]> = tris.iter().copied().filter(|t| t.iter().any(|&v| inside(pos[v]))).collect();
    let mut seen = 0usize;
    for (yaw, pitch) in VIEWS {
        let (yaw, pitch) = (yaw.to_radians(), pitch.to_radians());
        let d = Vec3::new(yaw.sin() * pitch.cos(), pitch.sin(), yaw.cos() * pitch.cos());
        for &v in verts {
            let o = pos[v] + d * 0.002;
            if !cloth.iter().any(|t| !t.contains(&v) && hits(o, d, pos[t[0]], pos[t[1]], pos[t[2]])) {
                seen += 1;
                if std::env::var_os("SKIRT_DEBUG").is_some() {
                    eprintln!("visible {v} at {:.3} {:.3} {:.3}", pos[v].x, pos[v].y, pos[v].z);
                }
            }
        }
    }
    seen as f32 / (verts.len() * VIEWS.len()) as f32
}

struct Setup {
    bytes: Vec<u8>,
    pose: HumanoidPose,
    seat_top: f32,
    mesh: Mesh,
    targets: Targets,
    /// Cloth and body triangles.
    occluders: Vec<[usize; 3]>,
}

#[derive(Default, Debug)]
struct Report {
    error: f32,
    lines: Vec<String>,
}

/// Side name, sign of x in the standard frame (left = +x).
const SIDES: [(&str, f32); 2] = [("L", 1.0), ("R", -1.0)];

fn node_poses(rig: &Rig, p: &P) -> Vec<(usize, Quat)> {
    let mut out = Vec::new();
    for (s, sign) in SIDES {
        let find = |n: &str| rig.skeleton().find(&format!("J_Sec_{s}_{n}"));
        for (name, x, z) in [("SkirtFront0", p.front_x, p.front_z), ("SkirtBack0", p.back_x, p.back_z), ("SkirtSide0", p.side_x, p.side_z), ("SkirtFront1", p.front1_x, 0.0), ("SkirtFront2", p.front2_x, 0.0)] {
            if (name.starts_with("SkirtFront") && !name.ends_with('0') && x == 0.0) || find(name).is_none() {
                continue;
            }
            out.push((find(name).unwrap(), euler(Vec3::new(x, 0.0, -sign * z))));
        }
    }
    out
}

fn follow(rig: &Rig, p: &P) -> Vec<(usize, f32)> {
    let mut out = Vec::new();
    for (s, _) in SIDES {
        for (name, t) in [("SkirtFront0", p.follow_front), ("SkirtBack0", p.follow_back)] {
            if let Some(n) = rig.skeleton().find(&format!("J_Sec_{s}_{name}")) {
                out.push((n, t));
            }
        }
    }
    out
}

fn offsets(rig: &Rig, p: &P) -> Vec<(usize, Vec3)> {
    SIDES.iter().filter_map(|(s, _)| Some((rig.skeleton().find(&format!("J_Sec_{s}_SkirtFront0"))?, Vec3::new(0.0, p.off_y, p.off_z)))).collect()
}

fn rest_std(rig: &Rig, bone: HumanoidBone) -> Vec3 {
    let n = rig.bone_map().get(bone).unwrap();
    rig.to_standard(rig.skeleton().rest_world()[n].w_axis.truncate())
}

const PLANE_R: f32 = 3.0;

/// (bone, from, to, radius) of the thigh capsules: hip → middle, middle → knee.
fn thigh_capsules(rig: &Rig, p: &P) -> Vec<(HumanoidBone, Vec3, Vec3, f32)> {
    let mut out = Vec::new();
    for (upper, lower) in [(HumanoidBone::LeftUpperLeg, HumanoidBone::LeftLowerLeg), (HumanoidBone::RightUpperLeg, HumanoidBone::RightLowerLeg)] {
        let (a, b) = (rest_std(rig, upper), rest_std(rig, lower));
        let m = (a + b) * 0.5;
        out.push((upper, a, m, p.thigh_r));
        out.push((upper, m, b, p.knee_r));
    }
    out
}

fn colliders(rig: &Rig, p: &P, seat_top: f32) -> Vec<RestCollider> {
    let mut out: Vec<RestCollider> = thigh_capsules(rig, p).into_iter().map(|(b, from, to, radius)| RestCollider { node: rig.bone_map().get(b), from, to, radius }).collect();
    // Seat top: same stand-in as yugodo's `plane_y` (model root).
    let c = seat_top - PLANE_R;
    out.push(RestCollider { node: None, from: Vec3::new(-1.5, c, 0.0), to: Vec3::new(1.5, c, 0.0), radius: PLANE_R });
    out
}

/// Point to segment distance and parameter.
fn seg_dist(p: Vec3, a: Vec3, b: Vec3) -> (f32, f32) {
    let ab = b - a;
    let t = ((p - a).dot(ab) / ab.length_squared()).clamp(0.0, 1.0);
    ((p - (a + ab * t)).length(), t)
}

fn settle(setup_bytes: &[u8], pose: &HumanoidPose, p: &P, seat_top: f32) -> Rig {
    let mut rig = Rig::from_glb(setup_bytes).expect("rig");
    rig.set_node_poses(&node_poses(&rig, p));
    rig.set_parent_follow(&follow(&rig, p));
    rig.set_node_offsets(&offsets(&rig, p));
    rig.set_skirt_colliders(&colliders(&rig, p, seat_top));
    rig.set_skirt_gravity(Some(p.gravity));
    for _ in 0..FRAMES {
        rig.update(pose, DT);
    }
    rig
}

fn simulate(setup: &Setup, p: &P, verbose: bool) -> Report {
    let rig = settle(&setup.bytes, &setup.pose, p, setup.seat_top);
    measure(&rig, setup, verbose)
}

fn measure(rig: &Rig, setup: &Setup, verbose: bool) -> Report {
    let seat_top = setup.seat_top;
    let w = rig.world();
    let at = |name: &str| rig.skeleton().find(name).map(|n| rig.to_standard(w[n].w_axis.truncate())).unwrap();
    let bone = |b: HumanoidBone| rig.to_standard(rig.bone_world(b).unwrap().w_axis.truncate());
    let thighs = [
        (bone(HumanoidBone::LeftUpperLeg), bone(HumanoidBone::LeftLowerLeg)),
        (bone(HumanoidBone::RightUpperLeg), bone(HumanoidBone::RightLowerLeg)),
    ];
    let skin_r = rig.body_capsules().iter().find(|c| c.part == rig::BodyPart::LeftThigh).map_or(0.07, |c| c.radius);
    let hips = bone(HumanoidBone::Hips);
    let mut rep = Report::default();
    let mut err = 0.0f32;
    let mut add = |label: String, e: f32, rep: &mut Report| {
        err += e;
        if verbose {
            rep.lines.push(format!("{label}  err {e:.4}"));
        }
    };

    // What the viewer sees: uncovered crotch and lap skin.
    let pos = setup.mesh.skinned(rig);
    let crotch = uncovered(&setup.targets.crotch, &pos, &setup.occluders);
    let lap = uncovered(&setup.targets.lap, &pos, &setup.occluders);
    add(format!("uncovered from the viewer: crotch {:.1} % of {}, lap skin {:.1} % of {}", crotch * 100.0, setup.targets.crotch.len(), lap * 100.0, setup.targets.lap.len()), crotch * 8.0 + lap * 8.0, &mut rep);

    let thigh_top = thighs[0].0.y.max(thighs[1].0.y) + skin_r;
    let mut hem = Vec::new();
    for (s, sign) in SIDES {
        let i = if sign > 0.0 { 0 } else { 1 };
        let (ta, tb) = thighs[i];
        let gap = |q: Vec3| seg_dist(q, ta, tb).0 - skin_r;
        // Front: joints and hem on top of the thigh, hem not curling up.
        let mid = at(&format!("J_Sec_{s}_SkirtFront2"));
        let end = at(&format!("J_Sec_{s}_SkirtFront2_end"));
        for (j, q) in [("SkirtFront2", mid), ("SkirtFront2_end", end)] {
            let along = seg_dist(q, ta, tb).1;
            let above = q.y - (ta.y + (tb.y - ta.y) * along);
            let e = (gap(q) - 0.015).abs() * 2.0 + (skin_r - above).max(0.0) * 4.0;
            add(format!("{s} {j:16} pos {:+.3} {:+.3} {:+.3}  gap to thigh {:+.3}  above axis {above:+.3}", q.x, q.y, q.z, gap(q)), e, &mut rep);
        }
        let root1 = at(&format!("J_Sec_{s}_SkirtFront1"));
        let dir = (mid - root1).normalize();
        let pitch = dir.y.asin().to_degrees();
        add(format!("{s} front chain pitch  {pitch:+.1}° (aim −25..−5)"), ((-25.0 - pitch).max(0.0) + (pitch + 5.0).max(0.0)) * 0.02, &mut rep);
        add(format!("{s} front root height  {:+.3} over thigh top", root1.y - thigh_top), (thigh_top + 0.01 - root1.y).max(0.0) * 4.0, &mut rep);
        let curl = end.y - mid.y;
        add(format!("{s} front hem rise      {curl:+.3} (end above middle)"), curl.max(0.0) * 10.0, &mut rep);
        // Front root: in front of the belly.
        let root = at(&format!("J_Sec_{s}_SkirtFront1"));
        let fwd = root.z - hips.z;
        add(format!("{s} SkirtFront1 root   pos {:+.3} {:+.3} {:+.3}  ahead of hips {fwd:+.3}", root.x, root.y, root.z), (0.11 - fwd).max(0.0) * 4.0, &mut rep);
        // Sides: hem outside the thigh, above the seat, below the thigh top.
        let q = at(&format!("J_Sec_{s}_SkirtSide2_end"));
        let out = sign * q.x - (sign * ta.x + skin_r);
        let e = (0.02 - out).max(0.0) * 4.0 + (out - 0.08).max(0.0) * 3.0 + (seat_top + 0.01 - q.y).max(0.0) * 4.0 + (q.y - thigh_top).max(0.0) * 2.0;
        add(format!("{s} SkirtSide2_end     pos {:+.3} {:+.3} {:+.3}  outside thigh {out:+.3}", q.x, q.y, q.z), e, &mut rep);
        // Back: on the seat, tucked under the buttocks (hidden there), not
        // through the backrest.
        let q = at(&format!("J_Sec_{s}_SkirtBack2_end"));
        let e = (q.y - (seat_top + 0.02)).abs() * 3.0 + (hips.z - 0.15 - q.z).max(0.0) * 3.0 + (q.z - (hips.z + 0.05)).max(0.0) * 3.0 + (q.x.abs() - 0.16).max(0.0) * 3.0;
        add(format!("{s} SkirtBack2_end     pos {:+.3} {:+.3} {:+.3}", q.x, q.y, q.z), e, &mut rep);
        for j in ["SkirtFront2_end", "SkirtSide2_end", "SkirtBack2_end"] {
            let q = at(&format!("J_Sec_{s}_{j}"));
            hem.push(Vec3::new(q.x, 0.0, q.z));
        }
    }
    // Round hem: L front, L side, L back, R back, R side, R front; adjacent
    // hem points evenly spaced in the floor plane; the front panels never
    // cross (diaper).
    let order = [0usize, 1, 2, 5, 4, 3];
    let pts: Vec<Vec3> = order.iter().map(|&k| hem[k]).collect();
    let gaps: Vec<f32> = (0..6).map(|k| (pts[k] - pts[(k + 1) % 6]).length()).collect();
    let mean = gaps.iter().sum::<f32>() / 6.0;
    let spread = (gaps.iter().map(|g| (g - mean).powi(2)).sum::<f32>() / 6.0).sqrt();
    let cross = (hem[3].x - hem[0].x + 0.10).max(0.0);
    add(
        format!("hem gaps {:?} spread {spread:.3}  front L/R x {:+.3}/{:+.3}", gaps.iter().map(|g| (g * 1000.0).round() / 1000.0).collect::<Vec<_>>(), hem[0].x, hem[3].x),
        spread + cross * 6.0,
        &mut rep,
    );
    rep.error = err;
    rep
}

#[allow(clippy::needless_range_loop)]
fn descend(setup: &Setup, start: P, rounds: usize) -> (P, f32) {
    let mut best = start.clamped();
    let mut best_err = simulate(setup, &best, false).error;
    let mut steps = STEPS;
    for _ in 0..rounds {
        let mut improved = false;
        for i in 0..COUNT {
            for dir in [1.0f32, -1.0] {
                loop {
                    let mut c = best;
                    c.set(i, best.get(i) + dir * steps[i]);
                    if (c.get(i) - best.get(i)).abs() < 1e-6 {
                        break;
                    }
                    let e = simulate(setup, &c, false).error;
                    if e < best_err - 1e-5 {
                        best = c;
                        best_err = e;
                        improved = true;
                    } else {
                        break;
                    }
                }
            }
        }
        if !improved {
            for s in &mut steps {
                *s *= 0.5;
            }
        }
    }
    (best, best_err)
}

fn main() {
    let mut args = std::env::args().skip(1).filter(|a| !a.starts_with("--"));
    let model = args.next().expect("usage: skirt_seat_fit <model.vrm> <feature.json> [seat_top_y] [--eval]");
    let feature = args.next().expect("feature json");
    let seat_top: f32 = args.next().map_or(0.52, |s| s.parse().expect("seat top"));
    let eval = std::env::args().any(|a| a == "--eval");
    let bytes = std::fs::read(&model).expect("model");
    let text = std::fs::read_to_string(&feature).expect("feature");
    let f: Value = serde_json::from_str(text.trim_start_matches('\u{feff}')).expect("json");
    let params: std::collections::HashMap<String, f64> = f["params"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|p| Some((p["key"].as_str()?.to_string(), p["value"].as_f64()?)))
        .collect();
    let num = |v: &Value| v.as_f64().or_else(|| v.as_str().and_then(|s| s.strip_prefix('$')).and_then(|k| params.get(k).copied())).unwrap_or(0.0) as f32;
    let pose_json = &f["poses"][0];
    let mut pose = HumanoidPose::new();
    let mut start = P {
        front_x: 0.0,
        front_z: 0.0,
        back_x: 0.0,
        back_z: 0.0,
        side_x: 0.0,
        side_z: 0.0,
        front1_x: 0.0,
        front2_x: 0.0,
        follow_front: 1.0,
        follow_back: 1.0,
        thigh_r: 0.085,
        knee_r: 0.075,
        gravity: 0.0,
        off_y: 0.0,
        off_z: 0.0,
    };
    for (name, v) in pose_json["bones"].as_object().expect("bones") {
        let d = v3(v).expect("angles");
        match name.as_str() {
            "J_Sec_L_SkirtFront0" => (start.front_x, start.front_z) = (d.x, -d.z),
            "J_Sec_L_SkirtBack0" => (start.back_x, start.back_z) = (d.x, -d.z),
            "J_Sec_L_SkirtSide0" => (start.side_x, start.side_z) = (d.x, -d.z),
            "J_Sec_L_SkirtFront1" => start.front1_x = d.x,
            "J_Sec_L_SkirtFront2" => start.front2_x = d.x,
            _ => {
                if let Some(b) = HumanoidBone::from_name(name) {
                    pose.set(b, euler(d));
                }
            }
        }
    }
    if let Some(h) = pose_json["hips"].as_array() {
        pose.hips_position = Some(Vec3::new(num(&h[0]), num(&h[1]), num(&h[2])));
    }
    // The pack's own skirt helpers, when it has them.
    if let Some(g) = pose_json["skirt_gravity"].as_f64() {
        start.gravity = g as f32;
    }
    if let Some(t) = pose_json["follow"]["J_Sec_L_SkirtFront0"].as_f64() {
        start.follow_front = t as f32;
    }
    if let Some(o) = v3(&pose_json["offsets"]["J_Sec_L_SkirtFront0"]) {
        (start.off_y, start.off_z) = (o.y, o.z);
    }
    if let Some(t) = pose_json["follow"]["J_Sec_L_SkirtBack0"].as_f64() {
        start.follow_back = t as f32;
    }
    let radii: Vec<f32> = pose_json["colliders"].as_array().into_iter().flatten().filter(|c| c["bone"] == "leftUpperLeg").filter_map(|c| c["radius"].as_f64()).map(|r| r as f32).collect();
    if let Some(r) = radii.first() {
        start.thigh_r = *r;
        start.knee_r = *radii.get(1).unwrap_or(r);
    }

    let rest = Rig::from_glb(&bytes).expect("rig");
    let mesh = Mesh::load(&bytes, &rest);
    let seated = settle(&bytes, &pose, &start, seat_top);
    let targets = targets(&mesh, &seated, &mesh.skinned(&seated));
    println!("mesh: {} cloth triangles, {} crotch and {} lap target vertices", mesh.cloth.len(), targets.crotch.len(), targets.lap.len());
    let occluders = [mesh.cloth.clone(), mesh.body_tris.clone()].concat();
    let setup = Setup { bytes, pose, seat_top, mesh, targets, occluders };

    let print = |label: &str, p: &P| {
        let r = simulate(&setup, p, true);
        println!("== {label} error {:.4}  {p:?}", r.error);
        for l in &r.lines {
            println!("  {l}");
        }
    };
    print("start", &start);
    if eval {
        return;
    }
    let mut best = start;
    let mut best_err = f32::MAX;
    for (ff, fx, oy, oz) in [(start.follow_front, start.front_x, start.off_y, start.off_z), (0.3, start.front_x, start.off_y, start.off_z), (0.2, -65.0, 0.06, 0.02), (0.05, -94.0, 0.10, -0.02)] {
        let (p, e) = descend(&setup, P { follow_front: ff, front_x: fx, off_y: oy, off_z: oz, ..start }, 6);
        println!("start follow {ff} front_x {fx} offset {oy}/{oz}: error {e:.4}  {p:?}");
        if e < best_err {
            best = p;
            best_err = e;
        }
    }
    print("best", &best);

    let rd = |v: f32| (v * 10.0).round() / 10.0;
    let r3 = |v: f32| (v * 1000.0).round() / 1000.0;
    let mut bones = json!({
        "J_Sec_L_SkirtFront0": [rd(best.front_x), 0, rd(-best.front_z)],
        "J_Sec_R_SkirtFront0": [rd(best.front_x), 0, rd(best.front_z)],
        "J_Sec_L_SkirtBack0": [rd(best.back_x), 0, rd(-best.back_z)],
        "J_Sec_R_SkirtBack0": [rd(best.back_x), 0, rd(best.back_z)],
        "J_Sec_L_SkirtSide0": [rd(best.side_x), 0, rd(-best.side_z)],
        "J_Sec_R_SkirtSide0": [rd(best.side_x), 0, rd(best.side_z)],
    });
    if best.front2_x != 0.0 {
        bones["J_Sec_L_SkirtFront2"] = json!([rd(best.front2_x), 0, 0]);
        bones["J_Sec_R_SkirtFront2"] = json!([rd(best.front2_x), 0, 0]);
    }
    if best.front1_x != 0.0 {
        bones["J_Sec_L_SkirtFront1"] = json!([rd(best.front1_x), 0, 0]);
        bones["J_Sec_R_SkirtFront1"] = json!([rd(best.front1_x), 0, 0]);
    }
    let mut cols: Vec<Value> = thigh_capsules(&rest, &best)
        .into_iter()
        .map(|(b, a, c, r)| json!({"bone": b.name(), "from": [r3(a.x), r3(a.y), r3(a.z)], "to": [r3(c.x), r3(c.y), r3(c.z)], "radius": r3(r)}))
        .collect();
    cols.push(json!({"plane_y": seat_top}));
    let out = json!({
        "bones": bones,
        "follow": {
            "J_Sec_L_SkirtFront0": r3(best.follow_front), "J_Sec_R_SkirtFront0": r3(best.follow_front),
            "J_Sec_L_SkirtBack0": r3(best.follow_back), "J_Sec_R_SkirtBack0": r3(best.follow_back),
        },
        "offsets": {"J_Sec_L_SkirtFront0": [0, r3(best.off_y), r3(best.off_z)], "J_Sec_R_SkirtFront0": [0, r3(best.off_y), r3(best.off_z)]},
        "colliders": cols,
        "skirt_gravity": r3(best.gravity),
    });
    println!("{}", serde_json::to_string(&out).unwrap());
}
