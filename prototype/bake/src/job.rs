//! Cached baking, optionally on a background thread with progress.

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::thread::JoinHandle;
use std::time::Instant;

use crate::bake::{Baked, GpuContext, Progress, bake};
use crate::cache;
use crate::settings::{Backend, BakeSettings};

/// Opens a device of its own with ray query, trying this OS's backends in
/// order (Vulkan, then DX12 on Windows; Metal on macOS). `None` when no
/// adapter offers ray query.
pub fn open_ray_query_device() -> Option<rt::gpu::Gpu> {
    rt::gpu::Backend::for_this_os()
        .iter()
        .filter_map(|&b| rt::gpu::Gpu::open(b, true).ok())
        .find(|g| g.ray_query && crate::gpu::supported(&g.device))
}

/// Which device a background bake uses.
pub enum Device {
    /// Open a separate device (keeps the bake off the renderer's queue).
    Own,
    /// The caller's device; used for rays only if it has ray query.
    Shared {
        device: wgpu::Device,
        queue: wgpu::Queue,
        name: String,
    },
    /// CPU only.
    None,
}

/// Loads the cached bake of `scene_path` with `settings` from `cache_dir`,
/// or bakes it (loading the scene) and stores it there.
pub fn load_or_bake(
    scene_path: &Path,
    settings: &BakeSettings,
    cache_dir: &Path,
    gpu: Option<GpuContext>,
    progress: &Progress,
) -> Result<Baked, String> {
    let start = Instant::now();
    progress.set("hash", 0.0);
    let bytes = std::fs::read(scene_path).map_err(|e| format!("{}: {e}", scene_path.display()))?;
    let key = cache::key(&bytes, settings);
    if let Some(mut baked) = cache::load(cache_dir, key) {
        baked.stats.total_ms = start.elapsed().as_secs_f64() * 1000.0;
        progress.set("done", 1.0);
        return Ok(baked);
    }
    let scene = scene::load_file(scene_path)?;
    drop(bytes);
    let baked = bake(&scene, settings, gpu, progress)?;
    cache::store(cache_dir, key, &baked)
        .map_err(|e| format!("cache {}: {e}", cache_dir.display()))?;
    Ok(baked)
}

/// A finished irradiance volume ([`VolumeJob`]).
pub struct BakedVolume {
    pub grids: Vec<crate::probes::ProbeGrid>,
    pub stats: crate::BakeStats,
    /// Read from the cache instead of baked.
    pub cached: bool,
}

/// Probe grids ([`crate::bake_regions`]) baked on their own thread and
/// device, for a scene the caller builds on that thread (only when the
/// cache has no entry for `key`). Stored as `<key>.gibake` in `cache_dir`.
pub struct VolumeJob {
    progress: Arc<Progress>,
    handle: Option<JoinHandle<Result<BakedVolume, String>>>,
}

impl VolumeJob {
    /// `build` makes the scene and the probe regions (only on a cache miss),
    /// and may refine the settings for that scene (e.g. `detail_box`).
    /// `gentle`: share the GPU with a renderer (smaller submits, pauses).
    pub fn start<F>(
        build: F,
        key: u64,
        settings: BakeSettings,
        cache_dir: PathBuf,
        gentle: bool,
    ) -> VolumeJob
    where
        F: FnOnce(
                &Progress,
                &mut BakeSettings,
            ) -> Result<(scene::Scene, Vec<crate::ProbeRegion>), String>
            + Send
            + 'static,
    {
        let progress = Arc::new(Progress::default());
        progress.set_gentle(gentle);
        let shared = progress.clone();
        let handle = std::thread::Builder::new()
            .name("gi bake".into())
            .spawn(move || {
                let start = Instant::now();
                if let Some(grids) = cache::load_volume(&cache_dir, key) {
                    shared.set("done", 1.0);
                    let stats = crate::BakeStats {
                        backend: "cache".into(),
                        total_ms: start.elapsed().as_secs_f64() * 1000.0,
                        ..Default::default()
                    };
                    return Ok(BakedVolume {
                        grids,
                        stats,
                        cached: true,
                    });
                }
                shared.set("scene", 0.0);
                let mut settings = settings;
                let (scene, regions) = build(&shared, &mut settings)?;
                if shared.cancelled() {
                    return Err("cancelled".into());
                }
                let scene_ms = start.elapsed().as_secs_f64() * 1000.0;
                let own = if settings.backend == Backend::Cpu {
                    None
                } else {
                    open_ray_query_device()
                };
                let ctx = own.as_ref().map(|g| GpuContext {
                    device: &g.device,
                    queue: &g.queue,
                    name: g.adapter_name.clone(),
                });
                let (baked, grids) =
                    crate::bake_regions(&scene, &settings, ctx, &shared, &regions)?;
                let mut stats = baked.stats;
                stats.stages.insert(0, ("scene".into(), scene_ms));
                stats.total_ms = start.elapsed().as_secs_f64() * 1000.0;
                cache::store_volume(&cache_dir, key, &grids)
                    .map_err(|e| format!("cache {}: {e}", cache_dir.display()))?;
                Ok(BakedVolume {
                    grids,
                    stats,
                    cached: false,
                })
            })
            .expect("spawn gi bake thread");
        VolumeJob {
            progress,
            handle: Some(handle),
        }
    }

