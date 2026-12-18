//! The subset of the glTF 2.0 JSON schema this viewer needs, plus a
//! bounds-checked accessor reader.
//!
//! Field names and semantics follow the glTF 2.0 specification
//! (<https://registry.khronos.org/glTF/specs/2.0/glTF-2.0.html>).
//!
//! The model is deliberately lenient about things real-world VRM exporters get
//! wrong (indices of `-1` for "none", `null` where an array is expected), and
//! strict about anything that would let a file make us read out of bounds.
//! Indices are stored as `i64` and only turned into `usize` through [`idx`],
//! which also range-checks them.

use crate::Res;
use serde::{Deserialize, Deserializer};
use serde_json::{Map, Value};
use std::borrow::Cow;
use std::collections::BTreeMap;

/// Accessors that are not backed by a buffer view are defined to be all zeros.
/// Cap how much zero-filled memory a file may ask us to allocate that way: a
/// few bytes of JSON must not turn into gigabytes.
const MAX_UNBACKED_BYTES: usize = 16 << 20;

/// `null` (or a missing key) becomes the type's default value.
fn lenient<'de, D, T>(deserializer: D) -> Result<T, D::Error>
where
    D: Deserializer<'de>,
    T: Deserialize<'de> + Default,
{
    Ok(Option::<T>::deserialize(deserializer)?.unwrap_or_default())
}

/// A list of numbers; anything else (missing, `null`, a list with something
/// that is not a number in it) becomes an empty list, so that odd bounds
/// never keep a file from loading.
fn numbers<'de, D>(deserializer: D) -> Result<Vec<f32>, D::Error>
where
    D: Deserializer<'de>,
{
    let value = Option::<Value>::deserialize(deserializer)?;
    let list = value.as_ref().and_then(Value::as_array);
    Ok(list.and_then(|items| items.iter().map(|x| x.as_f64().map(|x| x as f32)).collect::<Option<Vec<f32>>>()).unwrap_or_default())
}

/// Convert a JSON index to `usize` if it addresses an element of a list of
/// length `len`. Negative values (old UniVRM writes `-1` for "none") and
/// out-of-range values yield `None`.
pub fn idx(value: Option<i64>, len: usize) -> Option<usize> {
    let value = usize::try_from(value?).ok()?;
    (value < len).then_some(value)
}

#[derive(Deserialize, Default, Debug)]
#[serde(default, rename_all = "camelCase")]
pub struct Root {
    pub asset: Asset,
    pub scene: Option<i64>,
    #[serde(deserialize_with = "lenient")]
    pub scenes: Vec<Scene>,
    #[serde(deserialize_with = "lenient")]
    pub nodes: Vec<Node>,
    #[serde(deserialize_with = "lenient")]
    pub meshes: Vec<Mesh>,
    #[serde(deserialize_with = "lenient")]
    pub accessors: Vec<Accessor>,
    #[serde(deserialize_with = "lenient")]
    pub buffer_views: Vec<BufferView>,
    #[serde(deserialize_with = "lenient")]
    pub buffers: Vec<Buffer>,
    #[serde(deserialize_with = "lenient")]
    pub materials: Vec<Material>,
    #[serde(deserialize_with = "lenient")]
    pub textures: Vec<Texture>,
    #[serde(deserialize_with = "lenient")]
    pub images: Vec<Image>,
    #[serde(deserialize_with = "lenient")]
    pub samplers: Vec<Sampler>,
    #[serde(deserialize_with = "lenient")]
    pub skins: Vec<Skin>,
    #[serde(deserialize_with = "lenient")]
    pub extensions_used: Vec<String>,
    #[serde(deserialize_with = "lenient")]
    pub extensions_required: Vec<String>,
    /// Raw root-level extensions; the VRM ones are read from here by `vrm.rs`.
    #[serde(deserialize_with = "lenient")]
    pub extensions: Map<String, Value>,
}

#[derive(Deserialize, Default, Debug)]
#[serde(default)]
pub struct Asset {
    pub version: Option<String>,
    pub generator: Option<String>,
}

#[derive(Deserialize, Default, Debug)]
#[serde(default)]
pub struct Scene {
    #[serde(deserialize_with = "lenient")]
    pub nodes: Vec<i64>,
}

