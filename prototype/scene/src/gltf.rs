//! glTF container reading: GLB chunks or JSON, buffers (GLB BIN, `data:`
//! URIs, files next to a `.gltf`), accessors. The input is untrusted: every
//! length and index is checked; errors are returned, never panics.

use crate::Res;
use serde_json::Value;
use std::path::{Component, Path};

const MAGIC_GLTF: u32 = 0x4654_6C67; // "glTF"
const CHUNK_JSON: u32 = 0x4E4F_534A; // "JSON"
const CHUNK_BIN: u32 = 0x004E_4942; // "BIN\0"
/// Refuse absurd element counts before allocating.
pub const MAX_ACCESSOR_COUNT: usize = 32 << 20;

fn u32_at(data: &[u8], offset: usize) -> Option<u32> {
    let b = data.get(offset..offset.checked_add(4)?)?;
    Some(u32::from_le_bytes([b[0], b[1], b[2], b[3]]))
}

pub struct Doc {
    pub json: Value,
    /// Resolved buffers, by glTF buffer index.
    pub buffers: Vec<Vec<u8>>,
    pub is_glb: bool,
    /// Buffers that came from `data:` URIs, external files.
    pub data_uri_buffers: usize,
    pub external_buffers: usize,
    /// Folder for external files of a `.gltf` (see [`read_relative`]).
    pub base_dir: Option<std::path::PathBuf>,
}

/// Parse a GLB or a JSON glTF. `base_dir` allows reading files named by
/// relative URIs next to a `.gltf` (plain relative paths only: no `..`, no
/// absolute paths, no schemes). Without it, external URIs are refused.
pub fn parse(data: &[u8], base_dir: Option<&Path>) -> Res<Doc> {
    let (json_bytes, bin, is_glb) = if u32_at(data, 0) == Some(MAGIC_GLTF) {
        let version = u32_at(data, 4).ok_or("truncated GLB header")?;
        if version != 2 {
            return Err(format!("GLB version {version} is not supported (only 2)"));
        }
        let end = (u32_at(data, 8).ok_or("truncated GLB header")? as usize).min(data.len());
        let (mut offset, mut json, mut bin) = (12usize, None, None);
        while offset + 8 <= end {
            let len = u32_at(data, offset).ok_or("truncated chunk header")? as usize;
            let kind = u32_at(data, offset + 4).ok_or("truncated chunk header")?;
            let start = offset + 8;
            let stop = start.checked_add(len).filter(|s| *s <= end).ok_or("GLB chunk runs past the end of the file")?;
            match kind {
                CHUNK_JSON if json.is_none() => json = Some(&data[start..stop]),
                CHUNK_BIN if bin.is_none() => bin = Some(&data[start..stop]),
                _ => {}
            }
            offset = stop;
        }
        (json.ok_or("GLB has no JSON chunk")?, bin, true)
    } else {
        let start = data.iter().position(|b| !b.is_ascii_whitespace() && *b != 0xEF && *b != 0xBB && *b != 0xBF);
        if start.map(|s| data[s]) != Some(b'{') {
            return Err("not a glTF file: neither GLB nor JSON".into());
        }
        (data, None, false)
    };
    let text = std::str::from_utf8(json_bytes).map_err(|_| "glTF JSON is not UTF-8")?;
    let json: Value = serde_json::from_str(text.trim_start_matches('\u{feff}')).map_err(|e| format!("invalid glTF JSON: {e}"))?;
    if !json.is_object() {
        return Err("glTF JSON is not an object".into());
    }
    if let Some(v) = json.pointer("/asset/version").and_then(Value::as_str)
        && !v.starts_with("2.")
    {
        return Err(format!("glTF version {v} is not supported (only 2.x)"));
    }
    let mut buffers = Vec::new();
    let (mut data_uri_buffers, mut external_buffers) = (0, 0);
    for (i, b) in array(&json, "buffers").iter().enumerate() {
        let declared = b.get("byteLength").and_then(Value::as_u64).unwrap_or(0) as usize;
        let bytes = match b.get("uri").and_then(Value::as_str) {
            None => {
                if i != 0 || !is_glb {
                    return Err(format!("buffer {i} has no uri and is not the GLB BIN chunk"));
                }
                bin.ok_or("the GLB has no BIN chunk")?.to_vec()
            }
            Some(uri) if uri.starts_with("data:") => {
                data_uri_buffers += 1;
                decode_data_uri(uri).map_err(|e| format!("buffer {i}: {e}"))?.1
            }
            Some(uri) => {
                external_buffers += 1;
                read_relative(base_dir, uri).map_err(|e| format!("buffer {i}: {e}"))?
            }
        };
        if bytes.len() < declared {
            return Err(format!("buffer {i} has {} bytes, byteLength says {declared}", bytes.len()));
        }
        buffers.push(bytes);
    }
    Ok(Doc { json, buffers, is_glb, data_uri_buffers, external_buffers, base_dir: base_dir.map(Path::to_path_buf) })
}

