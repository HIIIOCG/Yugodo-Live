//! Baked scene lighting (`prototype/bake`) for the window: the quality
//! card's "烘焙" choices.
//!
//! - The first time a baked choice is on for a scene, a bake starts in the
//!   background ([`bake::BakeJob`], its own GPU device, or the CPU without
//!   ray query). Settings already baked come from the cache (about 0.1 s).
//! - When it is done, a worker thread reads the scene file again with the
//!   lightmap coordinates in TEXCOORD_1 (`bake::apply::with_lightmap_uv`)
//!   and uploads it; the window then swaps it in with its lightmap.
//! - Until then, and whenever the light or the scene's turn no longer
//!   matches the bake (stale), the scene keeps the live shadow maps and the
//!   card offers to bake again ([`BakeRequest::Rebake`]).
//! - Characters take their light from the bake's probes ([`ProbeLight`]).
//! - The cache lives in `cache/bake/` next to the scenes folder (not in
//!   git): at most [`CACHE_KEEP`] files and [`CACHE_MAX_BYTES`], the oldest
//!   removed first; the card can clear it.
//!
//! Child module of `scene_pbr` (uses the scene's private state).

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::mpsc::{Receiver, TryRecvError};
use std::time::{Duration, Instant, SystemTime};

use glam::{Mat3, Mat4, Vec3};

use super::super::ProbeLight;
use super::{INDOOR_LUX, NEXT_SCENE, SceneGpu, SceneLoader};
use crate::light::Lighting;

/// Cache files kept at most.
pub const CACHE_KEEP: usize = 8;
/// Cache size kept at most (the newest file always stays).
pub const CACHE_MAX_BYTES: u64 = 1 << 30;
/// Cache files' extension (`bake::cache`).
const CACHE_EXTENSION: &str = "lmbake";

/// What the scene card (and the control status, `scene.bake`) shows about
/// baking.
#[derive(Debug, Clone, Default, PartialEq, serde::Serialize)]
pub struct BakeStatus {
    /// A baked choice is on and a scene is shown.
    pub active: bool,
    /// A bake (or loading the lightmapped scene) is running.
    pub baking: bool,
    pub percent: f32,
    /// `bake::Progress::stage` (uv, raster, accel, direct, bounce, probes),
    /// or `upload` while the lightmapped scene loads.
    pub stage: String,
    /// The scene is lit by its bake.
    pub ready: bool,
    /// There is a bake, but the light or the scene's turn has changed.
    pub stale: bool,
    pub error: Option<String>,
    /// Files and bytes in the cache folder.
    pub cache_files: usize,
    pub cache_bytes: u64,
}

/// Buttons of the scene card (and `POST /api/window/bake?do=`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BakeRequest {
    Rebake,
    Cancel,
    ClearCache,
}

impl BakeRequest {
    /// From the control interface's `do=` value.
    pub fn parse(text: &str) -> Option<BakeRequest> {
        match text {
            "rebake" => Some(BakeRequest::Rebake),
            "cancel" => Some(BakeRequest::Cancel),
            "clear_cache" => Some(BakeRequest::ClearCache),
            _ => None,
        }
    }
}

/// A finished bake, applied to the scene.
pub(super) struct AppliedBake {
    pub settings: bake::BakeSettings,
    pub probes: Arc<bake::ProbeGrid>,
}

struct Running {
    job: bake::BakeJob,
    started: Instant,
    settings: bake::BakeSettings,
    scene: u64,
}

/// The lightmapped scene, uploaded on a worker thread.
struct Uploaded {
    scene: pbr::GpuScene,
    lightmap: (u32, u32, Vec<u8>),
    probes: bake::ProbeGrid,
}

struct Uploading {
    rx: Receiver<Result<Uploaded, String>>,
    settings: bake::BakeSettings,
    scene: u64,
}

/// Probes of the scene on screen, for the characters.
struct CurrentProbes {
    grid: Arc<bake::ProbeGrid>,
    /// World to the scene file's space.
    to_scene: Mat4,
    /// Average irradiance of the open sky (the environment's SH).
    open_sky: Vec3,
}

#[derive(Default)]
pub struct BakeControl {
    running: Option<Running>,
    uploading: Option<Uploading>,
    rebake: bool,
    /// Scene id an automatic bake was started for (once per scene).
    auto_started: u64,
    error: Option<String>,
    status: BakeStatus,
    probes: Option<CurrentProbes>,
    cache_dir: Option<PathBuf>,
    cache_checked: Option<Instant>,
}

