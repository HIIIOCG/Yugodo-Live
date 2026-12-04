//! Bake results on disk, keyed by the scene file's contents and the light
//! settings: an unchanged scene with unchanged settings loads instead of
//! baking again.
//!
//! File: `<cache dir>/<key as 16 hex digits>.lmbake`, little-endian:
//! magic `HLMB`, format version, key, then the layout, the lightmap
//! (RGBA16F) and the probe grid. A file that does not parse (old version,
//! truncated) counts as missing and is baked over.

use std::path::{Path, PathBuf};

use glam::{UVec3, Vec3};

use crate::bake::{BakeStats, Baked, Lightmap};
use crate::layout::{LightmapLayout, UnitLayout};
use crate::probes::ProbeGrid;
use crate::settings::{BakeSettings, Fnv};

const MAGIC: &[u8; 4] = b"HLMB";
/// Bump when the bake's output changes for the same input (algorithm or
/// file format), so old cache entries are not reused.
/// 2: the probes' visibility moments (`ProbeGrid::depth`) follow each probe;
/// 3: as octahedral maps; 4: probe offsets (`ProbeGrid::offset`); 5:
/// `noshadow` materials cast no direct shadows; 6: metallic from the
/// metallic-roughness texture; 7: sheer cloth (`sheer=` materials) lets
/// light through.
pub const FORMAT_VERSION: u32 = 7;

/// Cache key of a scene file's bytes plus the settings.
pub fn key(scene_bytes: &[u8], settings: &BakeSettings) -> u64 {
    let mut h = Fnv::default();
    h.write(MAGIC);
    h.write(&FORMAT_VERSION.to_le_bytes());
    h.write(&(scene_bytes.len() as u64).to_le_bytes());
    h.write(scene_bytes);
    settings.hash_into(&mut h);
    h.finish()
}

pub fn path(dir: &Path, key: u64) -> PathBuf {
    dir.join(format!("{key:016x}.lmbake"))
}

struct Writer(Vec<u8>);

impl Writer {
    fn u32(&mut self, v: u32) {
        self.0.extend_from_slice(&v.to_le_bytes());
    }
    fn u64(&mut self, v: u64) {
        self.0.extend_from_slice(&v.to_le_bytes());
    }
    fn f32(&mut self, v: f32) {
        self.0.extend_from_slice(&v.to_le_bytes());
    }
    fn vec3(&mut self, v: Vec3) {
        for c in v.to_array() {
            self.f32(c);
        }
    }
    fn u32s(&mut self, v: &[u32]) {
        self.u32(v.len() as u32);
        self.0.extend_from_slice(bytemuck::cast_slice(v));
    }
}

struct Reader<'a>(&'a [u8]);

impl Reader<'_> {
    fn take(&mut self, n: usize) -> Option<&[u8]> {
        if self.0.len() < n {
            return None;
        }
        let (a, b) = self.0.split_at(n);
        self.0 = b;
        Some(a)
    }
    fn u32(&mut self) -> Option<u32> {
        Some(u32::from_le_bytes(self.take(4)?.try_into().ok()?))
    }
    fn u64(&mut self) -> Option<u64> {
        Some(u64::from_le_bytes(self.take(8)?.try_into().ok()?))
    }
    fn f32(&mut self) -> Option<f32> {
        Some(f32::from_le_bytes(self.take(4)?.try_into().ok()?))
    }
    fn vec3(&mut self) -> Option<Vec3> {
        Some(Vec3::new(self.f32()?, self.f32()?, self.f32()?))
    }
    fn u32s(&mut self) -> Option<Vec<u32>> {
        let n = self.u32()? as usize;
        let bytes = self.take(n.checked_mul(4)?)?;
        Some(
            bytes
                .as_chunks::<4>()
                .0
                .iter()
                .map(|c| u32::from_le_bytes(*c))
                .collect(),
        )
    }
}

