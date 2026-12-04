//! Spawn placement on synthetic scenes and the four CC0 scenes.

use glam::{Vec2, Vec3};
use scene::placement::{Capsule, Collider, Spawn, SpawnKind, SpawnOptions};
use scene::{LoadOptions, Scene, load_bytes, load_file};
use std::path::PathBuf;
use std::time::Instant;

// ---- helpers ------------------------------------------------------------------------

/// (a, b, c, normal) of one triangle.
type Tri = ([f32; 3], [f32; 3], [f32; 3], [f32; 3]);

fn base64(b: &[u8]) -> String {
    const T: &[u8] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut s = String::new();
    for c in b.chunks(3) {
        let n = (c[0] as u32) << 16 | (*c.get(1).unwrap_or(&0) as u32) << 8 | *c.get(2).unwrap_or(&0) as u32;
        for k in 0..4 {
            s.push(if k <= c.len() { T[(n >> (18 - 6 * k) & 63) as usize] as char } else { '=' });
        }
    }
    s
}

/// One mesh from triangles given as (a, b, c) with the normal per triangle.
fn scene_from(tris: &[Tri]) -> Scene {
    let mut pos = Vec::new();
    let mut nrm = Vec::new();
    for (a, b, c, n) in tris {
        for p in [a, b, c] {
            pos.extend(p.iter().flat_map(|f| f.to_le_bytes()));
            nrm.extend(n.iter().flat_map(|f| f.to_le_bytes()));
        }
    }
    let count = tris.len() * 3;
    let (lo, hi) = tris.iter().flat_map(|(a, b, c, _)| [*a, *b, *c]).fold(([f32::MAX; 3], [f32::MIN; 3]), |(lo, hi), p| {
        ([lo[0].min(p[0]), lo[1].min(p[1]), lo[2].min(p[2])], [hi[0].max(p[0]), hi[1].max(p[1]), hi[2].max(p[2])])
    });
    let mut buf = pos.clone();
    buf.extend(&nrm);
    let json = format!(
        r#"{{"asset":{{"version":"2.0"}},"scene":0,"scenes":[{{"nodes":[0]}}],"nodes":[{{"mesh":0,"name":"Box"}}],
        "meshes":[{{"primitives":[{{"attributes":{{"POSITION":0,"NORMAL":1}},"material":0}}]}}],
        "materials":[{{"doubleSided":true}}],
        "accessors":[{{"bufferView":0,"componentType":5126,"count":{count},"type":"VEC3","min":{lo:?},"max":{hi:?}}},
                     {{"bufferView":1,"componentType":5126,"count":{count},"type":"VEC3"}}],
        "bufferViews":[{{"buffer":0,"byteLength":{pl}}},{{"buffer":0,"byteOffset":{pl},"byteLength":{pl}}}],
        "buffers":[{{"byteLength":{bl},"uri":"data:application/octet-stream;base64,{b64}"}}]}}"#,
        pl = pos.len(),
        bl = buf.len(),
        b64 = base64(&buf)
    );
    load_bytes(json.as_bytes(), "synthetic.gltf", None, LoadOptions::default()).unwrap()
}

/// Axis-aligned quad as two triangles; `n` is the facing.
fn quad(c: [[f32; 3]; 4], n: [f32; 3]) -> Vec<Tri> {
    vec![(c[0], c[1], c[2], n), (c[0], c[2], c[3], n)]
}

/// A floor at y = 0 (20 x 20 m) and a closed 3 x 2 x 3 m box centred at the origin, normals outwards.
fn floor_and_block() -> Scene {
    let mut t = quad([[-10.0, 0.0, -10.0], [10.0, 0.0, -10.0], [10.0, 0.0, 10.0], [-10.0, 0.0, 10.0]], [0.0, 1.0, 0.0]);
    let (x, y, z) = (1.5, 2.0, 1.5);
    t.extend(quad([[-x, y, -z], [x, y, -z], [x, y, z], [-x, y, z]], [0.0, 1.0, 0.0])); // top
    t.extend(quad([[-x, 0.01, -z], [x, 0.01, -z], [x, 0.01, z], [-x, 0.01, z]], [0.0, -1.0, 0.0])); // bottom
    t.extend(quad([[-x, 0.0, z], [x, 0.0, z], [x, y, z], [-x, y, z]], [0.0, 0.0, 1.0]));
    t.extend(quad([[-x, 0.0, -z], [x, 0.0, -z], [x, y, -z], [-x, y, -z]], [0.0, 0.0, -1.0]));
    t.extend(quad([[x, 0.0, -z], [x, 0.0, z], [x, y, z], [x, y, -z]], [1.0, 0.0, 0.0]));
    t.extend(quad([[-x, 0.0, -z], [-x, 0.0, z], [-x, y, z], [-x, y, -z]], [-1.0, 0.0, 0.0]));
    scene_from(&t)
}

