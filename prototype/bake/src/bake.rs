//! The bake from start to finish: layout, rasterization, direct light,
//! gather passes (one bounce more per pass), filtering, dilation, probes.

use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::time::Instant;

use glam::Vec3;
use scene::Scene;

use crate::cpu::{CpuBaker, Lighting, Surfaces};
use crate::denoise;
use crate::gpu::GpuBaker;
use crate::layout::{self, LightmapLayout};
use crate::lights::Light;
use crate::probes::ProbeGrid;
use crate::raster::{self, Atlas};
use crate::settings::{Backend, BakeSettings};
use crate::sky::SkyTable;
use crate::surface::Materials;

/// Progress shared with whoever waits for the bake (another thread, a UI).
#[derive(Default)]
pub struct Progress {
    fraction: AtomicU32,
    stage: Mutex<&'static str>,
    cancel: AtomicBool,
    gentle: AtomicBool,
}

impl Progress {
    /// 0..1.
    pub fn fraction(&self) -> f32 {
        f32::from_bits(self.fraction.load(Ordering::Relaxed))
    }

    pub fn percent(&self) -> u32 {
        (self.fraction() * 100.0).round() as u32
    }

    pub fn stage(&self) -> &'static str {
        self.stage.lock().map(|s| *s).unwrap_or("")
    }

    pub fn cancel(&self) {
        self.cancel.store(true, Ordering::Relaxed);
    }

    /// Bake gently: share the GPU with a renderer (`GpuBaker::gentle`).
    pub fn set_gentle(&self, on: bool) {
        self.gentle.store(on, Ordering::Relaxed);
    }

    pub fn is_gentle(&self) -> bool {
        self.gentle.load(Ordering::Relaxed)
    }

    pub fn cancelled(&self) -> bool {
        self.cancel.load(Ordering::Relaxed)
    }

    pub fn set(&self, stage: &'static str, fraction: f32) {
        if let Ok(mut s) = self.stage.lock() {
            *s = stage;
        }
        // Never goes backwards.
        let old = self.fraction();
        self.fraction
            .store(fraction.clamp(old, 1.0).to_bits(), Ordering::Relaxed);
    }
}

/// Irradiance / pi per texel (so `albedo x lightmap` is the diffuse
/// radiance), as RGBA16F bits; alpha 1 where a surface was baked, 0 in
/// unused atlas space. The same units as the lights: multiply by pbr's
/// `pre_exposure` like everything else.
#[derive(Clone, Debug, PartialEq)]
pub struct Lightmap {
    pub width: u32,
    pub height: u32,
    pub texels: Vec<[u16; 4]>,
}

pub fn half_to_f32(h: u16) -> f32 {
    let sign = if h & 0x8000 != 0 { -1.0 } else { 1.0 };
    let exp = ((h >> 10) & 0x1f) as i32;
    let man = (h & 0x3ff) as f32;
    sign * match exp {
        0 => man * 2f32.powi(-24),
        31 => f32::INFINITY,
        _ => (1.0 + man / 1024.0) * 2f32.powi(exp - 15),
    }
}

impl Lightmap {
    pub fn get(&self, x: u32, y: u32) -> Vec3 {
        let t = self.texels[(y * self.width + x) as usize];
        Vec3::new(half_to_f32(t[0]), half_to_f32(t[1]), half_to_f32(t[2]))
    }

    pub fn bytes(&self) -> &[u8] {
        bytemuck::cast_slice(&self.texels)
    }

    /// Bilinear lookup at atlas UV (0..1).
    pub fn sample(&self, u: f32, v: f32) -> Vec3 {
        let x = u * self.width as f32 - 0.5;
        let y = v * self.height as f32 - 0.5;
        let (x0, y0) = (x.floor(), y.floor());
        let (fx, fy) = (x - x0, y - y0);
        let at = |dx: f32, dy: f32| {
            let xi = ((x0 + dx).max(0.0) as u32).min(self.width - 1);
            let yi = ((y0 + dy).max(0.0) as u32).min(self.height - 1);
            self.get(xi, yi)
        };
        at(0.0, 0.0)
            .lerp(at(1.0, 0.0), fx)
            .lerp(at(0.0, 1.0).lerp(at(1.0, 1.0), fx), fy)
    }
}

