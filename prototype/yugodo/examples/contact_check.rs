//! Physical plausibility of one prop: which parts float and which clip.
//!
//! `cargo run --example contact_check -- <feature.json> <prop id> [--floor]`
//!
//! Builds every part's real mesh (prefabs included) in prop space, then
//! reports
//! * **clip**: vertices of part A inside the closed surface of part B, how
//!   many and how deep (mm). Soft against soft may press in a little (a
//!   cushion squashes): up to `SOFT_MM` is reported as "presses", more as
//!   "CLIPS". Parts sunk entirely inside another (joints hidden inside the
//!   frame, legs into the base) are "hidden".
//! * **rests**: for each part, the gap (mm) from its lowest points straight
//!   down to the nearest other part (or the floor at y = 0 with `--floor`).
//!   More than `GAP_MM`: "FLOATS".
//!
//! * `--floor-y 0.024`: the floor is at this height (a rug's top); parts
//!   below it by more than `JOINT_MM` are reported as SINKS.
//! * `--weld 0,1,2`: these parts are one rigid frame (their joins sit inside
//!   the upholstery), not judged against each other.
//! * `--settle 8,9`: drop these loose parts into place first, in order: the
//!   smallest move (prop space) after which each rests on something and
//!   clips nothing; prints the new `pos` to write back.
//!
//! * `--keepout x0,y0,z0,x1,y1,z1;...`: boxes (prop space) where a person
//!   sits; settled parts stay out of them, and the report flags the loose
//!   parts (`--loose 11,12`, default the `--settle` ones) found in one.
//!
//! * `--scene <settings.json> <window.json> [--region x0,z0,x1,z1] [--features a,b]`:
//!   the whole scene, props where the window has them (see `scene_main`).
//!
//! Prints each CLIPS / FLOATS (every finding with `--all`) and a last line
//! `clips=N floats=M`.

use std::collections::HashMap;

use glam::{Mat4, Vec3};
use yugodo::feature::{euler_quat, Feature, Part, Shape};

const SOFT_MM: f32 = 12.0;
const GAP_MM: f32 = 4.0;
/// Hard parts may meet this deep (a leg in its foot cap, a screwed joint).
const JOINT_MM: f32 = 3.0;
const CELL: f32 = 0.02;

thread_local! {
    static SUNK: std::cell::Cell<f32> = const { std::cell::Cell::new(0.0) };
    static FLOOR_Y: std::cell::Cell<f32> = const { std::cell::Cell::new(0.0) };
}

struct Body {
    /// Index in the prop's `parts`.
    part: usize,
    /// Horizontal direction its top tips toward, when tilted more than 5°
    /// (a leaning pillow must touch something that way or it falls over).
    lean: Option<Vec3>,
    name: String,
    /// Closed surface (an inside test makes sense).
    closed: bool,
    soft: bool,
    pos: Vec<Vec3>,
    tris: Vec<[Vec3; 3]>,
    lo: Vec3,
    hi: Vec3,
}

fn part_label(i: usize, p: &Part) -> String {
    let what = match p.shape {
        Shape::Prefab => p.prefab.clone().unwrap_or_default(),
        s => format!("{s:?}").to_lowercase(),
    };
    format!("#{i:02} {what} @({:.2},{:.2},{:.2})", p.pos[0], p.pos[1], p.pos[2])
}