pub fn encode(key: u64, baked: &Baked) -> Vec<u8> {
    let mut w = Writer(Vec::new());
    w.0.extend_from_slice(MAGIC);
    w.u32(FORMAT_VERSION);
    w.u64(key);
    let l = &baked.layout;
    for v in [
        l.width,
        l.height,
        l.padding,
        l.charts as u32,
        l.file_uv1_units as u32,
        l.rejected_uv1_units as u32,
        l.units.len() as u32,
    ] {
        w.u32(v);
    }
    w.f32(l.texels_per_meter);
    for u in &l.units {
        w.u32(u.stream as u32);
        w.u32(u.palette);
        w.u32(u.file_uv1 as u32);
        w.u32(u.charts);
        w.u32s(&u.draws.iter().map(|&d| d as u32).collect::<Vec<_>>());
        w.u32(u.indices.len() as u32);
        for i in &u.indices {
            w.u32s(i);
        }
        w.u32s(&u.source);
        w.u32s(&u.chart_starts);
        let uv: Vec<u32> =
            u.uv.iter()
                .flat_map(|p| [p[0].to_bits(), p[1].to_bits()])
                .collect();
        w.u32s(&uv);
    }
    let m = &baked.lightmap;
    w.u32(m.width);
    w.u32(m.height);
    w.0.extend_from_slice(m.bytes());
    write_grid(&mut w, &baked.probes);
    w.0
}

fn write_grid(w: &mut Writer, p: &ProbeGrid) {
    w.vec3(p.origin);
    w.f32(p.spacing);
    for d in p.dims.to_array() {
        w.u32(d);
    }
    for i in 0..p.len() {
        for c in &p.sh[i] {
            w.vec3(*c);
        }
        w.f32(p.sun_visibility[i]);
        w.u32(p.valid[i] as u32);
        for v in p
            .depth
            .get(i)
            .copied()
            .unwrap_or([[0.0; 2]; crate::probes::DEPTH_TEXELS])
            .iter()
            .flatten()
        {
            w.f32(*v);
        }
        w.vec3(p.offset.get(i).copied().unwrap_or(Vec3::ZERO));
    }
}

fn read_grid(r: &mut Reader) -> Option<ProbeGrid> {
    let origin = r.vec3()?;
    let spacing = r.f32()?;
    let dims = UVec3::new(r.u32()?, r.u32()?, r.u32()?);
    let n = (dims.x as usize)
        .checked_mul(dims.y as usize)?
        .checked_mul(dims.z as usize)?;
    // Each probe takes 112 + 8 x DEPTH_TEXELS bytes: a count the rest cannot hold is corrupt.
    if n.checked_mul(124 + 8 * crate::probes::DEPTH_TEXELS)? > r.0.len() {
        return None;
    }
    let mut sh = Vec::with_capacity(n);
    let mut sun_visibility = Vec::with_capacity(n);
    let mut valid = Vec::with_capacity(n);
    let mut depth = Vec::with_capacity(n);
    let mut offset = Vec::with_capacity(n);
    for _ in 0..n {
        let mut c = [Vec3::ZERO; 9];
        for v in &mut c {
            *v = r.vec3()?;
        }
        sh.push(c);
        sun_visibility.push(r.f32()?);
        valid.push(r.u32()? != 0);
        let mut d = [[0.0f32; 2]; crate::probes::DEPTH_TEXELS];
        for v in d.iter_mut().flatten() {
            *v = r.f32()?;
        }
        depth.push(d);
        offset.push(r.vec3()?);
    }
    Some(ProbeGrid {
        origin,
        spacing,
        dims,
        sh,
        sun_visibility,
        valid,
        depth,
        offset,
    })
}

/// Magic of a probe-volume file ([`encode_volume`]).
const VOLUME_MAGIC: &[u8; 4] = b"HLMV";

/// Probe grids alone (no lightmap), e.g. an irradiance volume baked for
/// a viewer's own props (yugodo's feature props): magic `HLMV`, format
/// version, key, grid count, then the grids as in a `.lmbake` file.
pub fn encode_volume(key: u64, grids: &[ProbeGrid]) -> Vec<u8> {
    let mut w = Writer(Vec::new());
    w.0.extend_from_slice(VOLUME_MAGIC);
    w.u32(FORMAT_VERSION);
    w.u64(key);
    w.u32(grids.len() as u32);
    for g in grids {
        write_grid(&mut w, g);
    }
    w.0
}

pub fn decode_volume(bytes: &[u8], expect_key: u64) -> Option<Vec<ProbeGrid>> {
    let mut r = Reader(bytes);
    if r.take(4)? != VOLUME_MAGIC || r.u32()? != FORMAT_VERSION || r.u64()? != expect_key {
        return None;
    }
    let count = r.u32()?;
    let mut grids = Vec::new();
    for _ in 0..count.min(64) {
        grids.push(read_grid(&mut r)?);
    }
    r.0.is_empty().then_some(grids)
}

