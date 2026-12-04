//! GLB (binary glTF 2.0) container parsing.
//!
//! A `.vrm` file is a GLB: a 12-byte header followed by chunks. The first chunk
//! is the glTF JSON, the optional second chunk is the binary buffer.
//! Layout follows the glTF 2.0 specification, section "GLB File Format".
//!
//! Everything here is bounds-checked: the input is untrusted, so a malformed
//! file must produce an `Err`, never a panic.

use crate::Res;
use std::ops::Range;

const MAGIC_GLTF: u32 = 0x4654_6C67; // "glTF"
const CHUNK_JSON: u32 = 0x4E4F_534A; // "JSON"
const CHUNK_BIN: u32 = 0x004E_4942; // "BIN\0"

/// Byte ranges of the two chunks inside the original file.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Glb {
    pub json: Range<usize>,
    pub bin: Option<Range<usize>>,
}

fn u32_at(data: &[u8], offset: usize) -> Option<u32> {
    let bytes = data.get(offset..offset.checked_add(4)?)?;
    Some(u32::from_le_bytes([bytes[0], bytes[1], bytes[2], bytes[3]]))
}

/// Locate the JSON and BIN chunks of a GLB file.
pub fn parse(data: &[u8]) -> Res<Glb> {
    if data.len() < 12 {
        return Err(format!(
            "not a GLB file: only {} bytes, the header alone is 12",
            data.len()
        ));
    }
    let magic = u32_at(data, 0).ok_or("GLB header is truncated")?;
    if magic != MAGIC_GLTF {
        return Err("not a GLB file: the first four bytes are not \"glTF\"".to_string());
    }
    let version = u32_at(data, 4).ok_or("GLB header is truncated")?;
    if version != 2 {
        return Err(format!(
            "unsupported GLB container version {version} (only version 2 is supported)"
        ));
    }
    let declared = u32_at(data, 8).ok_or("GLB header is truncated")? as usize;
    if declared > data.len() {
        return Err(format!(
            "GLB is truncated: header declares {declared} bytes but the file has {}",
            data.len()
        ));
    }
    if declared < 12 {
        return Err(format!(
            "GLB header declares an impossible length of {declared} bytes"
        ));
    }
    // Bytes after the declared length are ignored.
    let total = declared;

    let mut json: Option<Range<usize>> = None;
    let mut bin: Option<Range<usize>> = None;
    let mut offset = 12usize;
    let mut chunk_index = 0usize;
    while offset < total {
        if total - offset < 8 {
            // Trailing padding shorter than a chunk header: tolerate it.
            break;
        }
        let length = u32_at(data, offset).ok_or("GLB chunk header is truncated")? as usize;
        let kind = u32_at(data, offset + 4).ok_or("GLB chunk header is truncated")?;
        let start = offset + 8;
        let end = start
            .checked_add(length)
            .filter(|&end| end <= total)
            .ok_or_else(|| {
                format!("GLB chunk {chunk_index} ({length} bytes) runs past the end of the file")
            })?;
        match kind {
            CHUNK_JSON if json.is_none() => json = Some(start..end),
            CHUNK_BIN if bin.is_none() => bin = Some(start..end),
            // Unknown chunk types must be ignored (glTF 2.0 spec); duplicates too.
            _ => {}
        }
        if chunk_index == 0 && kind != CHUNK_JSON {
            return Err("invalid GLB: the first chunk is not the JSON chunk".to_string());
        }
        chunk_index += 1;
        // Chunks are padded to 4 bytes; be lenient if a writer forgot to.
        let padded = length.checked_add(3).ok_or("GLB chunk length overflows")? & !3usize;
        offset = match start.checked_add(padded) {
            Some(next) => next,
            None => break,
        };
    }

    let json = json.ok_or("invalid GLB: no JSON chunk")?;
    if json.is_empty() {
        return Err("invalid GLB: the JSON chunk is empty".to_string());
    }
    Ok(Glb { json, bin })
}

