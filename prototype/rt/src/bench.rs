//! Render the test scene with each available technique at 1080p and 4K,
//! write PNGs and per-pass timings to an output folder.

use std::fmt::Write as _;
use std::path::{Path, PathBuf};

use glam::{Quat, Vec3};

use crate::gpu::{Backend, Gpu, Result};
use crate::render::{Camera, FrameTimes, Light, PASSES, Renderer, Targets, Technique};
use crate::world::{Setup, load_setup};

#[derive(Clone, Debug)]
pub struct BenchOptions {
    pub room: PathBuf,
    pub character: PathBuf,
    pub out: PathBuf,
    pub backends: Vec<Backend>,
    /// Pretend ray query is missing (tests the automatic fallback).
    pub force_fallback: bool,
    pub sizes: Vec<(u32, u32)>,
    /// Frames rendered before measuring (fills the temporal history).
    pub warmup: u32,
    /// Frames measured.
    pub frames: u32,
}

impl BenchOptions {
    pub fn defaults(root: &Path) -> Self {
        Self {
            room: root
                .join("../yugodo/scenes/shapespark-example-room/shapespark-example-room.glb"),
            character: root
                .join("../yugodo/models/vroid-hairsample-female/HairSample_Female.vrm"),
            out: root.join("target/verify"),
            backends: Backend::for_this_os().to_vec(),
            force_fallback: false,
            sizes: vec![(1920, 1080), (3840, 2160)],
            warmup: 16,
            frames: 32,
        }
    }
}

/// Mean, median and minimum of one pass over the measured frames.
#[derive(Clone, Copy, Debug, Default)]
pub struct PassStats {
    pub mean: f64,
    pub median: f64,
    pub min: f64,
}

fn stats(mut v: Vec<f64>) -> Option<PassStats> {
    if v.is_empty() {
        return None;
    }
    v.sort_by(f64::total_cmp);
    Some(PassStats {
        mean: v.iter().sum::<f64>() / v.len() as f64,
        median: v[v.len() / 2],
        min: v[0],
    })
}

#[derive(Clone, Debug)]
pub struct RunResult {
    pub backend: String,
    pub adapter: String,
    pub technique: Technique,
    pub width: u32,
    pub height: u32,
    /// Per pass (same order as [`PASSES`]); `None` when the pass did not run.
    pub passes: Vec<Option<PassStats>>,
    pub total: PassStats,
    pub build_ms: Option<f64>,
}

pub fn light_for(setup: &Setup) -> Light {
    // Key light in front of the character, up and to its right.
    let side = setup.facing.cross(Vec3::Y).normalize();
    Light {
        position: setup.target + setup.facing * 1.3 - side * 0.9 + Vec3::Y * 1.0,
        radius: 0.25,
        intensity: 9.0,
        aim: setup.target - Vec3::Y * 0.4,
    }
}

fn save(path: &Path, rgba: &[u8], width: u32, height: u32) -> Result<()> {
    image::save_buffer(path, rgba, width, height, image::ExtendedColorType::Rgba8)?;
    Ok(())
}

/// Render `warmup` frames, then `frames` more whose timings are returned.
fn measure(
    gpu: &Gpu,
    renderer: &mut Renderer,
    scene: &crate::render::SceneGpu,
    targets: &Targets,
    view: (&Camera, &Light),
    (warmup, frames): (u32, u32),
) -> Result<Vec<FrameTimes>> {
    let mut times = Vec::new();
    for i in 0..warmup + frames {
        let t = renderer.frame(gpu, scene, targets, view.0, view.1, i == 0)?;
        if i >= warmup {
            times.push(t);
        }
    }
    Ok(times)
}

