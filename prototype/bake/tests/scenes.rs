//! The living room and the stage from `prototype/yugodo/scenes/`: bake
//! time, cache reuse, pictures in `target/verify/`, probes, and the GPU
//! cost of drawing with the bake. Skips when the scene files or a GPU with
//! ray query are missing.

mod common;

use std::fmt::Write as _;
use std::path::{Path, PathBuf};
use std::time::Instant;

use bake::view::{Camera, SceneView, Shading};
use bake::{BakeSettings, Progress, SunLight};
use common::luminance;
use glam::Vec3;

struct Case {
    name: &'static str,
    file: &'static str,
    settings: BakeSettings,
    exposure: f32,
    cameras: Vec<Camera>,
    /// Probe spheres (centre, radius).
    spheres: Vec<(Vec3, f32)>,
    /// (bright place, dark place) for the probe check.
    bright_dark: (Vec3, Vec3),
}

fn cam(eye: [f32; 3], target: [f32; 3]) -> Camera {
    Camera { eye: Vec3::from(eye), target: Vec3::from(target), fov: 60f32.to_radians() }
}

fn cases() -> Vec<Case> {
    // Afternoon sun through the living room's windows (they face +X).
    let room_sun = SunLight { direction: -Vec3::new(0.75, 0.45, 0.45).normalize(), ..Default::default() };
    vec![
        Case {
            name: "room",
            file: "shapespark-example-room/shapespark-example-room.glb",
            settings: BakeSettings::default().with_sun(room_sun, 0.3),
            exposure: 6.0 * std::f32::consts::PI,
            cameras: vec![cam([-4.0, 1.6, -5.0], [3.0, 1.0, 4.0]), cam([-2.0, 1.6, 1.0], [3.0, 0.8, -3.0]), cam([0.5, 1.6, 5.0], [0.5, 1.0, -3.0])],
            spheres: vec![
                (Vec3::new(4.6, 1.0, 4.5), 0.25),
                (Vec3::new(1.6, 0.6, -1.2), 0.25),
                (Vec3::new(0.0, 0.6, 0.3), 0.25),
                (Vec3::new(-1.8, 0.6, 1.2), 0.25),
                (Vec3::new(-2.2, 1.2, -3.5), 0.25),
            ],
            bright_dark: (Vec3::new(4.6, 1.0, 4.5), Vec3::new(-5.0, 1.0, -5.5)),
        },
        Case {
            name: "stage",
            file: "ipoly3d-concert-stage/concert.gltf",
            settings: BakeSettings::default(),
            exposure: std::f32::consts::PI,
            cameras: vec![cam([14.0, 5.0, 28.0], [14.0, 3.0, -8.0]), cam([2.0, 6.0, 8.0], [16.0, 2.0, -10.0])],
            spheres: vec![(Vec3::new(10.0, 2.5, -6.0), 0.6), (Vec3::new(14.0, 2.5, -14.0), 0.6), (Vec3::new(14.0, 1.0, 6.0), 0.6)],
            bright_dark: (Vec3::new(14.0, 1.0, 6.0), Vec3::new(14.0, 2.5, -14.0)),
        },
    ]
}

fn verify_dir() -> PathBuf {
    let d = Path::new(env!("CARGO_MANIFEST_DIR")).join("target/verify");
    std::fs::create_dir_all(&d).expect("target/verify");
    d
}