fn bodies_of(parts: &[Part]) -> Vec<Body> {
    let mut out = Vec::new();
    for (i, part) in parts.iter().enumerate() {
        if !part.camera || part.size.iter().any(|s| *s < 0.012) {
            continue; // hidden or thread-thin bits (tassels): not judged
        }
        let soft = matches!(part.prefab.as_deref(), Some("soft_box" | "cushion" | "throw")) || part.material == yugodo::texgen::Material::Fabric;
        let closed = !matches!(part.prefab.as_deref(), Some("throw" | "monstera" | "potted_plant"));
        let t = Mat4::from_rotation_translation(euler_quat(Vec3::from_array(part.rot)), Vec3::from_array(part.pos));
        let mut pos = Vec::new();
        let mut tris = Vec::new();
        for (q, mesh) in yugodo::prefab::expand_parts(&[part]) {
            // Prefab slots that are thin trim (piping) are judged with their body.
            let m = mesh.unwrap_or_else(|| yugodo::shapes::build(q.shape, Vec3::from_array(q.size) * 0.5, &q.geom));
            let base = pos.len();
            pos.extend(m.pos.iter().map(|p| t.transform_point3(Vec3::from_array(*p))));
            for c in m.idx.chunks(3) {
                tris.push([pos[base + c[0] as usize], pos[base + c[1] as usize], pos[base + c[2] as usize]]);
            }
        }
        if pos.is_empty() {
            continue;
        }
        let lo = pos.iter().fold(Vec3::splat(f32::MAX), |a, p| a.min(*p));
        let hi = pos.iter().fold(Vec3::splat(f32::MIN), |a, p| a.max(*p));
        // Its "up": whichever of its own axes stands closest to vertical
        // (a back cushion may be built lying down and turned upright).
        let q = euler_quat(Vec3::from_array(part.rot));
        let up = [q * Vec3::X, q * Vec3::Y, q * Vec3::Z].into_iter().max_by(|a, b| a.y.abs().total_cmp(&b.y.abs())).unwrap_or(Vec3::Y);
        let up = up * up.y.signum();
        let lean = (up.y < 5f32.to_radians().cos()).then(|| Vec3::new(up.x, 0.0, up.z).normalize_or_zero()).filter(|v| *v != Vec3::ZERO);
        out.push(Body { part: i, lean, name: part_label(i, part), closed, soft, pos, tris, lo, hi });
    }
    out
}

/// Triangles bucketed by the 2D cell their bounds cover (axes `a`, `b`).
fn bucket(tris: &[[Vec3; 3]], a: usize, b: usize) -> HashMap<(i32, i32), Vec<usize>> {
    let mut m: HashMap<(i32, i32), Vec<usize>> = HashMap::new();
    for (k, t) in tris.iter().enumerate() {
        let (mut la, mut ha, mut lb, mut hb) = (f32::MAX, f32::MIN, f32::MAX, f32::MIN);
        for v in t {
            la = la.min(v[a]);
            ha = ha.max(v[a]);
            lb = lb.min(v[b]);
            hb = hb.max(v[b]);
        }
        for i in (la / CELL).floor() as i32..=(ha / CELL).floor() as i32 {
            for j in (lb / CELL).floor() as i32..=(hb / CELL).floor() as i32 {
                m.entry((i, j)).or_default().push(k);
            }
        }
    }
    m
}

/// Distance along `dir` from `o` to triangle `t` (Möller-Trumbore), if hit ahead.
fn hit(o: Vec3, dir: Vec3, t: &[Vec3; 3]) -> Option<f32> {
    let (e1, e2) = (t[1] - t[0], t[2] - t[0]);
    let p = dir.cross(e2);
    let det = e1.dot(p);
    if det.abs() < 1e-12 {
        return None;
    }
    let inv = 1.0 / det;
    let s = o - t[0];
    let u = s.dot(p) * inv;
    if !(0.0..=1.0).contains(&u) {
        return None;
    }
    let q = s.cross(e1);
    let v = dir.dot(q) * inv;
    if v < 0.0 || u + v > 1.0 {
        return None;
    }
    let d = e2.dot(q) * inv;
    (d > 1e-6).then_some(d)
}