/// Independent check of a returned spot.
fn assert_valid(c: &Collider, s: &Spawn, cap: Capsule, what: &str) {
    assert_ne!(s.kind, SpawnKind::Outside, "{what}: no spot found");
    let p = s.position;
    let o = SpawnOptions::default();
    assert!(!c.capsule_overlaps(Capsule { height: cap.height + o.headroom, ..cap }, p, o.skin), "{what}: capsule inside geometry at {p:?}");
    let g = c.ground_below(p.x, p.z, p.y + 0.01).unwrap_or_else(|| panic!("{what}: no floor under {p:?}"));
    assert!((g.y - p.y).abs() < 1e-3, "{what}: feet {p:?} not on the floor {}", g.y);
    assert!(g.normal.y >= 30f32.to_radians().cos(), "{what}: floor too steep or facing down {:?}", g.normal);
    assert!(!c.inside_solid(p.x, p.y + 0.05, p.z), "{what}: inside a closed solid");
}

fn assets(rel: &str) -> Option<Scene> {
    let p = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../yugodo/scenes").join(rel);
    if !p.exists() {
        eprintln!("skipped: {}", p.display());
        return None;
    }
    Some(load_file(&p).unwrap())
}

// ---- synthetic --------------------------------------------------------------------------

#[test]
fn ground_rays_and_capsule_overlap() {
    let s = floor_and_block();
    let c = Collider::build(&s);
    let hits = c.ground_hits(0.0, 0.0);
    assert_eq!(hits.len(), 3, "block top, block bottom, floor: {hits:?}");
    assert_eq!((hits[0].y, hits[0].normal.y), (2.0, 1.0));
    assert_eq!(hits[1].normal.y, -1.0, "the block's underside faces down");
    assert_eq!(c.ground_below(5.0, 5.0, 1.0).map(|h| h.y), Some(0.0));
    assert_eq!(c.ceiling_above(0.0, 0.0, 0.5).map(|h| h.y), Some(2.0));
    let cap = Capsule::default();
    assert!(c.inside_solid(0.0, 0.05, 0.0), "under the block's top, which faces up");
    assert!(!c.inside_solid(5.0, 0.05, 5.0));
    assert!(c.capsule_overlaps(cap, Vec3::new(1.4, 0.0, 0.0), 0.05), "touches the block's side");
    assert!(!c.capsule_overlaps(cap, Vec3::new(2.0, 0.0, 0.0), 0.05));
    assert!(!c.capsule_overlaps(cap, Vec3::new(0.0, 2.0, 0.0), 0.05), "on top of the block");
}

#[test]
fn never_inside_the_block_at_the_origin() {
    // The stage bug: the origin is inside a hollow block 2 m high, enough
    // room for a 1.7 m capsule; standing there must be refused.
    let s = floor_and_block();
    let c = Collider::build(&s);
    let cap = Capsule::default();
    let sp = c.find_spawn(cap, &SpawnOptions::default());
    assert_valid(&c, &sp, cap, "block");
    assert_eq!(sp.kind, SpawnKind::Search);
    // The closest valid floor to the origin is the block's top (2 m), right above it.
    assert_eq!(sp.position, Vec3::new(0.0, 2.0, 0.0));
    // Asking for floor level 0 instead steps off the block, onto the floor next to it.
    let low = c.find_spawn(cap, &SpawnOptions { preferred_height: 0.0, max_step: 0.1, ..SpawnOptions::default() });
    assert_valid(&c, &low, cap, "block, low");
    let o = SpawnOptions { preferred: Some(Vec2::new(0.0, 0.0)), ..SpawnOptions::default() };
    // A capsule taller than the block's top would allow is fine on top (open sky).
    let tall = Capsule { height: 3.0, radius: 0.25 };
    assert_valid(&c, &c.find_spawn(tall, &o), tall, "tall");
}

#[test]
fn steep_ramp_only_gives_outside() {
    // A 45 degree ramp is the only geometry.
    let s = scene_from(&quad([[-2.0, 0.0, -2.0], [2.0, 0.0, -2.0], [2.0, 4.0, 2.0], [-2.0, 4.0, 2.0]], [0.0, std::f32::consts::FRAC_1_SQRT_2, -std::f32::consts::FRAC_1_SQRT_2]));
    let c = Collider::build(&s);
    let sp = c.find_spawn(Capsule::default(), &SpawnOptions::default());
    assert_eq!(sp.kind, SpawnKind::Outside);
    assert!(sp.position.z > c.bounds_max.z, "in front of the scene");
    // Raising the slope limit is not enough: an upright capsule cuts into a
    // 45 degree slope, and the footprint is not supported within max_step.
    let still = c.find_spawn(Capsule::default(), &SpawnOptions { max_slope_deg: 50.0, ..SpawnOptions::default() });
    assert_eq!(still.kind, SpawnKind::Outside);
    // A gentle 20 degree ramp is fine.
    let rise = 4.0 * 20f32.to_radians().tan();
    let n = Vec3::new(0.0, 4.0, -rise).normalize().to_array();
    let gentle = scene_from(&quad([[-2.0, 0.0, -2.0], [2.0, 0.0, -2.0], [2.0, rise, 2.0], [-2.0, rise, 2.0]], n));
    let c = Collider::build(&gentle);
    let ok = c.find_spawn(Capsule::default(), &SpawnOptions::default());
    assert_valid(&c, &ok, Capsule::default(), "20 degree ramp");
    assert_eq!(ok.kind, SpawnKind::Search);
}