#[derive(Deserialize, Default, Debug)]
#[serde(default)]
pub struct Node {
    pub name: Option<String>,
    #[serde(deserialize_with = "lenient")]
    pub children: Vec<i64>,
    pub mesh: Option<i64>,
    pub skin: Option<i64>,
    /// Column-major 4x4, 16 numbers. Takes precedence over TRS when valid.
    pub matrix: Option<Vec<f32>>,
    pub translation: Option<Vec<f32>>,
    /// Unit quaternion `[x, y, z, w]`.
    pub rotation: Option<Vec<f32>>,
    pub scale: Option<Vec<f32>>,
    #[serde(deserialize_with = "lenient")]
    pub extensions: Map<String, Value>,
}

#[derive(Deserialize, Default, Debug)]
#[serde(default)]
pub struct Mesh {
    pub name: Option<String>,
    #[serde(deserialize_with = "lenient")]
    pub primitives: Vec<Primitive>,
}

#[derive(Deserialize, Default, Debug)]
#[serde(default)]
pub struct Primitive {
    /// Semantic name (`POSITION`, `NORMAL`, `TEXCOORD_0`, ...) to accessor index.
    #[serde(deserialize_with = "lenient")]
    pub attributes: BTreeMap<String, i64>,
    pub indices: Option<i64>,
    pub material: Option<i64>,
    /// Topology; 4 (`TRIANGLES`) when absent.
    pub mode: Option<i64>,
    /// Morph targets (only counted, never applied by this viewer).
    #[serde(deserialize_with = "lenient")]
    pub targets: Vec<BTreeMap<String, i64>>,
}

#[derive(Deserialize, Default, Debug)]
#[serde(default, rename_all = "camelCase")]
pub struct Accessor {
    pub buffer_view: Option<i64>,
    pub byte_offset: Option<i64>,
    pub component_type: i64,
    pub normalized: bool,
    pub count: i64,
    #[serde(rename = "type")]
    pub ty: String,
    pub sparse: Option<Sparse>,
    /// Declared bounds, one number per component (glTF requires them for
    /// `POSITION`). Empty when the file leaves them out or writes
    /// something that is not a list of numbers.
    #[serde(deserialize_with = "numbers")]
    pub min: Vec<f32>,
    #[serde(deserialize_with = "numbers")]
    pub max: Vec<f32>,
}

#[derive(Deserialize, Default, Debug)]
#[serde(default)]
pub struct Sparse {
    pub count: i64,
    pub indices: SparseIndices,
    pub values: SparseValues,
}

#[derive(Deserialize, Default, Debug)]
#[serde(default, rename_all = "camelCase")]
pub struct SparseIndices {
    pub buffer_view: Option<i64>,
    pub byte_offset: Option<i64>,
    pub component_type: i64,
}

#[derive(Deserialize, Default, Debug)]
#[serde(default, rename_all = "camelCase")]
pub struct SparseValues {
    pub buffer_view: Option<i64>,
    pub byte_offset: Option<i64>,
}

#[derive(Deserialize, Default, Debug)]
#[serde(default, rename_all = "camelCase")]
pub struct BufferView {
    pub buffer: Option<i64>,
    pub byte_offset: Option<i64>,
    pub byte_length: i64,
    pub byte_stride: Option<i64>,
}

#[derive(Deserialize, Default, Debug)]
#[serde(default, rename_all = "camelCase")]
pub struct Buffer {
    pub byte_length: i64,
    pub uri: Option<String>,
}

#[derive(Deserialize, Default, Debug)]
#[serde(default, rename_all = "camelCase")]
pub struct Material {
    pub name: Option<String>,
    pub pbr_metallic_roughness: Option<Pbr>,
    pub normal_texture: Option<TextureInfo>,
    pub occlusion_texture: Option<TextureInfo>,
    pub emissive_texture: Option<TextureInfo>,
    pub emissive_factor: Option<Vec<f32>>,
    pub alpha_mode: Option<String>,
    pub alpha_cutoff: Option<f32>,
    pub double_sided: Option<bool>,
    #[serde(deserialize_with = "lenient")]
    pub extensions: Map<String, Value>,
}

#[derive(Deserialize, Default, Debug)]
#[serde(default, rename_all = "camelCase")]
pub struct Pbr {
    pub base_color_factor: Option<Vec<f32>>,
    pub base_color_texture: Option<TextureInfo>,
    pub metallic_factor: Option<f32>,
    pub roughness_factor: Option<f32>,
    pub metallic_roughness_texture: Option<TextureInfo>,
}