/// The bake for the main light and the scene's turn: the sun's direction
/// in the scene file's space (the sky follows it), the sky light of the
/// scene card, the file's lamps scaled as yugodo draws them.
pub(super) fn settings_for(placement: Mat4, light: &Lighting, ambient: f32) -> bake::BakeSettings {
    let turn = Mat3::from_mat4(placement);
    let turn = Mat3::from_cols(turn.x_axis.normalize_or_zero(), turn.y_axis.normalize_or_zero(), turn.z_axis.normalize_or_zero());
    let travel = (turn.transpose() * -light.direction()).normalize_or(Vec3::NEG_Y);
    // Rounded, so float noise in the placement does not make a bake stale.
    let round = |v: f32| (v * 1e4).round() / 1e4;
    let direction = Vec3::new(round(travel.x), round(travel.y), round(travel.z)).normalize_or(Vec3::NEG_Y);
    let sun = bake::SunLight { direction, color: Vec3::ONE, illuminance: 1.0, angular_radius: 0.01 };
    let mut settings = bake::BakeSettings::default().with_sun(sun, round(ambient.max(0.0)));
    settings.scene_light_scale = 1.0 / INDOOR_LUX;
    settings
}

impl BakeControl {
    pub fn status(&self) -> BakeStatus {
        self.status.clone()
    }

    pub fn request(&mut self, request: BakeRequest) {
        match request {
            BakeRequest::Rebake => self.rebake = true,
            BakeRequest::Cancel => {
                if let Some(r) = self.running.take() {
                    r.job.cancel();
                }
                self.uploading = None;
            }
            BakeRequest::ClearCache => {
                if let Some(dir) = &self.cache_dir {
                    clear_cache(dir);
                }
                self.cache_checked = None;
            }
        }
    }

    /// The probe light of a character model, when the scene is lit by its
    /// bake.
    pub fn probe_light(&self, centre: Vec3) -> Option<ProbeLight> {
        let p = self.probes.as_ref()?;
        let sample = p.grid.sample(p.to_scene.transform_point3(centre));
        let open = p.open_sky.max(Vec3::splat(1e-4));
        Some(ProbeLight { sun_visibility: sample.sun_visibility, ambient: (sample.ambient() / open).clamp(Vec3::ZERO, Vec3::splat(1.5)) })
    }