/// Vertices of `a` (moved by `d`) inside closed `b`: how many, deepest (mm).
fn clip(a: &Body, d: Vec3, b: &Body, bx: &HashMap<(i32, i32), Vec<usize>>) -> (usize, f32, Vec3, Vec3) {
    let dir = Vec3::new(1.0, 0.000_37, 0.000_91).normalize();
    if !b.closed || (a.hi + d).cmplt(b.lo).any() || (a.lo + d).cmpgt(b.hi).any() {
        return (0, 0.0, Vec3::ZERO, Vec3::ZERO);
    }
    let mut inside = Vec::new();
    for p in a.pos.iter().map(|p| *p + d) {
        if p.cmplt(b.lo).any() || p.cmpgt(b.hi).any() {
            continue;
        }
        let key = ((p.y / CELL).floor() as i32, (p.z / CELL).floor() as i32);
        let Some(list) = bx.get(&key) else { continue };
        if list.iter().filter(|&&k| hit(p, dir, &b.tris[k]).is_some()).count() % 2 == 1 {
            inside.push(p);
        }
    }
    // Depth: exact distance to B's surface.
    let depth = inside.iter().map(|p| surface_dist(*p, b)).fold(0.0f32, f32::max);
    let lo = inside.iter().fold(Vec3::splat(f32::MAX), |m, p| m.min(*p));
    let hi = inside.iter().fold(Vec3::splat(f32::MIN), |m, p| m.max(*p));
    (inside.len(), depth * 1000.0, lo, hi)
}

/// Is any vertex of `a` (moved by `d`) deeper than `lim` mm inside `b`? Stops at the first.
fn clips_beyond(a: &Body, d: Vec3, b: &Body, bx: &Buckets, lim: f32) -> bool {
    let dir = Vec3::new(1.0, 0.000_37, 0.000_91).normalize();
    if !b.closed || (a.hi + d).cmplt(b.lo).any() || (a.lo + d).cmpgt(b.hi).any() {
        return false;
    }
    let lim_m = lim / 1000.0;
    a.pos.iter().map(|p| *p + d).any(|p| {
        if p.cmplt(b.lo).any() || p.cmpgt(b.hi).any() {
            return false;
        }
        let key = ((p.y / CELL).floor() as i32, (p.z / CELL).floor() as i32);
        let Some(list) = bx.get(&key) else { return false };
        list.iter().filter(|&&k| hit(p, dir, &b.tris[k]).is_some()).count() % 2 == 1 && surface_dist(p, b) > lim_m
    })
}

type Buckets = HashMap<(i32, i32), Vec<usize>>;

/// Closest point on triangle `t` to `p` (Ericson, Real-Time Collision Detection 5.1.5).
fn closest(p: Vec3, t: &[Vec3; 3]) -> Vec3 {
    let (a, b, c) = (t[0], t[1], t[2]);
    let (ab, ac, ap) = (b - a, c - a, p - a);
    let (d1, d2) = (ab.dot(ap), ac.dot(ap));
    if d1 <= 0.0 && d2 <= 0.0 {
        return a;
    }
    let bp = p - b;
    let (d3, d4) = (ab.dot(bp), ac.dot(bp));
    if d3 >= 0.0 && d4 <= d3 {
        return b;
    }
    let vc = d1 * d4 - d3 * d2;
    if vc <= 0.0 && d1 >= 0.0 && d3 <= 0.0 {
        return a + ab * (d1 / (d1 - d3));
    }
    let cp = p - c;
    let (d5, d6) = (ab.dot(cp), ac.dot(cp));
    if d6 >= 0.0 && d5 <= d6 {
        return c;
    }
    let vb = d5 * d2 - d1 * d6;
    if vb <= 0.0 && d2 >= 0.0 && d6 <= 0.0 {
        return a + ac * (d2 / (d2 - d6));
    }
    let va = d3 * d6 - d5 * d4;
    if va <= 0.0 && (d4 - d3) >= 0.0 && (d5 - d6) >= 0.0 {
        return b + (c - b) * ((d4 - d3) / ((d4 - d3) + (d5 - d6)));
    }
    let denom = 1.0 / (va + vb + vc);
    a + ab * (vb * denom) + ac * (vc * denom)
}