#[derive(Deserialize, Default, Debug, Clone)]
#[serde(default, rename_all = "camelCase")]
pub struct TextureInfo {
    pub index: Option<i64>,
    pub tex_coord: Option<i64>,
    /// `normalTexture.scale`.
    pub scale: Option<f32>,
    /// `occlusionTexture.strength`.
    pub strength: Option<f32>,
    #[serde(deserialize_with = "lenient")]
    pub extensions: Map<String, Value>,
}

#[derive(Deserialize, Default, Debug)]
#[serde(default)]
pub struct Texture {
    pub source: Option<i64>,
    pub sampler: Option<i64>,
}

#[derive(Deserialize, Default, Debug)]
#[serde(default, rename_all = "camelCase")]
pub struct Image {
    pub name: Option<String>,
    pub uri: Option<String>,
    pub mime_type: Option<String>,
    pub buffer_view: Option<i64>,
}

#[derive(Deserialize, Default, Debug, Clone, Copy)]
#[serde(default, rename_all = "camelCase")]
pub struct Sampler {
    pub mag_filter: Option<i64>,
    pub min_filter: Option<i64>,
    pub wrap_s: Option<i64>,
    pub wrap_t: Option<i64>,
}

#[derive(Deserialize, Default, Debug)]
#[serde(default, rename_all = "camelCase")]
pub struct Skin {
    pub name: Option<String>,
    pub inverse_bind_matrices: Option<i64>,
    #[serde(deserialize_with = "lenient")]
    pub joints: Vec<i64>,
    pub skeleton: Option<i64>,
}

/// Parse the JSON chunk. Errors carry serde's line/column for diagnosis.
pub fn parse_json(json: &[u8]) -> Res<Root> {
    serde_json::from_slice::<Root>(json).map_err(|e| format!("glTF JSON is not valid: {e}"))
}

// ---------------------------------------------------------------------------
// Accessor reading
// ---------------------------------------------------------------------------

/// glTF `accessor.componentType` values.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Comp {
    I8,
    U8,
    I16,
    U16,
    U32,
    F32,
}

impl Comp {
    fn from_gl(code: i64) -> Option<Comp> {
        Some(match code {
            5120 => Comp::I8,
            5121 => Comp::U8,
            5122 => Comp::I16,
            5123 => Comp::U16,
            5125 => Comp::U32,
            5126 => Comp::F32,
            _ => return None,
        })
    }

    fn size(self) -> usize {
        match self {
            Comp::I8 | Comp::U8 => 1,
            Comp::I16 | Comp::U16 => 2,
            Comp::U32 | Comp::F32 => 4,
        }
    }
}

/// Number of components for a glTF `accessor.type` string.
fn components_of(ty: &str) -> Option<usize> {
    Some(match ty {
        "SCALAR" => 1,
        "VEC2" => 2,
        "VEC3" => 3,
        "VEC4" => 4,
        "MAT2" => 4,
        "MAT3" => 9,
        "MAT4" => 16,
        _ => return None,
    })
}

/// Tightly packed element bytes of one accessor, with any sparse
/// substitution already applied.
pub struct RawAccessor<'a> {
    pub data: Cow<'a, [u8]>,
    pub count: usize,
    pub comp: Comp,
    pub components: usize,
    pub normalized: bool,
}

/// Read access to the binary data referenced by a glTF document.
pub struct Buffers<'a> {
    pub root: &'a Root,
    /// The GLB BIN chunk, if the file has one.
    pub bin: Option<&'a [u8]>,
}

fn to_usize(value: Option<i64>, what: &str) -> Res<usize> {
    usize::try_from(value.unwrap_or(0)).map_err(|_| format!("{what} is negative"))
}

