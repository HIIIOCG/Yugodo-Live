//! Just enough GLB / glTF reading for VRMA files: the JSON chunk, the BIN
//! chunk and float accessors. The input is untrusted: everything is bounds
//! checked and malformed data returns `Err`, never panics. External or
//! `data:` buffers are refused (a .vrma is a single self-contained GLB).

use crate::Res;
use serde_json::Value;

const MAGIC_GLTF: u32 = 0x4654_6C67; // "glTF"
const CHUNK_JSON: u32 = 0x4E4F_534A; // "JSON"
const CHUNK_BIN: u32 = 0x004E_4942; // "BIN\0"

/// Refuse absurd element counts before allocating.
const MAX_ACCESSOR_COUNT: usize = 16 << 20;

fn u32_at(data: &[u8], offset: usize) -> Option<u32> {
    let bytes = data.get(offset..offset.checked_add(4)?)?;
    Some(u32::from_le_bytes([bytes[0], bytes[1], bytes[2], bytes[3]]))
}

pub struct Gltf<'a> {
    pub json: Value,
    pub bin: Option<&'a [u8]>,
}

pub fn parse_glb(data: &[u8]) -> Res<Gltf<'_>> {
    if u32_at(data, 0) != Some(MAGIC_GLTF) {
        return Err("not a GLB file: the first four bytes are not \"glTF\"".into());
    }
    let version = u32_at(data, 4).ok_or("truncated GLB header")?;
    if version != 2 {
        return Err(format!("GLB version {version} is not supported (only 2)"));
    }
    let declared = u32_at(data, 8).ok_or("truncated GLB header")? as usize;
    let end = declared.min(data.len());
    let mut offset = 12usize;
    let mut json = None;
    let mut bin = None;
    while offset + 8 <= end {
        let len = u32_at(data, offset).ok_or("truncated chunk header")? as usize;
        let kind = u32_at(data, offset + 4).ok_or("truncated chunk header")?;
        let start = offset + 8;
        let stop = start.checked_add(len).filter(|s| *s <= end).ok_or("chunk runs past the end of the file")?;
        match kind {
            CHUNK_JSON if json.is_none() => json = Some(&data[start..stop]),
            CHUNK_BIN if bin.is_none() => bin = Some(&data[start..stop]),
            _ => {}
        }
        offset = stop;
    }
    let json = json.ok_or("GLB has no JSON chunk")?;
    let json: Value = serde_json::from_slice(json).map_err(|e| format!("invalid glTF JSON: {e}"))?;
    if !json.is_object() {
        return Err("glTF JSON is not an object".into());
    }
    Ok(Gltf { json, bin })
}

pub fn usize_of(v: &Value) -> Option<usize> {
    v.as_u64().and_then(|n| usize::try_from(n).ok())
}

pub fn floats_of(v: &Value) -> Option<Vec<f32>> {
    v.as_array()?.iter().map(|x| x.as_f64().map(|f| f as f32)).collect()
}

impl Gltf<'_> {
    pub fn array(&self, key: &str) -> &[Value] {
        self.json.get(key).and_then(Value::as_array).map_or(&[], Vec::as_slice)
    }

    /// Read an accessor as `count * components` floats. Integer components
    /// are converted, with the glTF `normalized` rule when it is set.
    /// Returns the values and the component count per element.
    pub fn read_floats(&self, index: usize) -> Res<(Vec<f32>, usize)> {
        let acc = self.array("accessors").get(index).ok_or_else(|| format!("accessor {index} does not exist"))?;
        if acc.get("sparse").is_some() {
            return Err(format!("accessor {index} is sparse; sparse accessors are not supported"));
        }
        let count = acc.get("count").and_then(usize_of).ok_or_else(|| format!("accessor {index} has no count"))?;
        if count > MAX_ACCESSOR_COUNT {
            return Err(format!("accessor {index} has {count} elements; the limit is {MAX_ACCESSOR_COUNT}"));
        }
        let comps = match acc.get("type").and_then(Value::as_str) {
            Some("SCALAR") => 1,
            Some("VEC2") => 2,
            Some("VEC3") => 3,
            Some("VEC4") => 4,
            other => return Err(format!("accessor {index} has unsupported type {other:?}")),
        };
        let ctype = acc.get("componentType").and_then(Value::as_u64).unwrap_or(0);
        let size = match ctype {
            5120 | 5121 => 1,
            5122 | 5123 => 2,
            5125 | 5126 => 4,
            _ => return Err(format!("accessor {index} has unknown componentType {ctype}")),
        };
        let normalized = acc.get("normalized").and_then(Value::as_bool).unwrap_or(false);
        let n = count * comps;
        let Some(view_index) = acc.get("bufferView").and_then(usize_of) else {
            // No bufferView: all zeros (glTF 2.0, accessors section).
            return Ok((vec![0.0; n], comps));
        };
        let view = self.array("bufferViews").get(view_index).ok_or_else(|| format!("bufferView {view_index} does not exist"))?;
        let buffer = view.get("buffer").and_then(usize_of).unwrap_or(0);
        let buf_json = self.array("buffers").get(buffer).ok_or_else(|| format!("buffer {buffer} does not exist"))?;
        if buffer != 0 || buf_json.get("uri").is_some() {
            return Err(format!("bufferView {view_index} uses a buffer other than the GLB BIN chunk"));
        }
        let bin = self.bin.ok_or("the file has no BIN chunk")?;
        let view_offset = view.get("byteOffset").and_then(usize_of).unwrap_or(0);
        let view_len = view.get("byteLength").and_then(usize_of).ok_or("bufferView has no byteLength")?;
        let view_bytes = view_offset
            .checked_add(view_len)
            .and_then(|end| bin.get(view_offset..end))
            .ok_or_else(|| format!("bufferView {view_index} runs past the BIN chunk"))?;
        let acc_offset = acc.get("byteOffset").and_then(usize_of).unwrap_or(0);
        let elem = comps * size;
        let stride = view.get("byteStride").and_then(usize_of).unwrap_or(elem).max(elem);
        if count > 0 {
            let last = acc_offset
                .checked_add((count - 1).checked_mul(stride).ok_or("accessor size overflows")?)
                .and_then(|v| v.checked_add(elem))
                .ok_or("accessor size overflows")?;
            if last > view_bytes.len() {
                return Err(format!("accessor {index} runs past its bufferView"));
            }
        }
        let mut out = Vec::with_capacity(n);
        for i in 0..count {
            let base = acc_offset + i * stride;
            for c in 0..comps {
                let o = base + c * size;
                let b = &view_bytes[o..o + size];
                let v = match ctype {
                    5126 => f32::from_le_bytes([b[0], b[1], b[2], b[3]]),
                    5120 => {
                        let x = b[0] as i8 as f32;
                        if normalized { (x / 127.0).max(-1.0) } else { x }
                    }
                    5121 => {
                        let x = b[0] as f32;
                        if normalized { x / 255.0 } else { x }
                    }
                    5122 => {
                        let x = i16::from_le_bytes([b[0], b[1]]) as f32;
                        if normalized { (x / 32767.0).max(-1.0) } else { x }
                    }
                    5123 => {
                        let x = u16::from_le_bytes([b[0], b[1]]) as f32;
                        if normalized { x / 65535.0 } else { x }
                    }
                    _ => u32::from_le_bytes([b[0], b[1], b[2], b[3]]) as f32,
                };
                if !v.is_finite() {
                    return Err(format!("accessor {index} contains a non-finite value"));
                }
                out.push(v);
            }
        }
        Ok((out, comps))
    }
}