/// Distance from `p` to the surface of `b` (exact, over its triangles near `p`).
fn surface_dist(p: Vec3, b: &Body) -> f32 {
    let mut best = f32::MAX;
    for t in &b.tris {
        // Cheap reject: the triangle's box is farther than the best so far.
        let lo = t[0].min(t[1]).min(t[2]);
        let hi = t[0].max(t[1]).max(t[2]);
        let gapv = (lo - p).max(p - hi).max(Vec3::ZERO);
        if gapv.length_squared() >= best {
            continue;
        }
        best = best.min((closest(p, t) - p).length_squared());
    }
    best.sqrt()
}

/// Gap (mm) from `a`'s lowest points (moved by `d`) straight down to the
/// nearest other body or the floor; 0 when a lowest point sits inside one
/// (a joint, a pressed-in cushion).
fn gap(ai: usize, d: Vec3, bodies: &[Body], down: &[Buckets], across: &[Buckets], floor: bool) -> (f32, String) {
    let a = &bodies[ai];
    // A solid rests on its lowest points; a cloth hangs from wherever it
    // lies on something (its hem hangs free), so all its points count.
    let bottom: Vec<Vec3> = a.pos.iter().map(|p| *p + d).filter(|p| !a.closed || p.y < a.lo.y + d.y + 0.004).collect();
    let mut best = f32::MAX;
    let mut on = String::from("nothing");
    let dir = Vec3::new(1.0, 0.000_37, 0.000_91).normalize();
    for p in &bottom {
        let fy = FLOOR_Y.with(|f| f.get());
        if floor && p.y < fy - 0.0005 {
            // Below the floor: sunk into it (a clip, reported as gap 0 here;
            // the report lists it as SINKS).
            SUNK.with(|s| s.set(s.get().max(fy - p.y)));
        }
        if floor && (p.y - fy).max(0.0) < best {
            best = (p.y - fy).max(0.0);
            on = "floor".into();
        }
        for (bi, b) in bodies.iter().enumerate() {
            if bi == ai || b.lo.y > p.y || p.x < b.lo.x || p.x > b.hi.x || p.z < b.lo.z || p.z > b.hi.z {
                continue;
            }
            if b.closed && p.y <= b.hi.y {
                let key = ((p.y / CELL).floor() as i32, (p.z / CELL).floor() as i32);
                if let Some(list) = across[bi].get(&key) {
                    if list.iter().filter(|&&k| hit(*p, dir, &b.tris[k]).is_some()).count() % 2 == 1 {
                        return (0.0, b.name.clone());
                    }
                }
            }
            let key = ((p.x / CELL).floor() as i32, (p.z / CELL).floor() as i32);
            let Some(list) = down[bi].get(&key) else { continue };
            for &k in list {
                if let Some(t) = hit(*p + Vec3::Y * 0.0005, Vec3::NEG_Y, &b.tris[k]) {
                    let t = (t - 0.0005).max(0.0);
                    if t < best {
                        best = t;
                        on = b.name.clone();
                    }
                }
            }
        }
    }
    (if best == f32::MAX { f32::INFINITY } else { best * 1000.0 }, on)
}

/// Does `a` (moved by `d`) touch something on the side it leans to? Rays
/// from its points farthest that way, along it, within `GAP_MM`.
fn leans_on(ai: usize, d: Vec3, bodies: &[Body], skip: &[usize]) -> bool {
    let a = &bodies[ai];
    let Some(dir) = a.lean else { return true };
    let far = a.pos.iter().map(|p| p.dot(dir)).fold(f32::MIN, f32::max);
    let reach = GAP_MM / 1000.0;
    let pts: Vec<Vec3> = a.pos.iter().filter(|p| p.dot(dir) > far - 0.02).map(|p| *p + d).collect();
    bodies.iter().enumerate().any(|(bi, b)| {
        if bi == ai || skip.contains(&b.part) {
            return false;
        }
        pts.iter().any(|p| {
            let q = *p + dir * reach;
            if q.cmplt(b.lo - Vec3::splat(reach)).any() || q.cmpgt(b.hi + Vec3::splat(reach)).any() {
                return false;
            }
            b.tris.iter().any(|t| hit(*p - dir * 0.0005, dir, t).is_some_and(|t| t < reach + 0.0005))
        })
    })
}