pub fn array<'a>(json: &'a Value, key: &str) -> &'a [Value] {
    json.get(key).and_then(Value::as_array).map_or(&[], Vec::as_slice)
}

pub fn usize_of(v: Option<&Value>) -> Option<usize> {
    v?.as_u64().and_then(|n| usize::try_from(n).ok())
}

pub fn floats(v: Option<&Value>) -> Option<Vec<f32>> {
    v?.as_array()?.iter().map(|x| x.as_f64().map(|f| f as f32).filter(|f| f.is_finite())).collect()
}

/// `data:[<mime>][;base64],<payload>` -> (mime, bytes).
pub fn decode_data_uri(uri: &str) -> Res<(String, Vec<u8>)> {
    let rest = uri.strip_prefix("data:").ok_or("not a data URI")?;
    let (head, payload) = rest.split_once(',').ok_or("data URI has no comma")?;
    let mime = head.split(';').next().unwrap_or("").to_string();
    if head.ends_with(";base64") {
        Ok((mime, base64_decode(payload)?))
    } else {
        Err("only base64 data URIs are supported".into())
    }
}

fn base64_decode(s: &str) -> Res<Vec<u8>> {
    let mut out = Vec::with_capacity(s.len() / 4 * 3);
    let (mut acc, mut bits) = (0u32, 0u32);
    for c in s.bytes() {
        let v = match c {
            b'A'..=b'Z' => c - b'A',
            b'a'..=b'z' => c - b'a' + 26,
            b'0'..=b'9' => c - b'0' + 52,
            b'+' | b'-' => 62,
            b'/' | b'_' => 63,
            b'=' => break,
            b' ' | b'\n' | b'\r' | b'\t' => continue,
            _ => return Err("invalid base64 in data URI".into()),
        };
        acc = (acc << 6) | v as u32;
        bits += 6;
        if bits >= 8 {
            bits -= 8;
            out.push((acc >> bits) as u8);
            acc &= (1 << bits) - 1;
        }
    }
    Ok(out)
}

/// Read a file named by a relative URI next to the glTF file.
pub fn read_relative(base_dir: Option<&Path>, uri: &str) -> Res<Vec<u8>> {
    let base = base_dir.ok_or_else(|| format!("external file {uri:?} is not loaded (no base folder given)"))?;
    let decoded = percent_decode(uri);
    let rel = Path::new(&decoded);
    let plain = !decoded.contains(':') && rel.components().all(|c| matches!(c, Component::Normal(_) | Component::CurDir));
    if !plain {
        return Err(format!("external file {uri:?} is refused: only plain relative paths inside the scene folder are read"));
    }
    std::fs::read(base.join(rel)).map_err(|e| format!("cannot read {uri:?}: {e}"))
}

