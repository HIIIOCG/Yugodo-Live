//! Minimal binary glTF access: the JSON chunk, the BIN chunk, and skins
//! (joint lists and inverse bind matrices). Input is untrusted: every
//! offset and length is checked.

use glam::{Mat4, Vec3};
use serde_json::Value;

/// One glTF skin.
#[derive(Clone, Debug, PartialEq)]
pub struct Skin {
    /// Node index of each joint, in the order the vertex `JOINTS_0` refer to.
    pub joints: Vec<usize>,
    /// One per joint; identity when the file has none.
    pub inverse_bind: Vec<Mat4>,
}

/// Split a GLB into its JSON document and (optional) BIN chunk.
pub fn split(bytes: &[u8]) -> Result<(Value, Option<&[u8]>), String> {
    let u32_at = |offset: usize| -> Result<u32, String> {
        bytes
            .get(offset..offset + 4)
            .map(|b| u32::from_le_bytes([b[0], b[1], b[2], b[3]]))
            .ok_or_else(|| "file is shorter than its header".to_string())
    };
    if bytes.get(0..4) != Some(b"glTF") {
        return Err("not a binary glTF / VRM file".into());
    }
    let json_len = u32_at(12)? as usize;
    if u32_at(16)? != 0x4E4F_534A {
        return Err("first chunk is not JSON".into());
    }
    let json_bytes = bytes.get(20..20 + json_len).ok_or("JSON chunk runs past the end of the file")?;
    let json: Value = serde_json::from_slice(json_bytes).map_err(|e| format!("invalid JSON: {e}"))?;
    let bin_start = 20 + json_len;
    let bin = if bytes.len() >= bin_start + 8 && u32_at(bin_start + 4)? == 0x004E_4942 {
        let len = u32_at(bin_start)? as usize;
        Some(bytes.get(bin_start + 8..bin_start + 8 + len).ok_or("BIN chunk runs past the end of the file")?)
    } else {
        None
    };
    Ok((json, bin))
}

fn accessor_mat4s(json: &Value, bin: Option<&[u8]>, index: usize) -> Result<Vec<Mat4>, String> {
    let acc = &json["accessors"][index];
    if acc["componentType"].as_u64() != Some(5126) || acc["type"].as_str() != Some("MAT4") {
        return Err(format!("accessor {index} is not FLOAT MAT4"));
    }
    if acc.get("sparse").is_some() {
        return Err(format!("accessor {index}: sparse accessors are not supported"));
    }
    let count = acc["count"].as_u64().ok_or("accessor without count")? as usize;
    let view = &json["bufferViews"][acc["bufferView"].as_u64().ok_or("accessor without bufferView")? as usize];
    if view["buffer"].as_u64() != Some(0) {
        return Err("only the GLB's own buffer 0 is supported".into());
    }
    let bin = bin.ok_or("file has no BIN chunk")?;
    let start = view["byteOffset"].as_u64().unwrap_or(0) as usize + acc["byteOffset"].as_u64().unwrap_or(0) as usize;
    let stride = view["byteStride"].as_u64().map_or(64, |s| s as usize).max(64);
    let view_end = view["byteOffset"].as_u64().unwrap_or(0) as usize + view["byteLength"].as_u64().unwrap_or(0) as usize;
    let mut out = Vec::with_capacity(count.min(4096));
    for i in 0..count {
        let at = start + i * stride;
        let chunk = bin.get(at..at + 64).filter(|_| at + 64 <= view_end).ok_or("inverse bind matrices run past their buffer view")?;
        let mut cols = [0.0f32; 16];
        for (k, c) in cols.iter_mut().enumerate() {
            *c = f32::from_le_bytes([chunk[k * 4], chunk[k * 4 + 1], chunk[k * 4 + 2], chunk[k * 4 + 3]]);
        }
        let m = Mat4::from_cols_array(&cols);
        if !m.is_finite() {
            return Err("non-finite inverse bind matrix".into());
        }
        out.push(m);
    }
    Ok(out)
}