#[test]
fn several_characters_side_by_side() {
    let s = floor_and_block();
    let c = Collider::build(&s);
    let cap = Capsule::default();
    let o = SpawnOptions { preferred: Some(Vec2::new(4.0, 4.0)), ..SpawnOptions::default() };
    let row = c.find_spawns(cap, &o, 5, 0.8);
    assert_eq!(row.len(), 5);
    for (i, a) in row.iter().enumerate() {
        assert_valid(&c, a, cap, "row");
        for b in &row[i + 1..] {
            assert!(Vec2::new(a.position.x - b.position.x, a.position.z - b.position.z).length() >= 2.0 * cap.radius, "overlapping characters");
        }
    }
    // Same floor, spaced along X.
    assert!(row.iter().all(|s| s.position.y == 0.0 && (s.position.z - 4.0).abs() < 0.5));
    assert!((row[1].position.x - row[0].position.x - 0.8).abs() < 1e-4);
    assert_eq!(c.find_spawns(cap, &o, 0, 1.0).len(), 0);
}

// ---- the four scenes ------------------------------------------------------------------------

fn run(rel: &str) -> Option<(Scene, Collider, Spawn, f64, f64)> {
    let s = assets(rel)?;
    let t = Instant::now();
    let c = Collider::build(&s);
    let build = t.elapsed().as_secs_f64() * 1000.0;
    let t = Instant::now();
    let sp = c.find_spawn(Capsule::default(), &SpawnOptions::default());
    let search = t.elapsed().as_secs_f64() * 1000.0;
    eprintln!("{rel}: build {build:.1} ms, search {search:.2} ms, {:?} at {:?} ({} tested)", sp.kind, sp.position, sp.tested);
    assert_valid(&c, &sp, Capsule::default(), rel);
    // Generous bounds: debug builds are ~10x slower than release.
    assert!(build < 5000.0 && search < 2000.0, "{rel}: too slow");
    let row = c.find_spawns(Capsule::default(), &SpawnOptions::default(), 3, 1.0);
    for r in &row {
        assert_valid(&c, r, Capsule::default(), rel);
    }
    Some((s, c, sp, build, search))
}

#[test]
fn concert_stage_stands_on_the_stage() {
    let Some((s, c, sp, ..)) = run("ipoly3d-concert-stage/concert.gltf") else { return };
    // Not inside the black stage block at the origin: on its top (2.1 m) or in front.
    assert!(c.inside_solid(0.0, 0.2, 0.0), "the origin really is inside the block");
    let stage = s.nodes.iter().find(|n| n.name == "stage.005").unwrap();
    let top = stage.world.w_axis.y;
    eprintln!("stage.005 origin y {top}");
    assert!((sp.position.y - 2.1033).abs() < 0.01 || sp.position.z > 0.5, "{sp:?}");
}

#[test]
fn room_stands_on_the_floor() {
    let Some((_, c, sp, ..)) = run("shapespark-example-room/shapespark-example-room.glb") else { return };
    assert_eq!(sp.position.y, 0.0);
    assert!(matches!(&sp.kind, SpawnKind::Hint(n) if n == "Floor"), "{:?}", sp.kind);
    // Without hints, starting at the origin, it also finds the floor.
    let o = SpawnOptions { preferred: Some(Vec2::ZERO), ..SpawnOptions::default() };
    let at = c.find_spawn(Capsule::default(), &o);
    assert_valid(&c, &at, Capsule::default(), "room origin");
    assert!(at.position.y.abs() < 0.05);
}

#[test]
fn hubs_scenes() {
    if let Some((_, c, sp, ..)) = run("hubs-wide-open-space/Wide_Open_Space_by_Hubs_Team_id_JLAAZf9.glb") {
        assert!(matches!(&sp.kind, SpawnKind::Hint(n) if n.contains("spawn-point")), "{:?}", sp.kind);
        assert_eq!(sp.position, Vec3::new(0.0, -0.1, -2.0));
        let _ = c;
    }
    if let Some((_, c, sp, ..)) = run("hubs-surrounded-lake/Surrounded_Lake_by_Hubs_Team_id_UNzm1IH.glb") {
        // The spawn points stand on the water (Hubs lets avatars walk on it);
        // by default water is not ground, so the search ends on the shore.
        assert_eq!(sp.kind, SpawnKind::Search);
        // Allowing transparent ground gives the authored spawn point on the water.
        let w = c.find_spawn(Capsule::default(), &SpawnOptions { transparent_ground: true, ..SpawnOptions::default() });
        assert!(matches!(&w.kind, SpawnKind::Hint(n) if n.contains("spawn-point")), "{:?}", w.kind);
        assert!((w.position.y + 0.1).abs() < 0.01, "on the water surface: {:?}", w.position);
    }
}