impl<'a> Buffers<'a> {
    /// Bytes covered by a buffer view, plus its `byteStride` when declared.
    pub fn view(&self, view_index: usize) -> Res<(&'a [u8], Option<usize>)> {
        let view = self
            .root
            .buffer_views
            .get(view_index)
            .ok_or_else(|| format!("bufferView {view_index} does not exist"))?;
        let buffer_index = idx(Some(view.buffer.unwrap_or(0)), self.root.buffers.len())
            .ok_or_else(|| format!("bufferView {view_index} references a missing buffer"))?;
        if buffer_index != 0 || self.root.buffers[buffer_index].uri.is_some() {
            // A VRM file is a single self-contained GLB. External or data-URI
            // buffers are not loaded (and external paths must never be opened
            // on behalf of an untrusted file).
            return Err(format!(
                "bufferView {view_index} uses a buffer other than the embedded GLB chunk"
            ));
        }
        let bin = self.bin.ok_or("the file has no binary (BIN) chunk")?;
        let offset = to_usize(view.byte_offset, "bufferView.byteOffset")?;
        let length = to_usize(Some(view.byte_length), "bufferView.byteLength")?;
        let end = offset
            .checked_add(length)
            .ok_or("bufferView range overflows")?;
        let bytes = bin.get(offset..end).ok_or_else(|| {
            format!(
                "bufferView {view_index} ({offset}..{end}) is outside the {}-byte binary chunk",
                bin.len()
            )
        })?;
        let stride = match view.byte_stride {
            Some(stride) if stride > 0 => {
                Some(usize::try_from(stride).map_err(|_| "bufferView.byteStride is out of range")?)
            }
            _ => None,
        };
        Ok((bytes, stride))
    }