/// Read every skin. Skins that refer to missing nodes are reported and skipped.
pub fn skins(json: &Value, bin: Option<&[u8]>, node_count: usize) -> (Vec<Skin>, Vec<String>) {
    let mut out = Vec::new();
    let mut warnings = Vec::new();
    for (si, skin) in json["skins"].as_array().into_iter().flatten().enumerate() {
        let joints: Option<Vec<usize>> = skin["joints"]
            .as_array()
            .map(|a| a.iter().map(|j| j.as_u64().map(|j| j as usize).filter(|&j| j < node_count)).collect::<Option<Vec<_>>>())
            .unwrap_or(None);
        let Some(joints) = joints else {
            warnings.push(format!("skin {si}: bad joint list, skipped"));
            continue;
        };
        let inverse_bind = match skin["inverseBindMatrices"].as_u64() {
            None => vec![Mat4::IDENTITY; joints.len()],
            Some(a) => match accessor_mat4s(json, bin, a as usize) {
                Ok(m) if m.len() >= joints.len() => m[..joints.len()].to_vec(),
                Ok(_) => {
                    warnings.push(format!("skin {si}: fewer inverse bind matrices than joints, skipped"));
                    continue;
                }
                Err(e) => {
                    warnings.push(format!("skin {si}: {e}, skipped"));
                    continue;
                }
            },
        };
        out.push(Skin { joints, inverse_bind });
    }
    (out, warnings)
}

/// Read an accessor of FLOAT / UNSIGNED_BYTE / UNSIGNED_SHORT /
/// UNSIGNED_INT components as up to four `f32` per element (integers keep
/// their value unless the accessor is `normalized`; u32 indices are exact up
/// to 2^24). Unused components are 0.
pub fn read_accessor(json: &Value, bin: &[u8], index: usize) -> Result<Vec<[f32; 4]>, String> {
    let acc = &json["accessors"][index];
    if acc.get("sparse").is_some() {
        return Err(format!("accessor {index}: sparse accessors are not supported"));
    }
    let comps = match acc["type"].as_str() {
        Some("SCALAR") => 1,
        Some("VEC2") => 2,
        Some("VEC3") => 3,
        Some("VEC4") => 4,
        _ => return Err(format!("accessor {index}: unsupported type")),
    };
    let (size, kind) = match acc["componentType"].as_u64() {
        Some(5126) => (4, 0),
        Some(5121) => (1, 1),
        Some(5123) => (2, 2),
        Some(5125) => (4, 3),
        _ => return Err(format!("accessor {index}: unsupported component type")),
    };
    let normalized = acc["normalized"].as_bool().unwrap_or(false);
    let count = acc["count"].as_u64().ok_or("accessor without count")? as usize;
    let view = &json["bufferViews"][acc["bufferView"].as_u64().ok_or("accessor without bufferView")? as usize];
    if view["buffer"].as_u64() != Some(0) {
        return Err("only the GLB's own buffer 0 is supported".into());
    }
    let view_start = view["byteOffset"].as_u64().unwrap_or(0) as usize;
    let view_end = view_start + view["byteLength"].as_u64().unwrap_or(0) as usize;
    let start = view_start + acc["byteOffset"].as_u64().unwrap_or(0) as usize;
    let element = size * comps;
    let stride = view["byteStride"].as_u64().map_or(element, |s| s as usize).max(element);
    if count > 0 && start + (count - 1) * stride + element > view_end.min(bin.len()) {
        return Err(format!("accessor {index} runs past its buffer view"));
    }
    let mut out = Vec::with_capacity(count);
    for i in 0..count {
        let at = start + i * stride;
        let mut v = [0.0f32; 4];
        for (c, slot) in v.iter_mut().enumerate().take(comps) {
            let p = at + c * size;
            *slot = match kind {
                0 => f32::from_le_bytes([bin[p], bin[p + 1], bin[p + 2], bin[p + 3]]),
                1 => {
                    let x = bin[p] as f32;
                    if normalized { x / 255.0 } else { x }
                }
                3 => u32::from_le_bytes([bin[p], bin[p + 1], bin[p + 2], bin[p + 3]]) as f32,
                _ => {
                    let x = u16::from_le_bytes([bin[p], bin[p + 1]]) as f32;
                    if normalized { x / 65535.0 } else { x }
                }
            };
        }
        out.push(v);
    }
    Ok(out)
}