pub fn volume_path(dir: &Path, key: u64) -> PathBuf {
    dir.join(format!("{key:016x}.gibake"))
}

pub fn load_volume(dir: &Path, key: u64) -> Option<Vec<ProbeGrid>> {
    decode_volume(&std::fs::read(volume_path(dir, key)).ok()?, key)
}

/// Writes atomically (temporary file, then rename).
pub fn store_volume(dir: &Path, key: u64, grids: &[ProbeGrid]) -> std::io::Result<PathBuf> {
    std::fs::create_dir_all(dir)?;
    let target = volume_path(dir, key);
    let tmp = target.with_extension(format!("tmp{}", std::process::id()));
    std::fs::write(&tmp, encode_volume(key, grids))?;
    std::fs::rename(&tmp, &target)?;
    Ok(target)
}

pub fn decode(bytes: &[u8], expect_key: u64) -> Option<Baked> {
    let mut r = Reader(bytes);
    if r.take(4)? != MAGIC || r.u32()? != FORMAT_VERSION || r.u64()? != expect_key {
        return None;
    }
    let (width, height, padding, charts, file_uv1_units, rejected_uv1_units, units) = (
        r.u32()?,
        r.u32()?,
        r.u32()?,
        r.u32()?,
        r.u32()?,
        r.u32()?,
        r.u32()?,
    );
    let texels_per_meter = r.f32()?;
    let mut list = Vec::new();
    for _ in 0..units {
        let stream = r.u32()? as usize;
        let palette = r.u32()?;
        let file_uv1 = r.u32()? != 0;
        let charts = r.u32()?;
        let draws: Vec<usize> = r.u32s()?.into_iter().map(|d| d as usize).collect();
        let n = r.u32()? as usize;
        let mut indices = Vec::with_capacity(n.min(1 << 20));
        for _ in 0..n {
            indices.push(r.u32s()?);
        }
        let source = r.u32s()?;
        let chart_starts = r.u32s()?;
        let uv: Vec<[f32; 2]> = r
            .u32s()?
            .as_chunks::<2>()
            .0
            .iter()
            .map(|c| [f32::from_bits(c[0]), f32::from_bits(c[1])])
            .collect();
        if uv.len() != source.len() || indices.len() != draws.len() {
            return None;
        }
        list.push(UnitLayout {
            stream,
            palette,
            draws,
            indices,
            source,
            uv,
            file_uv1,
            charts,
            chart_starts,
        });
    }
    let (mw, mh) = (r.u32()?, r.u32()?);
    let count = (mw as usize).checked_mul(mh as usize)?;
    let raw = r.take(count.checked_mul(8)?)?;
    let texels: Vec<[u16; 4]> = raw
        .as_chunks::<8>()
        .0
        .iter()
        .map(|c| std::array::from_fn(|k| u16::from_le_bytes([c[2 * k], c[2 * k + 1]])))
        .collect();
    let probes = read_grid(&mut r)?;
    if !r.0.is_empty() {
        return None;
    }
    Some(Baked {
        layout: LightmapLayout {
            width,
            height,
            texels_per_meter,
            padding,
            units: list,
            charts: charts as usize,
            file_uv1_units: file_uv1_units as usize,
            rejected_uv1_units: rejected_uv1_units as usize,
        },
        lightmap: Lightmap {
            width: mw,
            height: mh,
            texels,
        },
        probes,
        stats: BakeStats {
            backend: "cache".into(),
            ..Default::default()
        },
    })
}

pub fn load(dir: &Path, key: u64) -> Option<Baked> {
    let bytes = std::fs::read(path(dir, key)).ok()?;
    decode(&bytes, key)
}

/// Writes atomically (temporary file, then rename).
pub fn store(dir: &Path, key: u64, baked: &Baked) -> std::io::Result<PathBuf> {
    std::fs::create_dir_all(dir)?;
    let target = path(dir, key);
    let tmp = target.with_extension(format!("tmp{}", std::process::id()));
    std::fs::write(&tmp, encode(key, baked))?;
    std::fs::rename(&tmp, &target)?;
    Ok(target)
}