fn list_arg(args: &[String], flag: &str) -> Vec<usize> {
    args.iter()
        .position(|a| a == flag)
        .and_then(|i| args.get(i + 1))
        .map(|v| v.split(',').filter_map(|x| x.trim().parse().ok()).collect())
        .unwrap_or_default()
}

fn main() {
    let args: Vec<String> = std::env::args().collect();
    if args.get(1).map(String::as_str) == Some("--scene") {
        scene_main(&args);
        return;
    }
    if args.len() < 3 {
        eprintln!("usage: contact_check <feature.json> <prop id> [--floor] [--weld 0,1,2] [--settle 8,9] [--all]");
        std::process::exit(2);
    }
    let floor = args.iter().any(|a| a == "--floor") || args.iter().any(|a| a == "--floor-y");
    // The floor's height in prop space (a rug under the prop: its top).
    let floor_y: f32 = args.iter().position(|a| a == "--floor-y").and_then(|i| args.get(i + 1)).and_then(|v| v.parse().ok()).unwrap_or(0.0);
    FLOOR_Y.with(|f| f.set(floor_y));
    let all = args.iter().any(|a| a == "--all");
    let weld = list_arg(&args, "--weld");
    let settle = list_arg(&args, "--settle");
    // Loose items judged against `--keepout` (default: the ones being settled).
    let loose = { let l = list_arg(&args, "--loose"); if l.is_empty() { settle.clone() } else { l } };
    let keepout: Vec<(Vec3, Vec3)> = args
        .iter()
        .position(|a| a == "--keepout")
        .and_then(|i| args.get(i + 1))
        .map(|v| {
            v.split(';')
                .filter_map(|b| {
                    let n: Vec<f32> = b.split(',').filter_map(|x| x.trim().parse().ok()).collect();
                    (n.len() == 6).then(|| (Vec3::new(n[0], n[1], n[2]), Vec3::new(n[3], n[4], n[5])))
                })
                .collect()
        })
        .unwrap_or_default();
    let in_keepout = |b: &Body, d: Vec3| b.pos.iter().any(|p| keepout.iter().any(|(lo, hi)| (*p + d).cmpge(*lo).all() && (*p + d).cmple(*hi).all()));
    let text = std::fs::read_to_string(&args[1]).expect("read feature");
    let text = text.trim_start_matches('\u{feff}');
    let feature: Feature = serde_json::from_str(text).expect("parse feature");
    let prop = feature.props.iter().find(|p| p.id == args[2]).expect("no such prop");
    let mut bodies = bodies_of(&prop.parts);
    let mut across: Vec<Buckets> = bodies.iter().map(|b| bucket(&b.tris, 1, 2)).collect();
    let mut down: Vec<Buckets> = bodies.iter().map(|b| bucket(&b.tris, 0, 2)).collect();
    let welded = |a: &Body, b: &Body| weld.contains(&a.part) && weld.contains(&b.part);
    // Two cushions squash into each other a little; cloth lying on a cushion
    // dents it only a few mm (more and it visibly cuts in); hard parts meet
    // at joints.
    let allowed = |a: &Body, b: &Body| if a.soft && b.soft && a.closed && b.closed { SOFT_MM } else { JOINT_MM };
    for (n, si) in settle.iter().enumerate() {
        let pending: Vec<usize> = settle[n + 1..].to_vec();
        let Some(ai) = bodies.iter().position(|b| b.part == *si) else { continue };
        // What it can land on: everything except the parts dropped after it.
        let empty: Buckets = HashMap::new();
        let gdown: Vec<Buckets> = bodies.iter().zip(&down).map(|(b, x)| if pending.contains(&b.part) { empty.clone() } else { x.clone() }).collect();
        let gacross: Vec<Buckets> = bodies.iter().zip(&across).map(|(b, x)| if pending.contains(&b.part) { empty.clone() } else { x.clone() }).collect();
        let fits = |d: Vec3, bodies: &[Body], across: &[Buckets], down: &[Buckets]| -> bool {
            if gap(ai, d, bodies, &gdown, &gacross, floor).0 > GAP_MM {
                return false;
            }
            let a = &bodies[ai];
            let clear = bodies.iter().enumerate().all(|(bi, b)| {
                // Itself, and loose parts not dropped yet (they come later, on top).
                if bi == ai || pending.contains(&b.part) {
                    return true;
                }
                let lim = allowed(a, b);
                // A into B, and B into A (A moved by d = B moved by -d).
                !clips_beyond(a, d, b, &across[bi], lim) && !clips_beyond(b, -d, a, &across[ai], lim)
            });
            let above_floor = !floor || a.lo.y + d.y >= floor_y - JOINT_MM / 1000.0;
            clear && above_floor && !in_keepout(a, d) && leans_on(ai, d, bodies, &pending)
        };
        let mut cands = Vec::new();
        for iy in -50..=20 {
            for iz in -10..=30 {
                for ix in -5..=5 {
                    cands.push(Vec3::new(ix as f32 * 0.02, iy as f32 * 0.005, iz as f32 * 0.01));
                }
            }
        }
        cands.sort_by(|a, b| a.length_squared().total_cmp(&b.length_squared()));
        let found = cands.iter().copied().find(|d| fits(*d, &bodies, &across, &down));
        let part = &prop.parts[*si];
        match found {
            Some(d) => {
                let np = Vec3::from_array(part.pos) + d;
                println!("settle   {:44} move ({:+.3},{:+.3},{:+.3}) -> pos [{:.4}, {:.4}, {:.4}]", bodies[ai].name, d.x, d.y, d.z, np.x, np.y, np.z);
                let b = &mut bodies[ai];
                for p in &mut b.pos {
                    *p += d;
                }
                for t in &mut b.tris {
                    for v in t.iter_mut() {
                        *v += d;
                    }
                }
                b.lo += d;
                b.hi += d;
                across[ai] = bucket(&b.tris, 1, 2);
                down[ai] = bucket(&b.tris, 0, 2);
            }
            None => println!("settle   {:44} NO SPOT within the search (stays)", bodies[ai].name),
        }
    }
    let mut clips = 0;
    let mut floats = 0;
    for (ai, a) in bodies.iter().enumerate() {
        for (bi, b) in bodies.iter().enumerate() {
            if ai == bi || welded(a, b) {
                continue;
            }
            let (n, depth, wlo, whi) = clip(a, Vec3::ZERO, b, &across[bi]);
            if n == 0 {
                continue;
            }
            let share = n as f32 / a.pos.len() as f32;
            let kind = if share > 0.98 {
                "hidden"
            } else if depth <= allowed(a, b) {
                if a.soft && b.soft { "presses" } else { "joined" }
            } else {
                clips += 1;
                "CLIPS"
            };
            if kind == "CLIPS" || all {
                println!("{kind:8} {:44} into {:44} {n:5} verts ({:4.1}%) depth {depth:5.1} mm  where x {:.3}..{:.3} y {:.3}..{:.3} z {:.3}..{:.3}", a.name, b.name, share * 100.0, wlo.x, whi.x, wlo.y, whi.y, wlo.z, whi.z);
            }
        }
    }
    for ai in 0..bodies.len() {
        SUNK.with(|s| s.set(0.0));
        let (g, on) = gap(ai, Vec3::ZERO, &bodies, &down, &across, floor);
        let sunk = SUNK.with(|s| s.get()) * 1000.0;
        if sunk > JOINT_MM {
            clips += 1;
            println!("SINKS    {:44} into the floor {sunk:5.1} mm", bodies[ai].name);
        }
        let kind = if g > GAP_MM {
            floats += 1;
            "FLOATS"
        } else if loose.contains(&bodies[ai].part) && in_keepout(&bodies[ai], Vec3::ZERO) {
            clips += 1;
            "IN-SEAT"
        } else if !weld.contains(&bodies[ai].part) && !leans_on(ai, Vec3::ZERO, &bodies, &[]) {
            floats += 1;
            "TIPS"
        } else {
            "rests"
        };
        if kind != "rests" || all {
            println!("{kind:8} {:44} on {:44} gap {g:6.1} mm", bodies[ai].name, on);
        }
    }
    println!("clips={clips} floats={floats}");
}