/// One skinned vertex in the rest pose.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct RestVertex {
    /// Model-space position, skinned with the rest pose.
    pub position: Vec3,
    /// Node with the largest skin weight.
    pub node: usize,
}

/// Every vertex of every skinned mesh, skinned with `rest_world` (one
/// matrix per node). Accessors shared by several primitives are read once.
/// Primitives that cannot be read are skipped and reported.
pub fn rest_vertices(json: &Value, bin: Option<&[u8]>, rest_world: &[Mat4]) -> (Vec<RestVertex>, Vec<String>) {
    let mut out = Vec::new();
    let mut warnings = Vec::new();
    let Some(bin) = bin else { return (out, warnings) };
    let node_count = rest_world.len();
    let (skins, _) = skins(json, Some(bin), node_count);
    let mut seen = std::collections::HashSet::new();
    for node in json["nodes"].as_array().into_iter().flatten() {
        let (Some(mesh), Some(skin)) = (node["mesh"].as_u64(), node["skin"].as_u64()) else { continue };
        let Some(skin) = skins.get(skin as usize) else { continue };
        let palette: Vec<Mat4> = skin.joints.iter().zip(&skin.inverse_bind).map(|(j, ibm)| rest_world[*j] * *ibm).collect();
        for prim in json["meshes"][mesh as usize]["primitives"].as_array().into_iter().flatten() {
            let a = &prim["attributes"];
            let (Some(p), Some(j), Some(w)) = (a["POSITION"].as_u64(), a["JOINTS_0"].as_u64(), a["WEIGHTS_0"].as_u64()) else { continue };
            if !seen.insert((p, j, w, skin.joints.as_ptr() as usize)) {
                continue;
            }
            type Columns = (Vec<[f32; 4]>, Vec<[f32; 4]>, Vec<[f32; 4]>);
            let read = || -> Result<Columns, String> {
                Ok((read_accessor(json, bin, p as usize)?, read_accessor(json, bin, j as usize)?, read_accessor(json, bin, w as usize)?))
            };
            let (positions, joints, weights) = match read() {
                Ok(x) if x.0.len() == x.1.len() && x.0.len() == x.2.len() => x,
                Ok(_) => {
                    warnings.push(format!("mesh {mesh}: attribute counts differ, skipped"));
                    continue;
                }
                Err(e) => {
                    warnings.push(format!("mesh {mesh}: {e}, skipped"));
                    continue;
                }
            };
            for ((pos, jt), wt) in positions.iter().zip(&joints).zip(&weights) {
                let local = Vec3::new(pos[0], pos[1], pos[2]);
                let mut skinned = Vec3::ZERO;
                let mut total = 0.0;
                let mut best = (0.0f32, None);
                for k in 0..4 {
                    let slot = jt[k] as usize;
                    let weight = wt[k];
                    if weight <= 0.0 || slot >= palette.len() {
                        continue;
                    }
                    skinned += palette[slot].transform_point3(local) * weight;
                    total += weight;
                    if weight > best.0 {
                        best = (weight, Some(skin.joints[slot]));
                    }
                }
                if let (Some(node), true) = (best.1, total > 1.0e-6) {
                    let position = skinned / total;
                    if position.is_finite() {
                        out.push(RestVertex { position, node });
                    }
                }
            }
        }
    }
    (out, warnings)
}