    /// Once per frame, before the scene is prepared: start, finish and
    /// apply bakes, and decide whether the scene uses its lightmap.
    #[allow(clippy::too_many_arguments)]
    pub(super) fn update(
        &mut self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        renderer: &pbr::PbrRenderer,
        loader: impl FnOnce() -> SceneLoader,
        scene: Option<&SceneGpu>,
        light: &Lighting,
        wanted: bool,
    ) {
        // Known as soon as a scene is loaded, so "clear cache" works before
        // any bake.
        if let Some(source) = scene.and_then(|s| s.source.as_ref()) {
            self.cache_dir = Some(source.cache_dir.clone());
        }
        if let Some(dir) = &self.cache_dir
            && self.cache_checked.is_none_or(|t| t.elapsed() > Duration::from_secs(2))
        {
            let (files, bytes) = cache_usage(dir);
            self.status.cache_files = files;
            self.status.cache_bytes = bytes;
            self.cache_checked = Some(Instant::now());
        }
        let Some(scene) = scene.filter(|s| wanted && s.source.is_some()) else {
            if let Some(scene) = scene {
                scene.lock().use_lightmap = false;
            }
            if let Some(r) = self.running.take() {
                r.job.cancel();
            }
            self.uploading = None;
            self.probes = None;
            // Only the cache numbers stay meaningful.
            self.status = BakeStatus {
                cache_files: self.status.cache_files,
                cache_bytes: self.status.cache_bytes,
                ..BakeStatus::default()
            };
            return;
        };
        let source = scene.source.as_ref().expect("checked");
        let scene_id = scene.id();
        let (placement, ambient) = {
            let locked = scene.lock();
            (locked.scene.placement(), locked.look.ambient)
        };
        let desired = settings_for(placement, light, ambient);
        // Another scene file now: its bake no longer matters.
        if self.running.as_ref().is_some_and(|r| r.scene != scene_id)
            && let Some(r) = self.running.take()
        {
            r.job.cancel();
        }
        if self.uploading.as_ref().is_some_and(|u| u.scene != scene_id) {
            self.uploading = None;
        }

        // A finished bake: read the scene again with lightmap UVs.
        if let Some(running) = &mut self.running
            && let Some(result) = running.job.try_take()
        {
            let running = self.running.take().expect("just used");
            match result {
                Ok(baked) if running.scene == scene_id => {
                    eprintln!(
                        "bake: {} ready in {:.1} s ({}x{} lightmap, {} probes)",
                        source.path.display(),
                        running.started.elapsed().as_secs_f64(),
                        baked.lightmap.width,
                        baked.lightmap.height,
                        baked.probes.len()
                    );
                    prune_cache(&source.cache_dir, CACHE_KEEP, CACHE_MAX_BYTES);
                    self.cache_checked = None;
                    let loader = loader();
                    let path = source.path.clone();
                    let (tx, rx) = std::sync::mpsc::channel();
                    let spawned = std::thread::Builder::new().name("bake upload".into()).spawn(move || {
                        let _ = tx.send(upload_lightmapped(&loader, &path, baked));
                    });
                    match spawned {
                        Ok(_) => self.uploading = Some(Uploading { rx, settings: running.settings, scene: scene_id }),
                        Err(e) => self.error = Some(format!("cannot start the upload thread: {e}")),
                    }
                }
                Ok(_) => {}
                Err(e) => {
                    eprintln!("bake: {e}");
                    self.error = Some(e);
                }
            }
        }
        // The lightmapped scene is uploaded: swap it in.
        if let Some(uploading) = &self.uploading {
            match uploading.rx.try_recv() {
                Ok(result) => {
                    let uploading = self.uploading.take().expect("just used");
                    match result {
                        Ok(up) if uploading.scene == scene_id => {
                            let mut new_scene = up.scene;
                            new_scene.set_placement(queue, placement);
                            renderer.set_lightmap(device, queue, &mut new_scene, Some((up.lightmap.0, up.lightmap.1, &up.lightmap.2)));
                            let mut locked = scene.lock();
                            locked.scene = new_scene;
                            locked.lit_by = None;
                            locked.baked = Some(AppliedBake { settings: uploading.settings, probes: Arc::new(up.probes) });
                            drop(locked);
                            // A new scene for the shadow and bind-group caches.
                            scene.id.store(NEXT_SCENE.fetch_add(1, std::sync::atomic::Ordering::Relaxed), std::sync::atomic::Ordering::Relaxed);
                            self.error = None;
                            eprintln!("bake: lightmapped scene in use");
                        }
                        Ok(_) => {}
                        Err(e) => self.error = Some(e),
                    }
                }
                Err(TryRecvError::Empty) => {}
                Err(TryRecvError::Disconnected) => {
                    self.uploading = None;
                    self.error = Some("the upload thread stopped".to_string());
                }
            }
        }
        let scene_id = scene.id();
        let (ready, stale, probes) = {
            let mut locked = scene.lock();
            let applied = locked.baked.as_ref().map(|b| (b.settings == desired, b.probes.clone()));
            let ready = applied.as_ref().is_some_and(|a| a.0);
            locked.use_lightmap = ready;
            (ready, applied.as_ref().is_some_and(|a| !a.0), applied.filter(|a| a.0).map(|a| a.1))
        };
        // Start: the first time for this scene, or when asked to.
        let busy = self.running.is_some() || self.uploading.is_some();
        let first = !ready && !stale && self.auto_started != scene_id && self.error.is_none();
        if !busy && (self.rebake || first) {
            self.rebake = false;
            self.auto_started = scene_id;
            self.error = None;
            let job = bake::BakeJob::start(source.path.clone(), desired.clone(), source.cache_dir.clone(), bake::Device::Own);
            self.running = Some(Running { job, started: Instant::now(), settings: desired, scene: scene_id });
        }
        self.probes = probes.map(|grid| CurrentProbes {
            grid,
            to_scene: placement.inverse(),
            open_sky: renderer.environment().data.irradiance_sh[0] * 0.282_095,
        });
        self.status.active = true;
        self.status.ready = ready;
        self.status.stale = stale && !busy;
        self.status.error = self.error.clone();
        let (baking, percent, stage) = match (&self.running, &self.uploading) {
            (Some(r), _) => (true, r.job.progress().percent() as f32, r.job.progress().stage().to_string()),
            (None, Some(_)) => (true, 100.0, "upload".to_string()),
            _ => (false, 0.0, String::new()),
        };
        self.status.baking = baking;
        self.status.percent = percent;
        self.status.stage = stage;
    }
}