/// `--scene <settings.json> <window.json> [--region x0,z0,x1,z1]`: the whole
/// scene at once. Every prop placed where the window has it (`GET
/// /api/window`'s `features.props`: position and yaw per group), its parts
/// built for real. Between props it reports CLIPS (a part of one prop inside
/// a part of another, past the soft / joint allowance; parts of the same
/// prop are its own joinery and not judged), and per prop SINKS (below the
/// floor at y = 0) and FLOATS (its lowest point 4 mm - 15 cm above whatever
/// is under it: meant to stand on it but doesn't; more is taken as hung or
/// mounted on purpose). Props attached to a character's bone are skipped.
fn scene_main(args: &[String]) {
    use serde_json::Value;
    let read = |p: &str| -> Value {
        let t = std::fs::read_to_string(p).expect("read");
        serde_json::from_str(t.trim_start_matches('\u{feff}')).expect("parse")
    };
    let settings = read(&args[2]);
    let window = read(&args[3]);
    let region: Option<[f32; 4]> = args.iter().position(|a| a == "--region").and_then(|i| args.get(i + 1)).map(|v| {
        let n: Vec<f32> = v.split(',').filter_map(|x| x.parse().ok()).collect();
        [n[0], n[1], n[2], n[3]]
    });
    let only: Vec<String> = args.iter().position(|a| a == "--features").and_then(|i| args.get(i + 1)).map(|v| v.split(',').map(String::from).collect()).unwrap_or_default();
    // Placement of each (feature, prop, group).
    let mut place: HashMap<(String, String, String), (Vec3, f32)> = HashMap::new();
    for p in window["features"]["props"].as_array().cloned().unwrap_or_default() {
        let pos = p["position"].as_array().map(|a| Vec3::new(a[0].as_f64().unwrap_or(0.0) as f32, a[1].as_f64().unwrap_or(0.0) as f32, a[2].as_f64().unwrap_or(0.0) as f32));
        if let Some(pos) = pos {
            let key = (p["feature"].as_str().unwrap_or("").to_string(), p["prop"].as_str().unwrap_or("").to_string(), p["group"].as_str().unwrap_or("").to_string());
            place.insert(key, (pos, p["yaw_deg"].as_f64().unwrap_or(0.0) as f32));
        }
    }
    // Bodies with the prop they belong to.
    let mut bodies: Vec<Body> = Vec::new();
    let mut owner: Vec<usize> = Vec::new();
    let mut props: Vec<String> = Vec::new();
    for f in settings["features"].as_array().cloned().unwrap_or_default() {
        let fid = f["id"].as_str().unwrap_or("").to_string();
        if !only.is_empty() && !only.contains(&fid) {
            continue;
        }
        let feature: Feature = match serde_json::from_value(f.clone()) {
            Ok(x) => x,
            Err(_) => continue,
        };
        for prop in &feature.props {
            let Some((ppos, _)) = place.get(&(fid.clone(), prop.id.clone(), String::new())) else { continue };
            if ppos.y < -100.0 {
                continue; // hidden / on a bone
            }
            if let Some(r) = region {
                if ppos.x < r[0] || ppos.x > r[2] || ppos.z < r[1] || ppos.z > r[3] {
                    continue;
                }
            }
            let pi = props.len();
            props.push(format!("{fid}/{}", prop.id));
            let mut built = bodies_of(&prop.parts);
            for b in &mut built {
                let group = prop.parts[b.part].group.clone();
                let (gp, gy) = place.get(&(fid.clone(), prop.id.clone(), group)).copied().unwrap_or_else(|| place[&(fid.clone(), prop.id.clone(), String::new())]);
                let t = Mat4::from_rotation_translation(glam::Quat::from_rotation_y(gy.to_radians()), gp);
                for p in &mut b.pos {
                    *p = t.transform_point3(*p);
                }
                for tri in &mut b.tris {
                    for v in tri.iter_mut() {
                        *v = t.transform_point3(*v);
                    }
                }
                b.lo = b.pos.iter().fold(Vec3::splat(f32::MAX), |m, p| m.min(*p));
                b.hi = b.pos.iter().fold(Vec3::splat(f32::MIN), |m, p| m.max(*p));
                b.name = format!("{}{}", props[pi], &b.name[3..]);
                owner.push(pi);
            }
            bodies.extend(built);
        }
    }
    eprintln!("{} props, {} parts", props.len(), bodies.len());
    let across: Vec<Buckets> = bodies.iter().map(|b| bucket(&b.tris, 1, 2)).collect();
    let down: Vec<Buckets> = bodies.iter().map(|b| bucket(&b.tris, 0, 2)).collect();
    let mut clips = 0;
    let mut seen = std::collections::HashSet::new();
    for (ai, a) in bodies.iter().enumerate() {
        for (bi, b) in bodies.iter().enumerate() {
            if owner[ai] == owner[bi] || !b.closed {
                continue;
            }
            if a.hi.cmplt(b.lo).any() || a.lo.cmpgt(b.hi).any() {
                continue;
            }
            let lim = if a.soft && b.soft && a.closed { SOFT_MM } else { JOINT_MM };
            let (n, depth, wlo, whi) = clip(a, Vec3::ZERO, b, &across[bi]);
            let share = if a.pos.is_empty() { 0.0 } else { n as f32 / a.pos.len() as f32 };
            if n > 0 && depth > lim && share < 0.98 && seen.insert((owner[ai], owner[bi], ai)) {
                clips += 1;
                println!("CLIPS  {:52} into {:52} {depth:6.1} mm  at x {:.2}..{:.2} y {:.2}..{:.2} z {:.2}..{:.2}", a.name, b.name, wlo.x, whi.x, wlo.y, whi.y, wlo.z, whi.z);
            }
        }
    }
    // Per prop: sinking below the floor, or standing just off what is under it.
    let mut floats = 0;
    let mut sinks = 0;
    for (pi, pname) in props.iter().enumerate() {
        let mine: Vec<usize> = (0..bodies.len()).filter(|&i| owner[i] == pi).collect();
        let low = mine.iter().map(|&i| bodies[i].lo.y).fold(f32::MAX, f32::min);
        if low < -JOINT_MM / 1000.0 && low > -0.5 {
            sinks += 1;
            println!("SINKS  {pname:52} {:.1} mm below the floor", -low * 1000.0);
        }
        // Lowest points of the whole prop, straight down to other props / the floor.
        let mut best = f32::MAX;
        let mut on = String::from("floor");
        for &i in &mine {
            let b = &bodies[i];
            for p in b.pos.iter().filter(|p| p.y < low + 0.004) {
                if p.y.max(0.0) < best {
                    best = p.y.max(0.0);
                    on = "floor".into();
                }
                for (bi, ob) in bodies.iter().enumerate() {
                    if owner[bi] == pi || ob.lo.y > p.y || p.x < ob.lo.x || p.x > ob.hi.x || p.z < ob.lo.z || p.z > ob.hi.z {
                        continue;
                    }
                    let key = ((p.x / CELL).floor() as i32, (p.z / CELL).floor() as i32);
                    let Some(list) = down[bi].get(&key) else { continue };
                    for &k in list {
                        if let Some(t) = hit(*p + Vec3::Y * 0.002, Vec3::NEG_Y, &ob.tris[k]) {
                            let t = (t - 0.002).max(0.0);
                            if t < best {
                                best = t;
                                on = ob.name.clone();
                            }
                        }
                    }
                }
            }
        }
        if best > GAP_MM / 1000.0 && best < 0.15 {
            floats += 1;
            println!("FLOATS {pname:52} {:.1} mm above {on}", best * 1000.0);
        }
    }
    println!("props={} clips={clips} sinks={sinks} floats={floats}", props.len());
}