#[test]
fn room_and_stage() {
    let scenes = Path::new(env!("CARGO_MANIFEST_DIR")).join("../yugodo/scenes");
    let Some(g) = common::gpu() else { return };
    let out = verify_dir();
    let mut report = String::new();
    let _ = writeln!(report, "adapter: {} ({:?})", g.adapter_name, g.backend);
    for case in cases() {
        let path = scenes.join(case.file);
        if !path.is_file() {
            eprintln!("SKIP {}: {} missing", case.name, path.display());
            continue;
        }
        // Fresh bake, timed (load + bake).
        let start = Instant::now();
        let scene = scene::load_file(&path).expect("scene loads");
        let load_ms = start.elapsed().as_secs_f64() * 1000.0;
        let ctx = bake::GpuContext { device: &g.device, queue: &g.queue, name: g.adapter_name.clone() };
        let progress = Progress::default();
        let baked = bake::bake(&scene, &case.settings, Some(ctx), &progress).expect("bake");
        let bake_ms = start.elapsed().as_secs_f64() * 1000.0;
        assert_eq!(progress.percent(), 100);
        let s = &baked.stats;
        assert!(s.backend.starts_with("gpu"), "{}", s.backend);
        let _ = writeln!(report, "\n[{}] {}", case.name, case.file);
        let _ = writeln!(
            report,
            "bake: {bake_ms:.0} ms (load {load_ms:.0} ms) on {}; atlas {} x {} at {:.1} texels/m, {} charts, {} units from TEXCOORD_1 ({} rejected)",
            s.backend, baked.layout.width, baked.layout.height, baked.layout.texels_per_meter, baked.layout.charts, baked.layout.file_uv1_units, baked.layout.rejected_uv1_units
        );
        let _ = writeln!(
            report,
            "triangles {} (traced {}), texels {} (buried {}), probes {} ({} x {} x {}, {:.2} m), rays {:.0} M",
            s.triangles, s.traced_triangles, s.texels, s.buried_texels, s.probes, baked.probes.dims.x, baked.probes.dims.y, baked.probes.dims.z, baked.probes.spacing, s.rays as f64 / 1e6
        );
        for (stage, ms) in &s.stages {
            let _ = writeln!(report, "  {stage:10} {ms:8.0} ms");
        }
        if case.name == "room" {
            assert!(bake_ms < 60_000.0, "living room baked in {bake_ms:.0} ms (target: under a minute)");
        }

        // Cache: store, then load_or_bake must read it back unchanged.
        let cache_dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("target/bake-cache-test");
        let bytes = std::fs::read(&path).expect("scene bytes");
        let key = bake::cache::key(&bytes, &case.settings);
        bake::cache::store(&cache_dir, key, &baked).expect("store");
        let t = Instant::now();
        let cached = bake::load_or_bake(&path, &case.settings, &cache_dir, None, &Progress::default()).expect("cached");
        let cache_ms = t.elapsed().as_secs_f64() * 1000.0;
        assert_eq!(cached.stats.backend, "cache");
        assert_eq!(cached.lightmap, baked.lightmap);
        assert_eq!(cached.layout, baked.layout);
        let size = std::fs::metadata(bake::cache::path(&cache_dir, key)).map(|m| m.len()).unwrap_or(0);
        let _ = writeln!(report, "cache: {:.1} MB, load from cache {cache_ms:.0} ms (hash included)", size as f64 / 1e6);

        // Pictures.
        bake::preview::lightmap_png(&baked.lightmap, case.exposure, &out.join(format!("bake_{}_lightmap.png", case.name))).expect("lightmap png");
        let view = SceneView::new(&g.device, &g.queue, &scene, &baked);
        let samples: Vec<(Vec3, f32, bake::ProbeSample)> = case.spheres.iter().map(|&(c, r)| (c, r, baked.probes.sample(c))).collect();
        for (k, c) in case.cameras.iter().enumerate() {
            let (img, _) = view.render(*c, 1280, 720, case.exposure, Shading::Baked, &samples, case.settings.sun, 1);
            img.save(out.join(format!("bake_{}_view{k}.png", case.name))).expect("png");
            let (img, _) = view.render(*c, 1280, 720, case.exposure, Shading::LightOnly, &[], case.settings.sun, 1);
            img.save(out.join(format!("bake_{}_view{k}_light.png", case.name))).expect("png");
        }

        // GPU cost of applying the bake: the same draw with and without
        // the lightmap sample, 1920 x 1080, average of 63 passes.
        let c = case.cameras[0];
        let (_, with) = view.render(c, 1920, 1080, case.exposure, Shading::Baked, &[], case.settings.sun, 64);
        let (_, without) = view.render(c, 1920, 1080, case.exposure, Shading::Unlit, &[], case.settings.sun, 64);
        let (_, with2) = view.render(c, 1920, 1080, case.exposure, Shading::Baked, &[], case.settings.sun, 64);
        if let (Some(a), Some(b), Some(a2)) = (with, without, with2) {
            let _ = writeln!(report, "GPU, 1920 x 1080, {} triangles: with lightmap {a:.3} / {a2:.3} ms, without {b:.3} ms", view.triangles);
        }
        let t = Instant::now();
        let mut sink = 0.0;
        for i in 0..10_000 {
            sink += baked.probes.sample(case.bright_dark.0 + Vec3::splat(i as f32 * 1e-4)).ambient().x;
        }
        let _ = writeln!(report, "probe sample (CPU): {:.2} us per call ({sink:.0})", t.elapsed().as_secs_f64() * 1e6 / 10_000.0);

        // Probes: light and shade.
        let (b, d) = (baked.probes.sample(case.bright_dark.0), baked.probes.sample(case.bright_dark.1));
        let _ = writeln!(
            report,
            "probes: bright place ambient {:.4} sun {:.2}; dark place ambient {:.4} sun {:.2}",
            luminance(b.ambient()),
            b.sun_visibility,
            luminance(d.ambient()),
            d.sun_visibility
        );
        for (c, _, s) in &samples {
            let _ = writeln!(report, "  sphere at {c}: ambient {:.4}, sun visibility {:.2}", luminance(s.ambient()), s.sun_visibility);
        }
        assert!(luminance(b.ambient()) > 2.0 * luminance(d.ambient()), "{}: the dark place must be darker", case.name);
        assert!(b.sun_visibility > d.sun_visibility);
        let errors = g.take_errors();
        assert!(errors.is_empty(), "{errors:?}");
    }
    std::fs::write(out.join("bake_timings.txt"), &report).expect("report");
    eprintln!("{report}");
}