/// Length of the JSON chunk, read from the first 20 bytes of a GLB file
/// (12-byte header plus the first chunk header). Lets callers that only want
/// metadata avoid reading the binary chunk.
pub fn json_length(prefix: &[u8; 20]) -> Res<usize> {
    if u32_at(prefix, 0) != Some(MAGIC_GLTF) {
        return Err("not a GLB file: the first four bytes are not \"glTF\"".to_string());
    }
    let version = u32_at(prefix, 4).unwrap_or(0);
    if version != 2 {
        return Err(format!(
            "unsupported GLB container version {version} (only version 2 is supported)"
        ));
    }
    if u32_at(prefix, 16) != Some(CHUNK_JSON) {
        return Err("invalid GLB: the first chunk is not the JSON chunk".to_string());
    }
    let length = u32_at(prefix, 12).unwrap_or(0) as usize;
    if length == 0 {
        return Err("invalid GLB: the JSON chunk is empty".to_string());
    }
    Ok(length)
}

#[cfg(test)]
pub(crate) fn build(json: &[u8], bin: Option<&[u8]>) -> Vec<u8> {
    fn pad(buf: &mut Vec<u8>, fill: u8) {
        while !buf.len().is_multiple_of(4) {
            buf.push(fill);
        }
    }
    let mut json_chunk = json.to_vec();
    pad(&mut json_chunk, b' ');
    let mut out = Vec::new();
    out.extend_from_slice(&MAGIC_GLTF.to_le_bytes());
    out.extend_from_slice(&2u32.to_le_bytes());
    out.extend_from_slice(&0u32.to_le_bytes()); // patched below
    out.extend_from_slice(&(json_chunk.len() as u32).to_le_bytes());
    out.extend_from_slice(&CHUNK_JSON.to_le_bytes());
    out.extend_from_slice(&json_chunk);
    if let Some(bin) = bin {
        let mut bin_chunk = bin.to_vec();
        pad(&mut bin_chunk, 0);
        out.extend_from_slice(&(bin_chunk.len() as u32).to_le_bytes());
        out.extend_from_slice(&CHUNK_BIN.to_le_bytes());
        out.extend_from_slice(&bin_chunk);
    }
    let total = out.len() as u32;
    out[8..12].copy_from_slice(&total.to_le_bytes());
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_json_and_bin() {
        let file = build(br#"{"asset":{"version":"2.0"}}"#, Some(&[1, 2, 3, 4, 5]));
        let glb = parse(&file).expect("valid glb");
        assert_eq!(&file[glb.json.clone()][..9], br#"{"asset":"#);
        let bin = glb.bin.expect("bin chunk");
        assert_eq!(&file[bin][..5], &[1, 2, 3, 4, 5]);
    }

    #[test]
    fn rejects_garbage_without_panicking() {
        assert!(parse(&[]).is_err());
        assert!(parse(b"glTF").is_err());
        assert!(parse(b"not a glb file at all").is_err());
        // Right magic, wrong version.
        let mut v1 = build(b"{}", None);
        v1[4] = 1;
        assert!(parse(&v1).is_err());
    }

    #[test]
    fn rejects_truncated_and_overlong_chunks() {
        let file = build(br#"{"asset":{"version":"2.0"}}"#, Some(&[0u8; 64]));
        for cut in 0..file.len() {
            // Every prefix must be rejected cleanly (the header length no longer matches).
            assert!(parse(&file[..cut]).is_err(), "prefix of {cut} bytes");
        }
        // JSON chunk length pointing far outside the file.
        let mut bad = file.clone();
        bad[12..16].copy_from_slice(&0xFFFF_FFF0u32.to_le_bytes());
        assert!(parse(&bad).is_err());
        // Header length smaller than the header itself.
        let mut tiny = file.clone();
        tiny[8..12].copy_from_slice(&4u32.to_le_bytes());
        assert!(parse(&tiny).is_err());
    }

    #[test]
    fn first_chunk_must_be_json() {
        let mut file = build(b"{}  ", None);
        file[16..20].copy_from_slice(&CHUNK_BIN.to_le_bytes());
        assert!(parse(&file).is_err());
    }
}