fn percent_decode(s: &str) -> String {
    let b = s.as_bytes();
    let mut out = Vec::with_capacity(b.len());
    let mut i = 0;
    while i < b.len() {
        if b[i] == b'%'
            && i + 2 < b.len()
            && let Some(v) = s.get(i + 1..i + 3).and_then(|h| u8::from_str_radix(h, 16).ok())
        {
            out.push(v);
            i += 3;
            continue;
        }
        out.push(b[i]);
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

/// Accessor metadata.
pub struct AccessorInfo {
    pub count: usize,
    pub comps: usize,
    pub component_type: u64,
}

impl Doc {
    pub fn arr(&self, key: &str) -> &[Value] {
        array(&self.json, key)
    }

    pub fn accessor_info(&self, index: usize) -> Res<AccessorInfo> {
        let acc = self.arr("accessors").get(index).ok_or_else(|| format!("accessor {index} does not exist"))?;
        let comps = match acc.get("type").and_then(Value::as_str) {
            Some("SCALAR") => 1,
            Some("VEC2") => 2,
            Some("VEC3") => 3,
            Some("VEC4") => 4,
            Some("MAT4") => 16,
            other => return Err(format!("accessor {index} has unsupported type {other:?}")),
        };
        Ok(AccessorInfo {
            count: usize_of(acc.get("count")).ok_or_else(|| format!("accessor {index} has no count"))?,
            comps,
            component_type: acc.get("componentType").and_then(Value::as_u64).unwrap_or(0),
        })
    }

    /// Raw bytes of each element (stride applied) for an accessor.
    fn elements(&self, index: usize) -> Res<(Vec<&[u8]>, AccessorInfo, bool)> {
        let acc = self.arr("accessors").get(index).ok_or_else(|| format!("accessor {index} does not exist"))?;
        if acc.get("sparse").is_some() {
            return Err(format!("accessor {index} is sparse; sparse accessors are not supported"));
        }
        let info = self.accessor_info(index)?;
        if info.count > MAX_ACCESSOR_COUNT {
            return Err(format!("accessor {index} has {} elements; the limit is {MAX_ACCESSOR_COUNT}", info.count));
        }
        let size = match info.component_type {
            5120 | 5121 => 1,
            5122 | 5123 => 2,
            5125 | 5126 => 4,
            t => return Err(format!("accessor {index} has unknown componentType {t}")),
        };
        let normalized = acc.get("normalized").and_then(Value::as_bool).unwrap_or(false);
        let Some(view_index) = usize_of(acc.get("bufferView")) else {
            return Ok((Vec::new(), info, normalized)); // all zeros
        };
        let view = self.arr("bufferViews").get(view_index).ok_or_else(|| format!("bufferView {view_index} does not exist"))?;
        let buffer = usize_of(view.get("buffer")).unwrap_or(0);
        let buf = self.buffers.get(buffer).ok_or_else(|| format!("bufferView {view_index} uses missing buffer {buffer}"))?;
        let vo = usize_of(view.get("byteOffset")).unwrap_or(0);
        let vl = usize_of(view.get("byteLength")).ok_or("bufferView has no byteLength")?;
        let view_bytes = vo.checked_add(vl).and_then(|e| buf.get(vo..e)).ok_or_else(|| format!("bufferView {view_index} runs past its buffer"))?;
        let ao = usize_of(acc.get("byteOffset")).unwrap_or(0);
        let elem = info.comps * size;
        let stride = usize_of(view.get("byteStride")).unwrap_or(elem).max(elem);
        let mut out = Vec::with_capacity(info.count);
        for i in 0..info.count {
            let start = ao.checked_add(i.checked_mul(stride).ok_or("accessor overflows")?).ok_or("accessor overflows")?;
            out.push(view_bytes.get(start..start + elem).ok_or_else(|| format!("accessor {index} runs past its bufferView"))?);
        }
        Ok((out, info, normalized))
    }

    /// Accessor as floats, `count * comps` values. Integer components are
    /// converted (with the glTF `normalized` rule when set).
    pub fn read_f32(&self, index: usize) -> Res<(Vec<f32>, usize)> {
        let (elems, info, normalized) = self.elements(index)?;
        if elems.is_empty() {
            return Ok((vec![0.0; info.count * info.comps], info.comps));
        }
        let mut out = Vec::with_capacity(info.count * info.comps);
        let size = elems[0].len() / info.comps;
        for e in elems {
            for c in 0..info.comps {
                let b = &e[c * size..(c + 1) * size];
                let v = match info.component_type {
                    5126 => f32::from_le_bytes([b[0], b[1], b[2], b[3]]),
                    5120 => norm(b[0] as i8 as f32, 127.0, normalized, true),
                    5121 => norm(b[0] as f32, 255.0, normalized, false),
                    5122 => norm(i16::from_le_bytes([b[0], b[1]]) as f32, 32767.0, normalized, true),
                    5123 => norm(u16::from_le_bytes([b[0], b[1]]) as f32, 65535.0, normalized, false),
                    _ => u32::from_le_bytes([b[0], b[1], b[2], b[3]]) as f32,
                };
                if !v.is_finite() {
                    return Err(format!("accessor {index} contains a non-finite value"));
                }
                out.push(v);
            }
        }
        Ok((out, info.comps))
    }

    /// Index accessor (unsigned byte / short / int).
    pub fn read_indices(&self, index: usize) -> Res<(Vec<u32>, u64)> {
        let (elems, info, _) = self.elements(index)?;
        if info.comps != 1 {
            return Err(format!("index accessor {index} is not SCALAR"));
        }
        let out = elems
            .iter()
            .map(|b| match info.component_type {
                5121 => Ok(b[0] as u32),
                5123 => Ok(u16::from_le_bytes([b[0], b[1]]) as u32),
                5125 => Ok(u32::from_le_bytes([b[0], b[1], b[2], b[3]])),
                t => Err(format!("index accessor {index} has componentType {t}")),
            })
            .collect::<Res<Vec<u32>>>()?;
        Ok((out, info.component_type))
    }

    /// Encoded bytes of a bufferView (for images).
    pub fn view_bytes(&self, view_index: usize) -> Res<&[u8]> {
        let view = self.arr("bufferViews").get(view_index).ok_or_else(|| format!("bufferView {view_index} does not exist"))?;
        let buffer = usize_of(view.get("buffer")).unwrap_or(0);
        let buf = self.buffers.get(buffer).ok_or_else(|| format!("bufferView {view_index} uses missing buffer {buffer}"))?;
        let vo = usize_of(view.get("byteOffset")).unwrap_or(0);
        let vl = usize_of(view.get("byteLength")).ok_or("bufferView has no byteLength")?;
        vo.checked_add(vl).and_then(|e| buf.get(vo..e)).ok_or_else(|| format!("bufferView {view_index} runs past its buffer"))
    }
}

fn norm(v: f32, max: f32, normalized: bool, signed: bool) -> f32 {
    if !normalized {
        v
    } else if signed {
        (v / max).max(-1.0)
    } else {
        v / max
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn data_uri_and_base64() {
        let (mime, bytes) = decode_data_uri("data:application/octet-stream;base64,AAECAwQ=").unwrap();
        assert_eq!(mime, "application/octet-stream");
        assert_eq!(bytes, [0, 1, 2, 3, 4]);
        assert!(decode_data_uri("data:text/plain,hello").is_err());
        assert!(decode_data_uri("data:;base64,*").is_err());
    }

    #[test]
    fn external_paths_are_restricted() {
        let dir = std::env::temp_dir();
        for bad in ["../x.bin", "/etc/passwd", "C:/x.bin", "http://example.com/x.bin", "a/../../x.bin"] {
            let e = read_relative(Some(&dir), bad).unwrap_err();
            assert!(e.contains("refused"), "{bad}: {e}");
        }
        assert!(read_relative(None, "x.bin").unwrap_err().contains("no base folder"));
    }

    #[test]
    fn not_gltf() {
        assert!(parse(b"hello", None).is_err());
        assert!(parse(b"glTF\x01\0\0\0", None).is_err());
        assert!(parse(br#"{"asset":{"version":"1.0"}}"#, None).is_err());
        assert!(parse(br#"{"asset":{"version":"2.0"},"buffers":[{"byteLength":4}]}"#, None).is_err());
    }
}