/// Run everything; returns one result per (backend, technique, size).
pub fn run(options: &BenchOptions) -> Result<(Vec<RunResult>, String)> {
    std::fs::create_dir_all(&options.out)?;
    let setup = load_setup(&options.room, &options.character)?;
    let light = light_for(&setup);
    let camera = Camera {
        eye: setup.eye,
        target: setup.target,
        vertical_fov: setup.vertical_fov,
    };
    let mut results = Vec::new();
    let mut log = String::new();
    let _ = writeln!(
        log,
        "scene: {} triangles, {} draws, {} textures",
        setup.world.triangles(),
        setup.world.draws.len(),
        setup.world.images.len()
    );

    for backend in &options.backends {
        let gpu = match Gpu::open(*backend, !options.force_fallback) {
            Ok(gpu) => gpu,
            Err(e) => {
                let _ = writeln!(log, "{backend:?}: skipped ({e})");
                continue;
            }
        };
        let _ = writeln!(
            log,
            "{backend:?}: {} ({}), ray query {}{}",
            gpu.adapter_name,
            gpu.driver,
            if gpu.ray_query {
                "available"
            } else {
                "NOT available -> fallback only"
            },
            gpu.dx12_compiler
                .as_ref()
                .map(|c| format!(", {c}"))
                .unwrap_or_default()
        );
        let tag = format!("{backend:?}").to_lowercase();
        // Automatic choice: ray query when the device has it, and the
        // fallback always (for comparison and as the path for other GPUs).
        let mut techniques = Vec::new();
        if gpu.ray_query {
            techniques.push(Technique::RayQuery);
        }
        techniques.push(Technique::Fallback);
        for technique in techniques {
            let mut renderer = Renderer::new(&gpu, technique)?;
            let scene = renderer.upload(&gpu, &setup)?;
            if let Some(ms) = scene.build_ms {
                let _ = writeln!(
                    log,
                    "  acceleration structures built in {ms:.1} ms (CPU + GPU)"
                );
            }
            let name = match technique {
                Technique::RayQuery => "rt",
                Technique::Fallback => "fallback",
            };
            for &(width, height) in &options.sizes {
                let targets = Targets::new(&gpu.device, width, height);
                renderer.bind(&gpu, &scene, &targets);
                let times = measure(
                    &gpu,
                    &mut renderer,
                    &scene,
                    &targets,
                    (&camera, &light),
                    (options.warmup, options.frames),
                )?;
                let passes: Vec<Option<PassStats>> = (0..PASSES.len())
                    .map(|i| stats(times.iter().filter_map(|t| t.passes[i]).collect()))
                    .collect();
                let total =
                    stats(times.iter().map(FrameTimes::total).collect()).unwrap_or_default();
                let label = format!("{tag}_{name}_{height}p");
                let final_image = renderer.read_output(&gpu, &targets)?;
                save(
                    &options.out.join(format!("{label}_final.png")),
                    &final_image,
                    width,
                    height,
                )?;
                if height <= 1080 {
                    for (denoised, mode, what) in [
                        (false, 1, "shadow_raw"),
                        (true, 1, "shadow_denoised"),
                        (false, 2, "ao_raw"),
                        (true, 2, "ao_denoised"),
                        (false, 0, "final_raw"),
                    ] {
                        let rgba = renderer.debug_image(&gpu, &targets, denoised, mode)?;
                        save(
                            &options.out.join(format!("{label}_{what}.png")),
                            &rgba,
                            width,
                            height,
                        )?;
                    }
                }
                results.push(RunResult {
                    backend: tag.clone(),
                    adapter: gpu.adapter_name.clone(),
                    technique,
                    width,
                    height,
                    passes,
                    total,
                    build_ms: scene.build_ms,
                });

                // Moving camera at 1080p: the denoiser has to reproject.
                if height <= 1080 {
                    for i in 0..24 {
                        let angle = (i as f32 * 1.0).to_radians();
                        let eye = setup.target
                            + Quat::from_rotation_y(angle) * (setup.eye - setup.target);
                        let moving = Camera { eye, ..camera };
                        renderer.frame(&gpu, &scene, &targets, &moving, &light, i == 0)?;
                    }
                    let rgba = renderer.read_output(&gpu, &targets)?;
                    save(
                        &options.out.join(format!("{label}_orbit_final.png")),
                        &rgba,
                        width,
                        height,
                    )?;
                }
            }
        }
    }
    Ok((results, log))
}

/// Results as a text table (milliseconds, mean over the measured frames).
pub fn table(results: &[RunResult]) -> String {
    let mut s = String::new();
    let _ = write!(s, "{:<8} {:<9} {:>5}", "backend", "technique", "size");
    for p in PASSES {
        let _ = write!(s, " {p:>11}");
    }
    let _ = writeln!(s, " {:>9} {:>9}", "total", "median");
    for r in results {
        let _ = write!(
            s,
            "{:<8} {:<9} {:>5}",
            r.backend,
            match r.technique {
                Technique::RayQuery => "ray query",
                Technique::Fallback => "fallback",
            },
            format!("{}p", r.height)
        );
        for p in &r.passes {
            match p {
                Some(p) => {
                    let _ = write!(s, " {:>11.3}", p.mean);
                }
                None => {
                    let _ = write!(s, " {:>11}", "-");
                }
            }
        }
        let _ = writeln!(s, " {:>9.3} {:>9.3}", r.total.mean, r.total.median);
    }
    s
}
