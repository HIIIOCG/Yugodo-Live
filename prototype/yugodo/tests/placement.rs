//! Automatic places in a scene keep clear of characters placed by hand
//! (`scenery::spots_avoiding`), on the CC0 scenes in `scenes/`. Skipped
//! when a scene file is missing.

use glam::{Vec2, Vec3};
use scene::placement::{Capsule, Collider, SpawnKind, SpawnOptions};
use std::path::PathBuf;
use yugodo::scenery::spots_avoiding;

fn collider(rel: &str) -> Option<Collider> {
    let path = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("scenes").join(rel);
    if !path.is_file() {
        eprintln!("SKIP {rel}: not found");
        return None;
    }
    let scene = scene::load_file(&path).expect("scene loads");
    Some(Collider::build(&scene))
}

fn apart(a: Vec3, b: Vec3) -> f32 {
    Vec2::new(a.x - b.x, a.z - b.z).length()
}

fn check(rel: &str) {
    let Some(ground) = collider(rel) else { return };
    let capsule = Capsule { height: 1.6, radius: 0.25 };
    let opts = SpawnOptions::default();
    let clear = capsule.radius * 2.0 + 0.05;
    // Where two characters stand with nobody placed by hand.
    let usual = ground.find_spawns(capsule, &opts, 2, 0.8);
    assert_eq!(spots_avoiding(&ground, capsule, &opts, 2, 0.8, &[]), usual, "{rel}: nobody to avoid");
    // A character placed by hand exactly where the first one would stand,
    // and one where the second would: the two automatic ones go elsewhere.
    for hand in [vec![usual[0].position], vec![usual[0].position, usual[1].position]] {
        let spots = spots_avoiding(&ground, capsule, &opts, 2, 0.8, &hand);
        assert_eq!(spots.len(), 2, "{rel}");
        for spot in &spots {
            assert_ne!(spot.kind, SpawnKind::Outside, "{rel}: room enough inside");
            for h in &hand {
                assert!(apart(spot.position, *h) >= clear - 1e-3, "{rel}: {spot:?} too near {h}");
            }
            // Still a place to stand.
            assert!(ground.stand_at(capsule, spot.position.x, spot.position.z, &opts).is_some(), "{rel}: {spot:?}");
        }
        assert!(apart(spots[0].position, spots[1].position) >= clear - 1e-3, "{rel}: the two apart");
    }
}

#[test]
fn automatic_places_keep_clear_of_hand_placed_in_the_room() {
    check("shapespark-example-room/shapespark-example-room.glb");
}

#[test]
fn automatic_places_keep_clear_of_hand_placed_on_the_stage() {
    check("ipoly3d-concert-stage/concert.gltf");
}