/// Read the scene file with lightmap coordinates and upload it.
fn upload_lightmapped(loader: &SceneLoader, path: &Path, baked: bake::Baked) -> Result<Uploaded, String> {
    let loaded = scene::load_file(path)?;
    let (with_uv, _) = bake::apply::with_lightmap_uv(loaded, &baked.layout);
    let pbr_scene = pbr::PbrScene::from_scene(with_uv);
    let scene = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| loader.uploader.upload(&loader.device, &loader.queue, &pbr_scene)))
        .map_err(|_| "lightmapped scene upload failed".to_string())?;
    Ok(Uploaded { scene, lightmap: (baked.lightmap.width, baked.lightmap.height, baked.lightmap.bytes().to_vec()), probes: baked.probes })
}

/// Cache files, newest first, with sizes.
fn cache_files(dir: &Path) -> Vec<(PathBuf, SystemTime, u64)> {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return Vec::new();
    };
    let mut files: Vec<(PathBuf, SystemTime, u64)> = entries
        .flatten()
        .filter(|e| e.path().extension().is_some_and(|x| x == CACHE_EXTENSION))
        .filter_map(|e| {
            let meta = e.metadata().ok()?;
            Some((e.path(), meta.modified().unwrap_or(SystemTime::UNIX_EPOCH), meta.len()))
        })
        .collect();
    files.sort_by_key(|f| std::cmp::Reverse(f.1));
    files
}

pub fn cache_usage(dir: &Path) -> (usize, u64) {
    let files = cache_files(dir);
    (files.len(), files.iter().map(|f| f.2).sum())
}

/// Keep the newest `keep` files within `max_bytes` (the newest always).
pub fn prune_cache(dir: &Path, keep: usize, max_bytes: u64) {
    let mut total = 0;
    for (i, (path, _, size)) in cache_files(dir).into_iter().enumerate() {
        total += size;
        if i > 0 && (i >= keep || total > max_bytes) {
            let _ = std::fs::remove_file(path);
        }
    }
}

pub fn clear_cache(dir: &Path) {
    for (path, _, _) in cache_files(dir) {
        let _ = std::fs::remove_file(path);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pruning_keeps_the_newest_within_the_limits() {
        let dir = std::env::temp_dir().join(format!("yugodo-bake-cache-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        for i in 0..5u64 {
            let path = dir.join(format!("{i:016x}.lmbake"));
            std::fs::write(&path, vec![0u8; 100]).unwrap();
            let when = SystemTime::UNIX_EPOCH + Duration::from_secs(1_000_000 + i);
            std::fs::File::options().write(true).open(&path).unwrap().set_modified(when).unwrap();
        }
        std::fs::write(dir.join("other.txt"), b"not a cache file").unwrap();
        assert_eq!(cache_usage(&dir), (5, 500));
        prune_cache(&dir, 3, 10_000);
        let left: Vec<String> = cache_files(&dir).iter().map(|f| f.0.file_name().unwrap().to_string_lossy().into_owned()).collect();
        assert_eq!(left, ["0000000000000004.lmbake", "0000000000000003.lmbake", "0000000000000002.lmbake"]);
        prune_cache(&dir, 8, 150);
        assert_eq!(cache_usage(&dir), (1, 100));
        clear_cache(&dir);
        assert_eq!(cache_usage(&dir), (0, 0));
        assert!(dir.join("other.txt").exists());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn settings_follow_the_scene_turn() {
        let light = Lighting::default();
        let still = settings_for(Mat4::IDENTITY, &light, 0.3);
        let moved = settings_for(Mat4::from_translation(Vec3::new(3.0, 0.0, -2.0)) * Mat4::from_scale(Vec3::splat(2.0)), &light, 0.3);
        assert_eq!(still, moved, "moving and scaling need no new bake");
        let turned = settings_for(Mat4::from_rotation_y(0.5), &light, 0.3);
        assert_ne!(still, turned, "turning the scene does");
        assert_ne!(still, settings_for(Mat4::IDENTITY, &light, 0.5), "so does the sky light");
        assert!((still.scene_light_scale - 1.0 / INDOOR_LUX).abs() < 1e-9);
    }
}
