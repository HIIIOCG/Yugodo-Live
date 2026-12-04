//! Reads the skeleton and spring settings out of a `.vrm` (binary glTF) file.
//!
//! Only the JSON chunk is parsed; meshes, textures and other data are ignored.
//! The input is treated as untrusted: every index is range-checked and bad
//! entries are skipped with a warning rather than causing a panic.

use glam::{Mat4, Quat, Vec3};
use serde_json::Value;

use crate::model::{Collider, ColliderShape, JointParams, Node, Skeleton, Spring, SpringSetup};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum VrmVersion {
    /// `extensions.VRM.secondaryAnimation`
    Vrm0,
    /// `extensions.VRMC_springBone`
    Vrm1,
}

#[derive(Clone, Debug)]
pub struct VrmSprings {
    pub version: VrmVersion,
    pub skeleton: Skeleton,
    pub setup: SpringSetup,
    /// Entries that were skipped (bad indices, unknown shapes, ...).
    pub warnings: Vec<String>,
}

/// Extract the JSON chunk of a binary glTF file.
pub fn glb_json(bytes: &[u8]) -> Result<&[u8], String> {
    let u32_at = |offset: usize| -> Result<u32, String> {
        bytes
            .get(offset..offset + 4)
            .map(|b| u32::from_le_bytes([b[0], b[1], b[2], b[3]]))
            .ok_or_else(|| "file is shorter than its header".to_string())
    };
    if bytes.get(0..4) != Some(b"glTF") {
        return Err("not a binary glTF / VRM file (missing glTF magic)".into());
    }
    let length = u32_at(12)? as usize;
    if u32_at(16)? != 0x4E4F_534A {
        return Err("first chunk is not JSON".into());
    }
    bytes.get(20..20 + length).ok_or_else(|| "JSON chunk runs past the end of the file".into())
}

/// Read a `.vrm` / `.glb` file's bytes.
pub fn load_glb(bytes: &[u8]) -> Result<VrmSprings, String> {
    let json: Value = serde_json::from_slice(glb_json(bytes)?).map_err(|e| format!("invalid JSON: {e}"))?;
    from_gltf_json(&json)
}

/// Read an already parsed glTF JSON document.
pub fn from_gltf_json(json: &Value) -> Result<VrmSprings, String> {
    let mut warnings = Vec::new();
    let skeleton = read_nodes(json, &mut warnings)?;
    let ext = &json["extensions"];
    let (version, setup) = if ext.get("VRMC_springBone").is_some() {
        (VrmVersion::Vrm1, read_vrm1(&ext["VRMC_springBone"], &skeleton, &mut warnings))
    } else if ext["VRM"].get("secondaryAnimation").is_some() {
        (VrmVersion::Vrm0, read_vrm0(&ext["VRM"]["secondaryAnimation"], &skeleton, &mut warnings))
    } else if ext.get("VRMC_vrm").is_some() {
        (VrmVersion::Vrm1, SpringSetup::default())
    } else if ext.get("VRM").is_some() {
        (VrmVersion::Vrm0, SpringSetup::default())
    } else {
        return Err("no VRM extension found".into());
    };
    Ok(VrmSprings { version, skeleton, setup, warnings })
}

fn f32_of(v: &Value, default: f32) -> f32 {
    v.as_f64().map(|x| x as f32).filter(|x| x.is_finite()).unwrap_or(default)
}

fn vec3_array(v: &Value, default: Vec3) -> Vec3 {
    match v.as_array() {
        Some(a) if a.len() == 3 => Vec3::new(f32_of(&a[0], default.x), f32_of(&a[1], default.y), f32_of(&a[2], default.z)),
        _ => default,
    }
}

fn vec3_xyz(v: &Value, default: Vec3) -> Vec3 {
    if v.is_object() {
        Vec3::new(f32_of(&v["x"], default.x), f32_of(&v["y"], default.y), f32_of(&v["z"], default.z))
    } else {
        default
    }
}

fn index_of(v: &Value) -> Option<usize> {
    v.as_u64().map(|x| x as usize)
}

