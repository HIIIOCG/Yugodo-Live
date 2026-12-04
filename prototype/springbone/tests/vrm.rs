//! VRM reader: synthetic files for both versions, and the CC0 sample models
//! when they are present in `../yugodo/models/`.

use serde_json::json;
use springbone::vrm::{self, VrmVersion};
use springbone::{ColliderShape, SpringSolver, Tail, Vec3};

fn nodes() -> serde_json::Value {
    json!([
        {"name": "root", "children": [1]},
        {"name": "head", "translation": [0, 1.5, 0], "children": [2]},
        {"name": "hair1", "translation": [0, 0, -0.1], "children": [3]},
        {"name": "hair2", "translation": [0, -0.1, 0], "children": [4]},
        {"name": "hair3", "translation": [0, -0.1, 0]}
    ])
}

#[test]
fn reads_vrm1_spring_bone() {
    let doc = json!({
        "nodes": nodes(),
        "extensions": {"VRMC_springBone": {
            "specVersion": "1.0",
            "colliders": [
                {"node": 1, "shape": {"sphere": {"offset": [0, 0.05, 0], "radius": 0.09}}},
                {"node": 1, "shape": {"capsule": {"offset": [0, 0, 0], "radius": 0.02, "tail": [0, -0.2, 0]}}},
                {"node": 1, "shape": {"plane": {"offset": [0, 0, 0], "normal": [0, 1, 0]}}}
            ],
            "colliderGroups": [{"name": "head", "colliders": [0, 1, 2]}],
            "springs": [{
                "name": "hair",
                "center": 0,
                "colliderGroups": [0],
                "joints": [
                    {"node": 2, "stiffness": 0.9, "gravityPower": 0.1, "dragForce": 0.4, "hitRadius": 0.01},
                    {"node": 3},
                    {"node": 4}
                ]
            }]
        }}
    });
    let model = vrm::from_gltf_json(&doc).unwrap();
    assert_eq!(model.version, VrmVersion::Vrm1);
    let s = &model.setup;
    assert_eq!(s.colliders.len(), 2, "the unsupported plane is skipped");
    assert_eq!(model.warnings.len(), 1);
    assert_eq!(s.collider_groups, vec![vec![0, 1]]);
    assert!(matches!(s.colliders[1].shape, ColliderShape::Capsule { radius, .. } if radius == 0.02));
    let spring = &s.springs[0];
    assert_eq!(spring.center, Some(0));
    assert_eq!(spring.joints.len(), 2, "the last joint only ends the chain");
    assert_eq!(spring.joints[0].tail, Tail::Node(3));
    assert_eq!(spring.joints[0].params.stiffness, 0.9);
    // Missing values take the specification defaults.
    let d = spring.joints[1].params;
    assert_eq!((d.stiffness, d.gravity_power, d.drag_force, d.hit_radius), (1.0, 0.0, 0.5, 0.0));
    assert_eq!(d.gravity_dir, Vec3::NEG_Y);
    SpringSolver::new(&model.skeleton, &model.setup).unwrap();
}

#[test]
fn reads_vrm0_secondary_animation() {
    let doc = json!({
        "nodes": nodes(),
        "extensions": {"VRM": {"secondaryAnimation": {
            "boneGroups": [{
                "comment": "hair",
                "stiffiness": 0.7,
                "gravityPower": 0.2,
                "gravityDir": {"x": 0, "y": -1, "z": 0.5},
                "dragForce": 0.3,
                "center": -1,
                "hitRadius": 0.03,
                "bones": [2],
                "colliderGroups": [0]
            }],
            "colliderGroups": [{"node": 1, "colliders": [{"offset": {"x": 0.1, "y": 0.0, "z": 0.2}, "radius": 0.08}]}]
        }}}
    });
    let model = vrm::from_gltf_json(&doc).unwrap();
    assert_eq!(model.version, VrmVersion::Vrm0);
    let spring = &model.setup.springs[0];
    assert_eq!(spring.center, None, "-1 means no centre");
    let nodes: Vec<usize> = spring.joints.iter().map(|j| j.node).collect();
    assert_eq!(nodes, vec![2, 3, 4], "the root and all descendants");
    let p = spring.joints[0].params;
    assert_eq!(p.stiffness, 0.7, "read from the schema's 'stiffiness' spelling");
    assert_eq!(p.gravity_dir, Vec3::new(0.0, -1.0, -0.5), "Unity Z flipped to glTF");
    assert_eq!(spring.joints[2].tail, Tail::Offset(Vec3::new(0.0, -0.07, 0.0)), "virtual 7 cm leaf tail");
    match model.setup.colliders[0].shape {
        ColliderShape::Sphere { offset, radius } => {
            assert_eq!(offset, Vec3::new(0.1, 0.0, -0.2));
            assert_eq!(radius, 0.08);
        }
        _ => panic!("VRM 0.x colliders are spheres"),
    }
}

#[test]
fn malformed_input_does_not_panic() {
    assert!(vrm::load_glb(b"not a glb").is_err());
    let mut glb = b"glTF".to_vec();
    glb.extend_from_slice(&[2, 0, 0, 0, 100, 0, 0, 0, 200, 0, 0, 0, b'J', b'S', b'O', b'N']);
    assert!(vrm::load_glb(&glb).is_err(), "chunk longer than the file");
    let doc = json!({
        "nodes": [{"children": [0]}, {"children": [7]}],
        "extensions": {"VRMC_springBone": {"springs": [{"joints": [{"node": 99}, {"node": 1}]}], "colliderGroups": [{"colliders": [5]}]}}
    });
    let model = vrm::from_gltf_json(&doc).unwrap();
    assert!(model.setup.springs.is_empty());
    assert!(!model.warnings.is_empty());
}

/// The CC0 samples are not part of this crate; skip quietly when absent.
fn sample(path: &str) -> Option<Vec<u8>> {
    std::fs::read(std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../yugodo/models").join(path)).ok()
}

#[test]
fn cc0_samples_load_and_run() {
    for (path, version) in [
        ("vroid-hairsample-female/HairSample_Female.vrm", VrmVersion::Vrm0),
        ("shapell-vrm1/shapell.vrm", VrmVersion::Vrm1),
    ] {
        let Some(bytes) = sample(path) else {
            eprintln!("skipping {path}: not found");
            continue;
        };
        let model = vrm::load_glb(&bytes).unwrap();
        assert_eq!(model.version, version, "{path}");
        assert!(model.setup.joint_count() > 0, "{path}");
        let mut solver = SpringSolver::new(&model.skeleton, &model.setup).unwrap();
        let world = model.skeleton.rest_world();
        for _ in 0..240 {
            solver.step(&world, 1.0 / 60.0);
        }
        assert!(solver.poses().all(|p| p.rotation.is_finite()), "{path}");
    }
}