    /// Copy `count` elements of `element_size` bytes out of a buffer view,
    /// honouring `byteStride`. Borrows instead of copying when the data is
    /// already tightly packed.
    fn packed(
        &self,
        view_index: usize,
        byte_offset: usize,
        count: usize,
        element_size: usize,
        use_stride: bool,
    ) -> Res<Cow<'a, [u8]>> {
        let (bytes, stride) = self.view(view_index)?;
        let stride = if use_stride {
            stride.unwrap_or(element_size)
        } else {
            element_size
        };
        if stride < element_size {
            return Err(format!(
                "bufferView {view_index}: byteStride {stride} is smaller than the element size {element_size}"
            ));
        }
        if count == 0 {
            return Ok(Cow::Borrowed(&[]));
        }
        let last = stride
            .checked_mul(count - 1)
            .and_then(|span| span.checked_add(byte_offset))
            .ok_or("accessor range overflows")?;
        let end = last
            .checked_add(element_size)
            .ok_or("accessor range overflows")?;
        if end > bytes.len() {
            return Err(format!(
                "accessor data ({byte_offset}..{end}) is outside bufferView {view_index} ({} bytes)",
                bytes.len()
            ));
        }
        if stride == element_size {
            return Ok(Cow::Borrowed(&bytes[byte_offset..end]));
        }
        let mut out = Vec::with_capacity(count * element_size);
        for i in 0..count {
            let start = byte_offset + i * stride;
            out.extend_from_slice(&bytes[start..start + element_size]);
        }
        Ok(Cow::Owned(out))
    }

    /// Resolve an accessor to tightly packed bytes.
    pub fn raw(&self, accessor_index: usize) -> Res<RawAccessor<'a>> {
        let accessor = self
            .root
            .accessors
            .get(accessor_index)
            .ok_or_else(|| format!("accessor {accessor_index} does not exist"))?;
        let comp = Comp::from_gl(accessor.component_type).ok_or_else(|| {
            format!(
                "accessor {accessor_index}: unknown componentType {}",
                accessor.component_type
            )
        })?;
        let components = components_of(&accessor.ty).ok_or_else(|| {
            format!(
                "accessor {accessor_index}: unknown type \"{}\"",
                accessor.ty
            )
        })?;
        if accessor.ty.starts_with("MAT") && comp.size() < 4 && accessor.ty != "MAT4" {
            // 1- and 2-byte matrices carry column padding; nothing in VRM uses them.
            return Err(format!(
                "accessor {accessor_index}: {} with {comp:?} components is not supported",
                accessor.ty
            ));
        }
        let count = usize::try_from(accessor.count)
            .map_err(|_| format!("accessor {accessor_index}: negative count"))?;
        let element_size = comp.size() * components;
        let total = count
            .checked_mul(element_size)
            .ok_or_else(|| format!("accessor {accessor_index}: size overflows"))?;

        let mut data: Cow<'a, [u8]> = match accessor.buffer_view {
            Some(view) => {
                let view = idx(Some(view), self.root.buffer_views.len()).ok_or_else(|| {
                    format!("accessor {accessor_index} references a missing bufferView")
                })?;
                let offset = to_usize(accessor.byte_offset, "accessor.byteOffset")?;
                self.packed(view, offset, count, element_size, true)?
            }
            None => {
                // "When undefined, the accessor MUST be initialized with zeros."
                if total > MAX_UNBACKED_BYTES {
                    return Err(format!(
                        "accessor {accessor_index}: {total} bytes of zero-filled data requested"
                    ));
                }
                Cow::Owned(vec![0u8; total])
            }
        };

        if let Some(sparse) = &accessor.sparse {
            let sparse_count = usize::try_from(sparse.count)
                .map_err(|_| format!("accessor {accessor_index}: negative sparse count"))?;
            if sparse_count > count {
                return Err(format!(
                    "accessor {accessor_index}: sparse count {sparse_count} exceeds count {count}"
                ));
            }
            let index_comp = Comp::from_gl(sparse.indices.component_type)
                .filter(|c| matches!(c, Comp::U8 | Comp::U16 | Comp::U32))
                .ok_or_else(|| {
                    format!("accessor {accessor_index}: invalid sparse index componentType")
                })?;
            let views = self.root.buffer_views.len();
            let index_view = idx(sparse.indices.buffer_view, views).ok_or_else(|| {
                format!("accessor {accessor_index}: sparse indices reference a missing bufferView")
            })?;
            let value_view = idx(sparse.values.buffer_view, views).ok_or_else(|| {
                format!("accessor {accessor_index}: sparse values reference a missing bufferView")
            })?;
            // Sparse index / value views must not use byteStride.
            let indices = self.packed(
                index_view,
                to_usize(sparse.indices.byte_offset, "sparse.indices.byteOffset")?,
                sparse_count,
                index_comp.size(),
                false,
            )?;
            let values = self.packed(
                value_view,
                to_usize(sparse.values.byte_offset, "sparse.values.byteOffset")?,
                sparse_count,
                element_size,
                false,
            )?;
            let target = data.to_mut();
            for i in 0..sparse_count {
                let at = &indices[i * index_comp.size()..(i + 1) * index_comp.size()];
                let element = match index_comp {
                    Comp::U8 => at[0] as usize,
                    Comp::U16 => u16::from_le_bytes([at[0], at[1]]) as usize,
                    _ => u32::from_le_bytes([at[0], at[1], at[2], at[3]]) as usize,
                };
                if element >= count {
                    return Err(format!(
                        "accessor {accessor_index}: sparse index {element} is out of range"
                    ));
                }
                target[element * element_size..(element + 1) * element_size]
                    .copy_from_slice(&values[i * element_size..(i + 1) * element_size]);
            }
        }

        Ok(RawAccessor {
            data,
            count,
            comp,
            components,
            normalized: accessor.normalized,
        })
    }

    /// Read an accessor as `f32`, `components` values per element.
    ///
    /// Integer data is converted the way the glTF spec prescribes for
    /// normalized accessors (`c / 255`, `max(c / 127, -1)`, ...); non-normalized
    /// integers are simply cast.
    pub fn read_f32(&self, accessor_index: usize, components: usize) -> Res<Vec<f32>> {
        let raw = self.raw(accessor_index)?;
        if raw.components != components {
            return Err(format!(
                "accessor {accessor_index}: expected {components} components per element, found {}",
                raw.components
            ));
        }
        let n = raw.count * raw.components;
        let bytes = &raw.data[..];
        let mut out = Vec::with_capacity(n);
        // Signed normalized values: max(c / MAX, -1), so that MIN maps to -1 too.
        let signed = |value: f32, max: f32| {
            if raw.normalized {
                (value / max).max(-1.0)
            } else {
                value
            }
        };
        match raw.comp {
            Comp::F32 => {
                let values = bytes.as_chunks::<4>().0;
                out.extend(values.iter().map(|c| f32::from_le_bytes(*c)));
            }
            Comp::U8 => {
                let scale = if raw.normalized { 1.0 / 255.0 } else { 1.0 };
                out.extend(bytes.iter().map(|&b| b as f32 * scale));
            }
            Comp::I8 => out.extend(bytes.iter().map(|&b| signed(b as i8 as f32, 127.0))),
            Comp::U16 => {
                let scale = if raw.normalized { 1.0 / 65535.0 } else { 1.0 };
                let values = bytes.as_chunks::<2>().0;
                out.extend(values.iter().map(|c| u16::from_le_bytes(*c) as f32 * scale));
            }
            Comp::I16 => {
                let values = bytes.as_chunks::<2>().0;
                out.extend(
                    values
                        .iter()
                        .map(|c| signed(i16::from_le_bytes(*c) as f32, 32767.0)),
                );
            }
            Comp::U32 => {
                let values = bytes.as_chunks::<4>().0;
                out.extend(values.iter().map(|c| u32::from_le_bytes(*c) as f32));
            }
        }
        debug_assert_eq!(out.len(), n);
        Ok(out)
    }

    /// Read an accessor of unsigned integers (indices, joint indices) as `u32`,
    /// `components` values per element.
    pub fn read_u32(&self, accessor_index: usize, components: usize) -> Res<Vec<u32>> {
        let raw = self.raw(accessor_index)?;
        if raw.components != components {
            return Err(format!(
                "accessor {accessor_index}: expected {components} components per element, found {}",
                raw.components
            ));
        }
        let bytes = &raw.data[..];
        let mut out = Vec::with_capacity(raw.count * raw.components);
        match raw.comp {
            Comp::U8 => out.extend(bytes.iter().map(|&b| b as u32)),
            Comp::U16 => {
                let values = bytes.as_chunks::<2>().0;
                out.extend(values.iter().map(|c| u16::from_le_bytes(*c) as u32));
            }
            Comp::U32 => {
                let values = bytes.as_chunks::<4>().0;
                out.extend(values.iter().map(|c| u32::from_le_bytes(*c)));
            }
            other => {
                return Err(format!(
                    "accessor {accessor_index}: {other:?} is not an unsigned integer type"
                ));
            }
        }
        Ok(out)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn root(json: &str) -> Root {
        parse_json(json.as_bytes()).expect("test json")
    }

    #[test]
    fn idx_rejects_negative_and_out_of_range() {
        assert_eq!(idx(Some(2), 3), Some(2));
        assert_eq!(idx(Some(3), 3), None);
        assert_eq!(idx(Some(-1), 3), None);
        assert_eq!(idx(None, 3), None);
    }

    #[test]
    fn null_arrays_and_minus_one_indices_are_tolerated() {
        let r = root(
            r#"{"nodes":[{"children":null,"mesh":-1,"skin":-1}],"meshes":null,
                "skins":[{"joints":[0],"skeleton":-1}]}"#,
        );
        assert_eq!(r.nodes.len(), 1);
        assert!(r.meshes.is_empty());
        assert_eq!(idx(r.nodes[0].mesh, r.meshes.len()), None);
        assert_eq!(idx(r.skins[0].skeleton, r.nodes.len()), None);
    }

    #[test]
    fn reads_floats_with_stride_and_offset() {
        // Two VEC2 f32 elements, 12-byte stride, starting 4 bytes into the view.
        let mut bin = vec![0u8; 4];
        for v in [1.0f32, 2.0, 99.0, 3.0, 4.0, 99.0] {
            bin.extend_from_slice(&v.to_le_bytes());
        }
        let r = root(
            r#"{"buffers":[{"byteLength":28}],
                "bufferViews":[{"buffer":0,"byteOffset":0,"byteLength":28,"byteStride":12}],
                "accessors":[{"bufferView":0,"byteOffset":4,"componentType":5126,"count":2,"type":"VEC2"}]}"#,
        );
        let buffers = Buffers {
            root: &r,
            bin: Some(&bin),
        };
        assert_eq!(
            buffers.read_f32(0, 2).expect("read"),
            vec![1.0, 2.0, 3.0, 4.0]
        );
        // Asking for the wrong shape is an error, not a panic.
        assert!(buffers.read_f32(0, 3).is_err());
    }

    #[test]
    fn normalized_integers_follow_the_spec() {
        let bin = [0u8, 255, 128, 127];
        let r = root(
            r#"{"buffers":[{"byteLength":4}],
                "bufferViews":[{"buffer":0,"byteLength":4}],
                "accessors":[
                  {"bufferView":0,"componentType":5121,"normalized":true,"count":2,"type":"SCALAR"},
                  {"bufferView":0,"byteOffset":2,"componentType":5120,"normalized":true,"count":2,"type":"SCALAR"}]}"#,
        );
        let buffers = Buffers {
            root: &r,
            bin: Some(&bin),
        };
        assert_eq!(buffers.read_f32(0, 1).expect("u8"), vec![0.0, 1.0]);
        assert_eq!(buffers.read_f32(1, 1).expect("i8"), vec![-1.0, 1.0]);
    }

    #[test]
    fn out_of_range_data_is_an_error() {
        let bin = [0u8; 16];
        let cases = [
            // accessor longer than its view
            r#"{"buffers":[{"byteLength":16}],"bufferViews":[{"buffer":0,"byteLength":16}],
                "accessors":[{"bufferView":0,"componentType":5126,"count":5,"type":"SCALAR"}]}"#,
            // view longer than the buffer
            r#"{"buffers":[{"byteLength":16}],"bufferViews":[{"buffer":0,"byteOffset":8,"byteLength":16}],
                "accessors":[{"bufferView":0,"componentType":5126,"count":1,"type":"SCALAR"}]}"#,
            // negative offset
            r#"{"buffers":[{"byteLength":16}],"bufferViews":[{"buffer":0,"byteOffset":-4,"byteLength":8}],
                "accessors":[{"bufferView":0,"componentType":5126,"count":1,"type":"SCALAR"}]}"#,
            // absurd count that would overflow
            r#"{"buffers":[{"byteLength":16}],"bufferViews":[{"buffer":0,"byteLength":16}],
                "accessors":[{"bufferView":0,"componentType":5126,"count":9223372036854775807,"type":"MAT4"}]}"#,
            // unknown component type and type
            r#"{"buffers":[{"byteLength":16}],"bufferViews":[{"buffer":0,"byteLength":16}],
                "accessors":[{"bufferView":0,"componentType":1234,"count":1,"type":"SCALAR"}]}"#,
            r#"{"buffers":[{"byteLength":16}],"bufferViews":[{"buffer":0,"byteLength":16}],
                "accessors":[{"bufferView":0,"componentType":5126,"count":1,"type":"VEC9"}]}"#,
            // external buffer
            r#"{"buffers":[{"byteLength":16,"uri":"other.bin"}],"bufferViews":[{"buffer":0,"byteLength":16}],
                "accessors":[{"bufferView":0,"componentType":5126,"count":1,"type":"SCALAR"}]}"#,
            // missing view / accessor without view asking for too much
            r#"{"accessors":[{"bufferView":3,"componentType":5126,"count":1,"type":"SCALAR"}]}"#,
            r#"{"accessors":[{"componentType":5126,"count":900000000,"type":"MAT4"}]}"#,
        ];
        for (i, json) in cases.iter().enumerate() {
            let r = root(json);
            let buffers = Buffers {
                root: &r,
                bin: Some(&bin),
            };
            assert!(buffers.read_f32(0, 1).is_err(), "case {i} should fail");
            assert!(
                buffers.read_u32(0, 1).is_err(),
                "case {i} should fail (u32)"
            );
        }
        // No BIN chunk at all.
        let r = root(cases[0]);
        assert!(
            Buffers {
                root: &r,
                bin: None
            }
            .read_f32(0, 1)
            .is_err()
        );
    }

    #[test]
    fn sparse_accessor_overrides_base_values() {
        // base: 4 zero u16 scalars (no bufferView); sparse sets element 2 to 7.
        let mut bin = vec![2u8]; // index (u8)
        bin.push(0); // padding
        bin.extend_from_slice(&7u16.to_le_bytes());
        let r = root(
            r#"{"buffers":[{"byteLength":4}],
                "bufferViews":[{"buffer":0,"byteOffset":0,"byteLength":1},{"buffer":0,"byteOffset":2,"byteLength":2}],
                "accessors":[{"componentType":5123,"count":4,"type":"SCALAR",
                  "sparse":{"count":1,"indices":{"bufferView":0,"componentType":5121},"values":{"bufferView":1}}}]}"#,
        );
        let buffers = Buffers {
            root: &r,
            bin: Some(&bin),
        };
        assert_eq!(buffers.read_u32(0, 1).expect("sparse"), vec![0, 0, 7, 0]);
    }

    #[test]
    fn sparse_index_out_of_range_is_an_error() {
        let bin = [9u8, 0, 7, 0];
        let r = root(
            r#"{"buffers":[{"byteLength":4}],
                "bufferViews":[{"buffer":0,"byteOffset":0,"byteLength":1},{"buffer":0,"byteOffset":2,"byteLength":2}],
                "accessors":[{"componentType":5123,"count":4,"type":"SCALAR",
                  "sparse":{"count":1,"indices":{"bufferView":0,"componentType":5121},"values":{"bufferView":1}}}]}"#,
        );
        assert!(
            Buffers {
                root: &r,
                bin: Some(&bin)
            }
            .read_u32(0, 1)
            .is_err()
        );
    }
}