    pub fn progress(&self) -> &Progress {
        &self.progress
    }

    /// Asks the bake to stop at its next stage boundary.
    pub fn cancel(&self) {
        self.progress.cancel();
    }

    /// The thread is done (its device and memory are freed).
    pub fn is_finished(&self) -> bool {
        self.handle.as_ref().is_none_or(|h| h.is_finished())
    }

    /// The result once finished (`None` while running, or after it was taken).
    pub fn try_take(&mut self) -> Option<Result<BakedVolume, String>> {
        if !self.handle.as_ref()?.is_finished() {
            return None;
        }
        self.handle.take().map(|h| {
            h.join()
                .unwrap_or_else(|_| Err("gi bake thread panicked".into()))
        })
    }

    pub fn wait(mut self) -> Result<BakedVolume, String> {
        match self.handle.take() {
            Some(h) => h
                .join()
                .unwrap_or_else(|_| Err("gi bake thread panicked".into())),
            None => Err("already taken".into()),
        }
    }
}

/// A bake running on its own thread.
pub struct BakeJob {
    progress: Arc<Progress>,
    handle: Option<JoinHandle<Result<Baked, String>>>,
}

impl BakeJob {
    pub fn start(
        scene_path: PathBuf,
        settings: BakeSettings,
        cache_dir: PathBuf,
        device: Device,
    ) -> BakeJob {
        let progress = Arc::new(Progress::default());
        let shared = progress.clone();
        let handle = std::thread::Builder::new()
            .name("bake".into())
            .spawn(move || {
                let own = match (&device, settings.backend) {
                    (_, Backend::Cpu) | (Device::None, _) => None,
                    (Device::Own, _) => open_ray_query_device(),
                    (Device::Shared { .. }, _) => None,
                };
                let ctx = match (&device, &own) {
                    (_, Some(g)) => Some(GpuContext {
                        device: &g.device,
                        queue: &g.queue,
                        name: g.adapter_name.clone(),
                    }),
                    (
                        Device::Shared {
                            device,
                            queue,
                            name,
                        },
                        None,
                    ) if settings.backend != Backend::Cpu => Some(GpuContext {
                        device,
                        queue,
                        name: name.clone(),
                    }),
                    _ => None,
                };
                load_or_bake(&scene_path, &settings, &cache_dir, ctx, &shared)
            })
            .expect("spawn bake thread");
        BakeJob {
            progress,
            handle: Some(handle),
        }
    }

    pub fn progress(&self) -> &Progress {
        &self.progress
    }

    pub fn is_finished(&self) -> bool {
        self.handle.as_ref().is_none_or(|h| h.is_finished())
    }

    /// Asks the bake to stop at its next stage boundary.
    pub fn cancel(&self) {
        self.progress.cancel();
    }

    /// The result once finished (`None` while running, or after it was taken).
    pub fn try_take(&mut self) -> Option<Result<Baked, String>> {
        if !self.handle.as_ref()?.is_finished() {
            return None;
        }
        self.handle.take().map(|h| {
            h.join()
                .unwrap_or_else(|_| Err("bake thread panicked".into()))
        })
    }

    pub fn wait(mut self) -> Result<Baked, String> {
        match self.handle.take() {
            Some(h) => h
                .join()
                .unwrap_or_else(|_| Err("bake thread panicked".into())),
            None => Err("already taken".into()),
        }
    }
}