fn read_nodes(json: &Value, warnings: &mut Vec<String>) -> Result<Skeleton, String> {
    let nodes = json["nodes"].as_array().ok_or("glTF has no nodes")?;
    let mut out: Vec<Node> = nodes
        .iter()
        .enumerate()
        .map(|(i, n)| {
            let (scale, rotation, translation) = match n["matrix"].as_array() {
                Some(m) if m.len() == 16 => {
                    let cols: Vec<f32> = m.iter().map(|x| f32_of(x, 0.0)).collect();
                    Mat4::from_cols_slice(&cols).to_scale_rotation_translation()
                }
                _ => {
                    let r = match n["rotation"].as_array() {
                        Some(a) if a.len() == 4 => {
                            Quat::from_xyzw(f32_of(&a[0], 0.0), f32_of(&a[1], 0.0), f32_of(&a[2], 0.0), f32_of(&a[3], 1.0))
                        }
                        _ => Quat::IDENTITY,
                    };
                    (vec3_array(&n["scale"], Vec3::ONE), r.normalize(), vec3_array(&n["translation"], Vec3::ZERO))
                }
            };
            Node {
                name: n["name"].as_str().map(str::to_owned).unwrap_or_else(|| format!("node{i}")),
                parent: None,
                translation,
                rotation: if rotation.is_finite() { rotation } else { Quat::IDENTITY },
                scale,
            }
        })
        .collect();
    let count = out.len();
    for (i, n) in nodes.iter().enumerate() {
        for c in n["children"].as_array().into_iter().flatten() {
            match index_of(c) {
                Some(c) if c < count && c != i && out[c].parent.is_none() => out[c].parent = Some(i),
                Some(c) => warnings.push(format!("node {i}: child {c} ignored")),
                None => {}
            }
        }
    }
    let skeleton = Skeleton { nodes: out };
    // glTF forbids parent cycles, but a hostile file could contain one.
    for i in 0..count {
        if skeleton.is_ancestor(i, i) {
            return Err(format!("node {i} is its own ancestor"));
        }
    }
    Ok(skeleton)
}

