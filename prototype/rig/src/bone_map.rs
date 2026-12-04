//! Humanoid bone → node mapping ("Bone Map").

use std::collections::BTreeMap;

use serde_json::Value;

use crate::humanoid::HumanoidBone;

/// Which glTF node plays each humanoid bone.
///
/// Read from the VRM file, then optionally layered with [`BoneMap::overlay`]
/// or edited with [`BoneMap::set`] / [`BoneMap::remove`].
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct BoneMap {
    bones: BTreeMap<HumanoidBone, usize>,
}

impl BoneMap {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn get(&self, bone: HumanoidBone) -> Option<usize> {
        self.bones.get(&bone).copied()
    }

    pub fn set(&mut self, bone: HumanoidBone, node: usize) {
        self.bones.insert(bone, node);
    }

    pub fn remove(&mut self, bone: HumanoidBone) {
        self.bones.remove(&bone);
    }

    pub fn iter(&self) -> impl Iterator<Item = (HumanoidBone, usize)> + '_ {
        self.bones.iter().map(|(b, n)| (*b, *n))
    }

    pub fn len(&self) -> usize {
        self.bones.len()
    }

    pub fn is_empty(&self) -> bool {
        self.bones.is_empty()
    }

    /// Entries of `other` replace the same bones here; bones `other` does
    /// not mention are kept (like Yugo's Bone Map Mix).
    pub fn overlay(&mut self, other: &BoneMap) {
        for (bone, node) in other.iter() {
            self.set(bone, node);
        }
    }

    /// Humanoid bone played by `node`, if any.
    pub fn bone_of(&self, node: usize) -> Option<HumanoidBone> {
        self.bones.iter().find(|(_, n)| **n == node).map(|(b, _)| *b)
    }

    /// Required VRM bones that have no node.
    pub fn missing_required(&self) -> Vec<HumanoidBone> {
        HumanoidBone::ALL.iter().copied().filter(|b| b.is_required() && !self.bones.contains_key(b)).collect()
    }

    /// Read `extensions.VRMC_vrm.humanoid.humanBones` (1.0) or
    /// `extensions.VRM.humanoid.humanBones` (0.x). Entries with unknown names
    /// or node indices outside `0..node_count` are skipped and reported.
    pub fn from_gltf_json(json: &Value, node_count: usize) -> (Self, Vec<String>) {
        let mut map = Self::new();
        let mut warnings = Vec::new();
        // VRM 1.0 names are exact; only VRM 0.x needs the thumb renaming.
        let mut put = |name: &str, node: Option<u64>, vrm0: bool, warnings: &mut Vec<String>| {
            let bone = if vrm0 { HumanoidBone::from_name_loose(name) } else { HumanoidBone::from_name(name) };
            let Some(bone) = bone else {
                warnings.push(format!("unknown humanoid bone '{name}'"));
                return;
            };
            match node.map(|n| n as usize).filter(|&n| n < node_count) {
                Some(node) => {
                    if map.bones.values().any(|&n| n == node) {
                        warnings.push(format!("{name}: node {node} already used by another bone"));
                    }
                    map.set(bone, node);
                }
                None => warnings.push(format!("{name}: bad node index")),
            }
        };
        let ext = &json["extensions"];
        if let Some(bones) = ext["VRMC_vrm"]["humanoid"]["humanBones"].as_object() {
            for (name, entry) in bones {
                put(name, entry["node"].as_u64(), false, &mut warnings);
            }
        } else if let Some(bones) = ext["VRM"]["humanoid"]["humanBones"].as_array() {
            for entry in bones {
                // VRM 0.x uses -1 for "not assigned".
                if entry["node"].as_i64().is_some_and(|n| n < 0) {
                    continue;
                }
                put(entry["bone"].as_str().unwrap_or(""), entry["node"].as_u64(), true, &mut warnings);
            }
        } else {
            warnings.push("no humanoid section found".into());
        }
        (map, warnings)
    }
}