/// Timings and counts of one bake.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct BakeStats {
    /// "gpu (adapter)", "cpu (N threads)" or "cache".
    pub backend: String,
    pub triangles: usize,
    pub traced_triangles: usize,
    pub charts: usize,
    pub file_uv1_units: usize,
    pub texels: usize,
    pub probes: usize,
    /// Texels dropped because their rays mostly hit back faces (inside
    /// geometry); dilation fills them from their neighbours.
    pub buried_texels: usize,
    pub rays: u64,
    /// Milliseconds per stage, in order.
    pub stages: Vec<(String, f64)>,
    pub total_ms: f64,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Baked {
    pub layout: LightmapLayout,
    pub lightmap: Lightmap,
    pub probes: ProbeGrid,
    pub stats: BakeStats,
}

impl Baked {
    /// Baked light (irradiance / pi) on the surface at `p` facing `n`: the
    /// closest triangle within 2 cm whose normal agrees, looked up with
    /// bilinear filtering. A linear search, for tests and tools.
    pub fn light_at(&self, scene: &Scene, p: Vec3, n: Vec3) -> Option<Vec3> {
        let mut best: Option<(f32, glam::Vec2)> = None;
        for unit in &self.layout.units {
            let stream = &scene.streams[unit.stream];
            let m = scene
                .palette
                .get(unit.palette as usize)
                .copied()
                .unwrap_or(glam::Mat4::IDENTITY);
            let pos = |i: u32| {
                m.transform_point3(Vec3::from(
                    stream.vertices[unit.source[i as usize] as usize].position,
                ))
            };
            for t in unit.indices.iter().flat_map(|i| i.as_chunks::<3>().0) {
                let (a, b, c) = (pos(t[0]), pos(t[1]), pos(t[2]));
                let normal = (b - a).cross(c - a);
                let len = normal.length();
                if len < 1e-12 || normal.dot(n).abs() < 0.7 * len {
                    continue;
                }
                let nn = normal / len;
                let d = (p - a).dot(nn);
                if d.abs() > 0.02 {
                    continue;
                }
                let q = p - nn * d;
                let area = |x: Vec3, y: Vec3, z: Vec3| (y - x).cross(z - x).dot(nn);
                let (w0, w1, w2) = (
                    area(b, c, q) / len,
                    area(c, a, q) / len,
                    area(a, b, q) / len,
                );
                if w0 < -1e-4 || w1 < -1e-4 || w2 < -1e-4 {
                    continue;
                }
                if best.is_none_or(|(bd, _)| d.abs() < bd) {
                    let uv = |i: u32| glam::Vec2::from(unit.uv[i as usize]);
                    best = Some((d.abs(), uv(t[0]) * w0 + uv(t[1]) * w1 + uv(t[2]) * w2));
                }
            }
        }
        best.map(|(_, uv)| self.lightmap.sample(uv.x, uv.y))
    }
}

/// A device to bake on.
pub struct GpuContext<'a> {
    pub device: &'a wgpu::Device,
    pub queue: &'a wgpu::Queue,
    pub name: String,
}

enum Tracer<'a> {
    Gpu(GpuBaker),
    Cpu(CpuBaker<'a>),
}

/// Bakes `scene`. With a device that has ray query (and a backend other
/// than [`Backend::Cpu`]) the rays run on the GPU, otherwise on all CPU
/// cores.
pub fn bake(
    scene: &Scene,
    settings: &BakeSettings,
    gpu: Option<GpuContext>,
    progress: &Progress,
) -> Result<Baked, String> {
    bake_regions(scene, settings, gpu, progress, &[]).map(|(baked, _)| baked)
}

/// A probe grid of its own for [`bake_regions`]: a box, its spacing
/// (raised until at most `max_probes`), rays per probe, and the longest ray
/// length its visibility moments record.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ProbeRegion {
    pub lo: Vec3,
    pub hi: Vec3,
    pub spacing: f32,
    pub max_probes: u32,
    pub rays: u32,
    pub depth: f32,
}