fn read_vrm1(spring_bone: &Value, skeleton: &Skeleton, warnings: &mut Vec<String>) -> SpringSetup {
    let n = skeleton.nodes.len();
    let mut setup = SpringSetup::default();
    // Collider index in the file -> index in `setup.colliders`.
    let mut collider_map = Vec::new();
    for (i, c) in spring_bone["colliders"].as_array().into_iter().flatten().enumerate() {
        let node = index_of(&c["node"]).filter(|&x| x < n);
        let shape = &c["shape"];
        // Sphere and capsule only; extended shapes (planes, inside colliders) are skipped.
        let parsed = shape
            .get("sphere")
            .map(|s| ColliderShape::Sphere { offset: vec3_array(&s["offset"], Vec3::ZERO), radius: f32_of(&s["radius"], 0.0).max(0.0) })
            .or_else(|| {
                shape.get("capsule").map(|s| ColliderShape::Capsule {
                    offset: vec3_array(&s["offset"], Vec3::ZERO),
                    tail: vec3_array(&s["tail"], Vec3::ZERO),
                    radius: f32_of(&s["radius"], 0.0).max(0.0),
                })
            });
        match (node, parsed) {
            (Some(node), Some(shape)) => {
                collider_map.push(Some(setup.colliders.len()));
                setup.colliders.push(Collider { node, shape });
            }
            _ => {
                warnings.push(format!("collider {i}: missing node or unsupported shape, skipped"));
                collider_map.push(None);
            }
        }
    }
    for g in spring_bone["colliderGroups"].as_array().into_iter().flatten() {
        let members = g["colliders"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(|c| index_of(c).and_then(|c| collider_map.get(c).copied().flatten()))
            .collect();
        setup.collider_groups.push(members);
    }
    let group_count = setup.collider_groups.len();
    for (si, s) in spring_bone["springs"].as_array().into_iter().flatten().enumerate() {
        let mut joints = Vec::new();
        for j in s["joints"].as_array().into_iter().flatten() {
            let Some(node) = index_of(&j["node"]).filter(|&x| x < n) else {
                warnings.push(format!("spring {si}: joint with a bad node, chain cut there"));
                break;
            };
            let d = JointParams::default();
            joints.push((
                node,
                JointParams {
                    stiffness: f32_of(&j["stiffness"], d.stiffness).max(0.0),
                    gravity_power: f32_of(&j["gravityPower"], d.gravity_power).max(0.0),
                    gravity_dir: vec3_array(&j["gravityDir"], d.gravity_dir),
                    drag_force: f32_of(&j["dragForce"], d.drag_force).clamp(0.0, 1.0),
                    hit_radius: f32_of(&j["hitRadius"], d.hit_radius).max(0.0),
                },
            ));
        }
        let groups = s["colliderGroups"].as_array().into_iter().flatten().filter_map(index_of).filter(|&g| g < group_count).collect();
        let center = index_of(&s["center"]).filter(|&c| c < n);
        let name = s["name"].as_str().unwrap_or("").to_owned();
        let spring = Spring::from_chain(name, &joints, groups, center);
        if !spring.joints.is_empty() {
            setup.springs.push(spring);
        }
    }
    remove_duplicate_joints(&mut setup, warnings);
    setup
}

fn read_vrm0(secondary: &Value, skeleton: &Skeleton, warnings: &mut Vec<String>) -> SpringSetup {
    let n = skeleton.nodes.len();
    let mut setup = SpringSetup::default();
    // UniVRM 0.x exports with the Z axis reversed relative to Unity, and the
    // collider offsets and gravity directions are stored in Unity space.
    let flip_z = |v: Vec3| Vec3::new(v.x, v.y, -v.z);
    for (gi, g) in secondary["colliderGroups"].as_array().into_iter().flatten().enumerate() {
        let mut members = Vec::new();
        if let Some(node) = index_of(&g["node"]).filter(|&x| x < n) {
            for c in g["colliders"].as_array().into_iter().flatten() {
                members.push(setup.colliders.len());
                setup.colliders.push(Collider {
                    node,
                    shape: ColliderShape::Sphere { offset: flip_z(vec3_xyz(&c["offset"], Vec3::ZERO)), radius: f32_of(&c["radius"], 0.0).max(0.0) },
                });
            }
        } else {
            warnings.push(format!("collider group {gi}: bad node, skipped"));
        }
        setup.collider_groups.push(members);
    }
    let group_count = setup.collider_groups.len();
    for (bi, g) in secondary["boneGroups"].as_array().into_iter().flatten().enumerate() {
        let params = JointParams {
            // The VRM 0.x schema really spells it "stiffiness".
            stiffness: f32_of(&g["stiffiness"], f32_of(&g["stiffness"], 1.0)).max(0.0),
            gravity_power: f32_of(&g["gravityPower"], 0.0).max(0.0),
            gravity_dir: flip_z(vec3_xyz(&g["gravityDir"], Vec3::new(0.0, -1.0, 0.0))),
            drag_force: f32_of(&g["dragForce"], 0.4).clamp(0.0, 1.0),
            hit_radius: f32_of(&g["hitRadius"], 0.02).max(0.0),
        };
        let roots: Vec<usize> = g["bones"].as_array().into_iter().flatten().filter_map(index_of).filter(|&b| b < n).collect();
        let groups = g["colliderGroups"].as_array().into_iter().flatten().filter_map(index_of).filter(|&c| c < group_count).collect();
        // -1 means "no centre".
        let center = g["center"].as_i64().filter(|&c| c >= 0).map(|c| c as usize).filter(|&c| c < n);
        let name = g["comment"].as_str().unwrap_or("").to_owned();
        let spring = Spring::from_vrm0_group(if name.is_empty() { format!("group{bi}") } else { name }, skeleton, &roots, params, groups, center);
        if !spring.joints.is_empty() {
            setup.springs.push(spring);
        }
    }
    remove_duplicate_joints(&mut setup, warnings);
    setup
}

/// A node listed by two springs (it happens in real VRM 0.x files when one
/// group's root lies under another's) is kept only in the first.
fn remove_duplicate_joints(setup: &mut SpringSetup, warnings: &mut Vec<String>) {
    let mut seen = std::collections::HashSet::new();
    for spring in &mut setup.springs {
        let before = spring.joints.len();
        spring.joints.retain(|j| seen.insert(j.node));
        if spring.joints.len() != before {
            warnings.push(format!("spring '{}': {} joint(s) already simulated by an earlier spring", spring.name, before - spring.joints.len()));
        }
    }
    setup.springs.retain(|s| !s.joints.is_empty());
}