/// [`bake()`], plus one probe grid per region, lit like the scene's own
/// probes (an irradiance volume: dense where it matters, coarse around).
pub fn bake_regions(
    scene: &Scene,
    settings: &BakeSettings,
    gpu: Option<GpuContext>,
    progress: &Progress,
    regions: &[ProbeRegion],
) -> Result<(Baked, Vec<ProbeGrid>), String> {
    let start = Instant::now();
    let mut stats = BakeStats::default();
    let mut lap = Instant::now();
    let mut stage = |stats: &mut BakeStats, name: &str| {
        stats
            .stages
            .push((name.to_string(), lap.elapsed().as_secs_f64() * 1000.0));
        lap = Instant::now();
    };
    let check = || {
        if progress.cancelled() {
            Err("cancelled".to_string())
        } else {
            Ok(())
        }
    };

    progress.set("uv", 0.0);
    let layout = layout::build(scene, settings)?;
    stats.charts = layout.charts;
    stats.file_uv1_units = layout.file_uv1_units;
    stage(&mut stats, "uv");
    check()?;

    progress.set("raster", 0.08);
    let materials = Materials::new(scene);
    let (atlas, traced) = raster::rasterize(scene, &layout, &materials);
    stats.triangles = layout
        .units
        .iter()
        .map(|u| u.indices.iter().map(|i| i.len() / 3).sum::<usize>())
        .sum();
    stats.traced_triangles = traced.triangles();
    let texels: Vec<u32> = (0..atlas.len() as u32)
        .filter(|&i| atlas.valid(i as usize))
        .collect();
    stats.texels = texels.len();
    stage(&mut stats, "raster");
    check()?;

    progress.set("accel", 0.12);
    let want_gpu = settings.backend != Backend::Cpu;
    let tracer = match gpu {
        Some(g) if want_gpu && crate::gpu::supported(g.device) => {
            stats.backend = format!("gpu ({})", g.name);
            Tracer::Gpu(
                GpuBaker::new(g.device, g.queue, &traced, atlas.width, atlas.height)?
                    .gentle(progress.is_gentle()),
            )
        }
        _ if settings.backend == Backend::Gpu => {
            return Err("no GPU with ray query for the bake".into());
        }
        _ => {
            let cpu = CpuBaker::new(&traced);
            stats.backend = format!("cpu ({} threads)", cpu.threads);
            Tracer::Cpu(cpu)
        }
    };
    stage(&mut stats, "accel");
    check()?;

    let sky = SkyTable::new(settings.sky.as_ref());
    let mut lights = if settings.scene_lights {
        Light::from_scene(scene)
    } else {
        Vec::new()
    };
    for light in &mut lights {
        light.color *= settings.scene_light_scale;
    }
    lights.extend_from_slice(&settings.lights);
    let lighting = Lighting {
        sky: &sky,
        lights: &lights,
        sun: settings.sun,
        emissive: settings.emissive_lights,
        probe_lights: settings.probe_direct_lights,
        probe_depth: settings.probe_spacing * 4.0,
        probe_clamp: settings.probe_ray_clamp,
    };

    // Work split for the progress bar.
    let direct_samples = (settings.samples / 4).clamp(16, 128);
    let pass_samples: Vec<u32> = (0..settings.bounces.max(1))
        .map(|p| {
            if p + 1 == settings.bounces.max(1) {
                settings.samples.max(1)
            } else {
                (settings.samples / 4).max(16)
            }
        })
        .collect();
    // Region grids, sized now so the progress bar knows their share.
    let mut region_grids: Vec<(ProbeGrid, u32, f32)> = regions
        .iter()
        .map(|r| {
            (
                ProbeGrid::new(r.lo, r.hi, r.spacing, r.max_probes),
                r.rays.max(1),
                r.depth.max(1e-3),
            )
        })
        .collect();
    let region_cost: f64 = region_grids
        .iter()
        .map(|(g, rays, _)| g.len() as f64 * *rays as f64 / (texels.len().max(1) as f64))
        .sum();
    let probe_cost = settings.probe_rays as f64 * 0.02 + region_cost;
    let total_work: f64 = direct_samples as f64 * (1.0 + lights.len() as f64) * 0.5
        + pass_samples.iter().map(|&s| s as f64).sum::<f64>()
        + probe_cost;
    let span = 0.85 - 0.15;
    let mut done_work = 0.0f64;
    let at = |done: f64| 0.15 + span * (done / total_work) as f32;

    // Direct light.
    progress.set("direct", at(0.0));
    let w_direct = direct_samples as f64 * (1.0 + lights.len() as f64) * 0.5;
    let report = |base: f64, weight: f64, name: &'static str| {
        move |f: f32| progress.set(name, at(base + weight * f as f64))
    };
    let direct = match &tracer {
        Tracer::Gpu(g) => g.direct(
            &atlas,
            &texels,
            &lighting,
            direct_samples,
            &report(done_work, w_direct, "direct"),
        )?,
        Tracer::Cpu(c) => c.direct(
            &atlas,
            &texels,
            &lighting,
            direct_samples,
            &report(done_work, w_direct, "direct"),
        ),
    };
    done_work += w_direct;
    stats.rays += texels.len() as u64
        * direct_samples as u64
        * (settings.sun.is_some() as u64 + lights.len() as u64);
    stage(&mut stats, "direct");
    check()?;

    // Per-atlas arrays the rays read at their hit points (dilated).
    let n = atlas.len();
    let mut known = denoise::covered(&atlas);
    let mut albedo = atlas.albedo.clone();
    let mut emission = atlas.emission.clone();
    {
        let mut k = known.clone();
        denoise::dilate(
            &mut albedo,
            &mut k,
            atlas.width,
            atlas.height,
            layout.padding + 2,
        );
        let mut k = known.clone();
        denoise::dilate(
            &mut emission,
            &mut k,
            atlas.width,
            atlas.height,
            layout.padding + 2,
        );
    }
    let mut direct_map = vec![Vec3::ZERO; n];
    for (k, &i) in texels.iter().enumerate() {
        direct_map[i as usize] = direct[k];
    }
    let mut light = vec![Vec3::ZERO; n];
    let mut good = known.clone();
    for (p, &samples) in pass_samples.iter().enumerate() {
        progress.set("bounce", at(done_work));
        let w = samples as f64;
        let gathered = match &tracer {
            Tracer::Gpu(g) => g.gather(
                &atlas,
                &texels,
                &lighting,
                &albedo,
                &emission,
                &light,
                samples,
                p as u32,
                &report(done_work, w, "bounce"),
            )?,
            Tracer::Cpu(c) => {
                let surfaces = Surfaces {
                    width: atlas.width,
                    height: atlas.height,
                    albedo: &albedo,
                    emission: &emission,
                    light: &light,
                };
                c.gather(
                    &atlas,
                    &texels,
                    &lighting,
                    &surfaces,
                    samples,
                    p as u32,
                    &report(done_work, w, "bounce"),
                )
            }
        };
        done_work += w;
        stats.rays += texels.len() as u64 * samples as u64;
        let mut indirect = vec![Vec3::ZERO; n];
        for (k, &i) in texels.iter().enumerate() {
            indirect[i as usize] = gathered[k].0;
            // Texels whose rays mostly hit back faces are inside geometry
            // (under a wall, inside a sofa): drop them, dilation refills.
            if p == 0 && gathered[k].1 > 0.5 {
                good[i as usize] = false;
            }
        }
        let mut direct_pass = direct_map.clone();
        if settings.denoise {
            denoise::atrous(&mut indirect, &atlas, &good, denoise::INDIRECT);
            if p == 0 {
                denoise::atrous(&mut direct_pass, &atlas, &good, denoise::DIRECT);
                direct_map = direct_pass.clone();
            }
        }
        for i in 0..n {
            light[i] = if good[i] {
                direct_map[i] + indirect[i]
            } else {
                Vec3::ZERO
            };
        }
        if p == 0 {
            stats.buried_texels = texels.iter().filter(|&&i| !good[i as usize]).count();
            if std::env::var_os("BAKE_DEBUG").is_some() {
                let mean = |v: &[Vec3]| {
                    texels.iter().map(|&i| v[i as usize]).sum::<Vec3>() / texels.len().max(1) as f32
                };
                let back: f32 =
                    gathered.iter().map(|g| g.1).sum::<f32>() / gathered.len().max(1) as f32;
                eprintln!(
                    "pass 0: mean direct {:?} indirect {:?} backface {back:.3}",
                    mean(&direct_map),
                    mean(&indirect)
                );
            }
        }
        known.copy_from_slice(&good);
        denoise::dilate(
            &mut light,
            &mut known,
            atlas.width,
            atlas.height,
            layout.padding + 2,
        );
        stage(&mut stats, &format!("bounce {}", p + 1));
        check()?;
    }

    // Probes.
    progress.set("probes", at(done_work));
    let mut grid = ProbeGrid::new(
        traced.bounds_min,
        traced.bounds_max,
        settings.probe_spacing,
        settings.max_probes,
    );
    let positions = grid.positions();
    let own_cost = settings.probe_rays as f64 * 0.02;
    let raw = match &tracer {
        Tracer::Gpu(g) => g.probes(
            &positions,
            &lighting,
            &albedo,
            &emission,
            &light,
            settings.probe_rays,
            &report(done_work, own_cost, "probes"),
        )?,
        Tracer::Cpu(c) => {
            let surfaces = Surfaces {
                width: atlas.width,
                height: atlas.height,
                albedo: &albedo,
                emission: &emission,
                light: &light,
            };
            c.probes(
                &positions,
                &lighting,
                &surfaces,
                settings.probe_rays,
                &report(done_work, own_cost, "probes"),
            )
        }
    };
    done_work += own_cost;
    stats.rays += positions.len() as u64 * (settings.probe_rays as u64 + 64);
    grid.fill(&raw);
    stats.probes = grid.len();
    stage(&mut stats, "probes");
    check()?;

    // Region grids (an irradiance volume).
    for (region, rays, depth) in &mut region_grids {
        let grid_positions = region.positions();
        let w = grid_positions.len() as f64 * *rays as f64 / (texels.len().max(1) as f64);
        let region_lighting = Lighting {
            probe_depth: *depth,
            ..lighting
        };
        // Probe relocation (as in DDGI): a first look with few rays finds
        // probes inside geometry or right against a surface, which move up
        // to 0.45 of the spacing into the open; then the real bake.
        let scout_rays = 128.min(*rays);
        let scout = match &tracer {
            Tracer::Gpu(g) => g.probes(
                &grid_positions,
                &region_lighting,
                &albedo,
                &emission,
                &light,
                scout_rays,
                &|_| {},
            )?,
            Tracer::Cpu(c) => {
                let surfaces = Surfaces {
                    width: atlas.width,
                    height: atlas.height,
                    albedo: &albedo,
                    emission: &emission,
                    light: &light,
                };
                c.probes(
                    &grid_positions,
                    &region_lighting,
                    &surfaces,
                    scout_rays,
                    &|_| {},
                )
            }
        };
        region.offset = scout
            .iter()
            .map(|r| crate::probes::relocation(r, region.spacing))
            .collect();
        let positions: Vec<Vec3> = grid_positions
            .iter()
            .zip(&region.offset)
            .map(|(p, o)| *p + *o)
            .collect();
        let raw = match &tracer {
            Tracer::Gpu(g) => g.probes(
                &positions,
                &region_lighting,
                &albedo,
                &emission,
                &light,
                *rays,
                &report(done_work, w, "volume"),
            )?,
            Tracer::Cpu(c) => {
                let surfaces = Surfaces {
                    width: atlas.width,
                    height: atlas.height,
                    albedo: &albedo,
                    emission: &emission,
                    light: &light,
                };
                c.probes(
                    &positions,
                    &region_lighting,
                    &surfaces,
                    *rays,
                    &report(done_work, w, "volume"),
                )
            }
        };
        done_work += w;
        stats.rays += positions.len() as u64 * (*rays as u64 + 64);
        region.fill(&raw);
        stats.probes += region.len();
        check()?;
    }
    if !region_grids.is_empty() {
        stage(&mut stats, "volume");
    }

    progress.set("finish", 0.9);
    let lightmap = to_lightmap(&atlas, &light, &known);
    stats.total_ms = start.elapsed().as_secs_f64() * 1000.0;
    progress.set("done", 1.0);
    Ok((
        Baked {
            layout,
            lightmap,
            probes: grid,
            stats,
        },
        region_grids.into_iter().map(|(g, _, _)| g).collect(),
    ))
}

fn to_lightmap(atlas: &Atlas, light: &[Vec3], known: &[bool]) -> Lightmap {
    let h = |x: f32| pbr::env::f16_bits(x.clamp(0.0, 65000.0));
    let one = h(1.0);
    Lightmap {
        width: atlas.width,
        height: atlas.height,
        texels: light
            .iter()
            .zip(known)
            .map(|(l, &k)| {
                if k {
                    [h(l.x), h(l.y), h(l.z), one]
                } else {
                    [0, 0, 0, 0]
                }
            })
            .collect(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn half_round_trip() {
        for v in [0.0f32, 1.0, 0.5, 3.25, 1000.0, 1e-5] {
            let back = half_to_f32(pbr::env::f16_bits(v));
            assert!((back - v).abs() <= v * 1e-3 + 1e-7, "{v} -> {back}");
        }
    }
}
