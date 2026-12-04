//! Bakes of small generated scenes: light where it should be, CPU and GPU
//! agree, UV layout, cache, background job.

mod common;

use std::collections::HashMap;

use bake::{Backend, BakeJob, Progress};
use common::*;
use glam::{Vec2, Vec3};

fn cpu_bake(bytes: &[u8]) -> (scene::Scene, bake::Baked) {
    let scene = load(bytes);
    let mut s = quick();
    s.backend = Backend::Cpu;
    let baked = bake::bake(&scene, &s, None, &Progress::default()).expect("cpu bake");
    (scene, baked)
}

#[test]
fn shade_under_a_roof_and_sun_in_the_open() {
    let (scene, baked) = cpu_bake(&shelter());
    let up = Vec3::Y;
    let under = baked
        .light_at(&scene, Vec3::new(0.0, 0.0, 0.0), up)
        .expect("ground under the roof");
    let open = baked
        .light_at(&scene, Vec3::new(-7.0, 0.0, -7.0), up)
        .expect("open ground");
    let roof_top = baked
        .light_at(&scene, Vec3::new(0.0, 2.2, 0.0), up)
        .expect("roof");
    eprintln!("under {under} open {open} roof {roof_top}");
    // Open ground: sun cos(16 deg) / pi plus sky (0.3 / pi) plus a little bounce.
    let expect_open = (Vec3::new(0.3, 1.0, 0.2).normalize().y + 0.3) / std::f32::consts::PI;
    assert!(
        (open.x - expect_open).abs() < 0.15 * expect_open,
        "open ground {open} vs about {expect_open}"
    );
    assert!(
        luminance(under) < 0.35 * luminance(open),
        "shade {under} vs open {open}"
    );
    assert!(luminance(roof_top) > 0.8 * luminance(open));
    for t in &baked.lightmap.texels {
        for c in &t[..3] {
            assert!(bake::bake::half_to_f32(*c).is_finite());
        }
    }
}

#[test]
fn probes_see_the_shade() {
    let (_, baked) = cpu_bake(&shelter());
    let under = baked.probes.sample(Vec3::new(0.0, 1.0, 0.0));
    let open = baked.probes.sample(Vec3::new(-7.0, 1.0, -7.0));
    eprintln!(
        "sun visibility under {} open {}; ambient under {} open {}; up under {} open {}; down under {} open {}",
        under.sun_visibility,
        open.sun_visibility,
        under.ambient(),
        open.ambient(),
        under.irradiance(Vec3::Y),
        open.irradiance(Vec3::Y),
        under.irradiance(Vec3::NEG_Y),
        open.irradiance(Vec3::NEG_Y)
    );
    assert!(
        under.sun_visibility < 0.2,
        "under the roof the sun is hidden"
    );
    assert!(open.sun_visibility > 0.9);
    // The roof hides most of the sky (its underside only returns a little
    // ground light), and the shaded ground below sends up less bounce.
    assert!(luminance(under.irradiance(Vec3::Y)) < 0.8 * luminance(open.irradiance(Vec3::Y)));
    assert!(
        luminance(under.irradiance(Vec3::NEG_Y)) < 0.5 * luminance(open.irradiance(Vec3::NEG_Y))
    );
    assert!(luminance(under.ambient()) < 0.75 * luminance(open.ambient()));
}

#[test]
fn ground_under_the_cube_is_buried() {
    let (_, baked) = cpu_bake(&shelter());
    // The cube covers 1 m^2 of ground: about 64 texels at 8 texels/m.
    assert!(
        baked.stats.buried_texels >= 30,
        "buried {}",
        baked.stats.buried_texels
    );
}

/// Texel centres covered by triangles of two different charts.
fn chart_conflicts(scene: &scene::Scene, layout: &bake::LightmapLayout) -> usize {
    let (w, h) = (layout.width as f32, layout.height as f32);
    let mut owner: HashMap<(u32, u32), (usize, usize)> = HashMap::new();
    let mut conflicts = 0;
    let _ = scene;
    for (ui, unit) in layout.units.iter().enumerate() {
        for tri in unit.indices.iter().flat_map(|i| i.as_chunks::<3>().0) {
            let chart = unit.chart_starts.partition_point(|&s| s <= tri[0]) - 1;
            let p: Vec<Vec2> = tri
                .iter()
                .map(|&i| Vec2::from(unit.uv[i as usize]) * Vec2::new(w, h))
                .collect();
            let area = (p[1] - p[0]).perp_dot(p[2] - p[0]);
            if area.abs() < 1e-9 {
                continue;
            }
            let (lo, hi) = (p[0].min(p[1]).min(p[2]), p[0].max(p[1]).max(p[2]));
            for y in (lo.y - 0.5).ceil() as i64..=(hi.y - 0.5).floor() as i64 {
                for x in (lo.x - 0.5).ceil() as i64..=(hi.x - 0.5).floor() as i64 {
                    let c = Vec2::new(x as f32 + 0.5, y as f32 + 0.5);
                    let e = |a: Vec2, b: Vec2| (b - a).perp_dot(c - a) * area.signum();
                    if e(p[0], p[1]) > 1e-3 && e(p[1], p[2]) > 1e-3 && e(p[2], p[0]) > 1e-3 {
                        let o = owner.entry((x as u32, y as u32)).or_insert((ui, chart));
                        if *o != (ui, chart) {
                            conflicts += 1;
                        }
                    }
                }
            }
        }
    }
    conflicts
}

#[test]
fn layout_uses_valid_uv1_and_never_overlaps() {
    let scene = load(&shelter());
    let layout = bake::layout::build(&scene, &quick()).expect("layout");
    // The ground quad has a clean TEXCOORD_1; the cuboids have none.
    assert_eq!(layout.file_uv1_units, 1);
    assert_eq!(layout.rejected_uv1_units, 0);
    assert_eq!(chart_conflicts(&scene, &layout), 0);
    for u in &layout.units {
        assert!(
            u.uv.iter()
                .all(|p| (0.0..=1.0).contains(&p[0]) && (0.0..=1.0).contains(&p[1]))
        );
    }
}

#[test]
fn overlapping_uv1_is_replaced_by_an_unwrap() {
    let mut m = cuboid(Vec3::ZERO, Vec3::ONE, [0.5, 0.5, 0.5, 1.0]);
    // Every face mapped onto the same square: unusable as a lightmap.
    m.uv1 = Some(
        (0..m.positions.len())
            .map(|i| [[0.0, 0.0], [1.0, 0.0], [1.0, 1.0], [0.0, 1.0]][i % 4])
            .collect(),
    );
    let scene = load(&gltf(&[m]));
    let layout = bake::layout::build(&scene, &quick()).expect("layout");
    assert_eq!(layout.file_uv1_units, 0);
    assert_eq!(layout.rejected_uv1_units, 1);
    assert_eq!(layout.units[0].charts, 6, "one chart per cube face");
    assert_eq!(chart_conflicts(&scene, &layout), 0);
}

#[test]
fn gpu_matches_cpu() {
    let Some(g) = gpu() else { return };
    let bytes = shelter();
    let (scene, cpu) = cpu_bake(&bytes);
    let mut s = quick();
    s.backend = Backend::Gpu;
    let ctx = bake::GpuContext {
        device: &g.device,
        queue: &g.queue,
        name: g.adapter_name.clone(),
    };
    let gpu = bake::bake(&scene, &s, Some(ctx), &Progress::default()).expect("gpu bake");
    assert!(gpu.stats.backend.starts_with("gpu"));
    assert_eq!(gpu.layout, cpu.layout, "same layout");
    for p in [
        Vec3::new(0.0, 0.0, 0.0),
        Vec3::new(-7.0, 0.0, -7.0),
        Vec3::new(0.0, 2.2, 0.0),
        Vec3::new(6.0, 0.0, 4.5),
    ] {
        let a = cpu.light_at(&scene, p, Vec3::Y).expect("cpu");
        let b = gpu.light_at(&scene, p, Vec3::Y).expect("gpu");
        eprintln!("{p}: cpu {a} gpu {b}");
        assert!(
            (luminance(a) - luminance(b)).abs() <= 0.1 * luminance(a).max(luminance(b)) + 0.003,
            "{p}: cpu {a} gpu {b}"
        );
    }
    let (pa, pb) = (
        cpu.probes.sample(Vec3::new(0.0, 1.0, 0.0)),
        gpu.probes.sample(Vec3::new(0.0, 1.0, 0.0)),
    );
    assert!(
        (pa.ambient().x - pb.ambient().x).abs() < 0.1 * pa.ambient().x.max(pb.ambient().x) + 0.003,
        "probe cpu {:?} gpu {:?}",
        pa.ambient(),
        pb.ambient()
    );
    assert!((pa.sun_visibility - pb.sun_visibility).abs() < 0.1);
}

#[test]
fn cache_round_trip_and_keys() {
    let (_, baked) = cpu_bake(&shelter());
    let key = bake::cache::key(&shelter(), &quick());
    let bytes = bake::cache::encode(key, &baked);
    let back = bake::cache::decode(&bytes, key).expect("decodes");
    assert_eq!(back.layout, baked.layout);
    assert_eq!(back.lightmap, baked.lightmap);
    assert_eq!(back.probes, baked.probes);
    assert!(bake::cache::decode(&bytes, key ^ 1).is_none(), "other key");
    assert!(
        bake::cache::decode(&bytes[..bytes.len() - 3], key).is_none(),
        "truncated"
    );
    // The key follows the scene bytes and every light setting, not the backend.
    let mut other = quick();
    other.sun = other.sun.map(|mut s| {
        s.illuminance *= 1.01;
        s
    });
    assert_ne!(bake::cache::key(&shelter(), &other), key);
    let mut cpu_only = quick();
    cpu_only.backend = Backend::Cpu;
    assert_eq!(bake::cache::key(&shelter(), &cpu_only), key);
    let mut changed = shelter();
    changed.push(b' ');
    assert_ne!(bake::cache::key(&changed, &quick()), key);
}

#[test]
fn background_job_reports_progress_and_then_uses_the_cache() {
    let dir = std::env::temp_dir().join(format!("bake-test-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    let file = dir.join("shelter.gltf");
    std::fs::create_dir_all(&dir).expect("temp dir");
    std::fs::write(&file, shelter()).expect("write scene");
    let mut s = quick();
    s.backend = Backend::Cpu;
    let mut job = BakeJob::start(
        file.clone(),
        s.clone(),
        dir.join("cache"),
        bake::Device::None,
    );
    let mut seen = vec![];
    let result = loop {
        seen.push(job.progress().percent());
        if let Some(r) = job.try_take() {
            break r;
        }
        std::thread::sleep(std::time::Duration::from_millis(5));
    };
    let first = result.expect("bake");
    assert!(
        seen.windows(2).all(|w| w[0] <= w[1]),
        "progress never goes back: {seen:?}"
    );
    assert_eq!(job.progress().percent(), 100);
    assert!(first.stats.backend.starts_with("cpu"));
    // Same file, same settings: from the cache.
    let again = BakeJob::start(
        file.clone(),
        s.clone(),
        dir.join("cache"),
        bake::Device::None,
    )
    .wait()
    .expect("cached");
    assert_eq!(again.stats.backend, "cache");
    assert_eq!(again.lightmap, first.lightmap);
    // A different light: baked again.
    let mut brighter = s.clone();
    brighter.sun = brighter.sun.map(|mut x| {
        x.illuminance = 2.0;
        x
    });
    let third = BakeJob::start(file, brighter, dir.join("cache"), bake::Device::None)
        .wait()
        .expect("rebake");
    assert!(third.stats.backend.starts_with("cpu"));
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn emissive_surfaces_light_their_surroundings() {
    let mut panel = quad(
        Vec3::new(0.0, 1.0, 0.0),
        1.0,
        Vec3::NEG_Y,
        [1.0, 1.0, 1.0, 1.0],
    );
    panel.emissive = [5.0, 5.0, 5.0];
    let floor = quad(Vec3::ZERO, 6.0, Vec3::Y, [0.5, 0.5, 0.5, 1.0]);
    let scene = load(&gltf(&[floor, panel]));
    let mut s = quick();
    s.backend = Backend::Cpu;
    s.sun = None;
    s.sky = None;
    let lit = bake::bake(&scene, &s, None, &Progress::default()).expect("bake");
    s.emissive_lights = false;
    let dark = bake::bake(&scene, &s, None, &Progress::default()).expect("bake");
    let a = lit.light_at(&scene, Vec3::ZERO, Vec3::Y).expect("floor");
    let b = dark.light_at(&scene, Vec3::ZERO, Vec3::Y).expect("floor");
    eprintln!("emissive on {a}, off {b}");
    // A 1 m square of radiance 5, 1 m above: form factor 0.24, irradiance
    // pi * 5 * 0.24, so irradiance / pi = 1.2.
    assert!(a.x > 0.6 && a.x < 1.4, "{a}");
    assert!(b.x < 1e-3, "{b}");
}

/// White furnace: a closed 4 m box, every inside face albedo `rho` and
/// emitting radiance 1, no sun or sky. After P gather passes a wall's light
/// (irradiance / pi) is (1 - rho^P) / (1 - rho), and a probe inside sees
/// emission plus albedo x that: (1 - rho^(P+1)) / (1 - rho). The bounces
/// keep their energy: measured 3-6 % low (texels at the box's edges, f16).
#[test]
fn closed_box_keeps_the_energy_of_every_bounce() {
    let rho = 0.6f32;
    let c = [rho, rho, rho, 1.0];
    let mut faces = vec![
        quad(Vec3::new(0.0, 0.0, 0.0), 4.0, Vec3::Y, c),
        quad(Vec3::new(0.0, 4.0, 0.0), 4.0, Vec3::NEG_Y, c),
        quad(Vec3::new(-2.0, 2.0, 0.0), 4.0, Vec3::X, c),
        quad(Vec3::new(2.0, 2.0, 0.0), 4.0, Vec3::NEG_X, c),
        quad(Vec3::new(0.0, 2.0, -2.0), 4.0, Vec3::Z, c),
        quad(Vec3::new(0.0, 2.0, 2.0), 4.0, Vec3::NEG_Z, c),
    ];
    for f in &mut faces {
        f.emissive = [1.0; 3];
        f.uv1 = None;
    }
    let scene = load(&gltf(&faces));
    let mut s = quick();
    s.sun = None;
    s.sky = None;
    s.samples = 256;
    s.texels_per_meter = 4.0;
    let g = gpu();
    for bounces in [3u32, 6] {
        s.bounces = bounces;
        let region = bake::ProbeRegion {
            lo: Vec3::new(-1.0, 1.0, -1.0),
            hi: Vec3::new(1.0, 3.0, 1.0),
            spacing: 1.0,
            max_probes: 64,
            rays: 2048,
            depth: 4.0,
        };
        let ctx = g.as_ref().map(|g| bake::GpuContext {
            device: &g.device,
            queue: &g.queue,
            name: g.adapter_name.clone(),
        });
        if ctx.is_none() {
            s.backend = Backend::Cpu;
        }
        let (baked, grids) =
            bake::bake_regions(&scene, &s, ctx, &Progress::default(), &[region]).expect("bake");
        let wall = baked
            .light_at(&scene, Vec3::new(0.0, 0.0, 0.3), Vec3::Y)
            .expect("floor")
            .x;
        let probe = grids[0]
            .sample(Vec3::new(0.0, 2.0, 0.0))
            .irradiance(Vec3::Y)
            .x
            / std::f32::consts::PI;
        let want_wall = (1.0 - rho.powi(bounces as i32)) / (1.0 - rho);
        let want_probe = (1.0 - rho.powi(bounces as i32 + 1)) / (1.0 - rho);
        eprintln!(
            "{bounces} bounces: floor {wall:.3} (exact {want_wall:.3}), probe {probe:.3} (exact {want_probe:.3}), infinite {:.3}",
            1.0 / (1.0 - rho)
        );
        assert!(
            (wall / want_wall - 1.0).abs() < 0.08,
            "floor {wall} vs {want_wall}"
        );
        assert!(
            (probe / want_probe - 1.0).abs() < 0.08,
            "probe {probe} vs {want_probe}"
        );
    }
}

/// The probes' octahedral visibility maps see a thin slab: a probe 4 cm
/// above an 8 cm ceiling slab, looking down at a point 4 cm under it, finds
/// the slab first (its Chebyshev weight for that point is about 0), while
/// sideways its rays go far. The leak test of the GI volume.
#[test]
fn visibility_map_sees_a_thin_slab() {
    let grey = [0.5, 0.5, 0.5, 1.0];
    let scene = load(&gltf(&[
        cuboid(Vec3::new(-3.0, 2.92, -3.0), Vec3::new(3.0, 3.0, 3.0), grey),
        quad(Vec3::ZERO, 6.0, Vec3::Y, grey),
    ]));
    let mut s = quick();
    s.backend = Backend::Cpu;
    let region = bake::ProbeRegion {
        lo: Vec3::new(0.0, 3.04, 0.0),
        hi: Vec3::new(0.0, 3.04, 0.0),
        spacing: 0.15,
        max_probes: 8,
        rays: 1024,
        depth: 0.6,
    };
    let (_, grids) =
        bake::bake_regions(&scene, &s, None, &Progress::default(), &[region]).expect("bake");
    let g = &grids[0];
    let probe = g.position(0);
    assert!((probe.y - 3.04).abs() < 1e-3, "{probe}");
    let depth = &g.depth[0];
    let at = |d: Vec3| depth[bake::probes::oct_texel(d.normalize())];
    // Below: the slab top 4 cm away.
    let below = Vec3::new(0.05, 2.88, 0.0) - probe;
    let [mean, square] = at(below);
    let dist = below.length();
    let variance = (square - mean * mean).abs().max(0.0004 * 0.15 * 0.15);
    let cheb = variance / (variance + (dist - mean).powi(2));
    eprintln!(
        "down: mean {mean:.3} m, distance {dist:.3} m, Chebyshev {cheb:.4}; up: {:?}",
        at(Vec3::Y)
    );
    assert!(mean < 0.08, "the slab is 4 cm below: {mean}");
    assert!(cheb.powi(3) < 0.01, "no light through the slab: {cheb}");
    assert!(at(Vec3::Y)[0] > 0.5, "open sky above");
}

#[test]
fn rewritten_scene_carries_lightmap_uvs() {
    let (scene, baked) = cpu_bake(&shelter());
    let triangles: usize = scene.draws.iter().map(|d| d.indices.len() / 3).sum();
    let draws = scene.draws.len();
    let probe = Vec3::new(-7.0, 0.0, -7.0);
    let before = baked.light_at(&scene, probe, Vec3::Y).expect("light");
    let (rewritten, report) = bake::apply::with_lightmap_uv(scene, &baked.layout);
    assert_eq!(report.streams, baked.layout.units.len());
    assert_eq!(report.untouched_draws, 0);
    assert_eq!(rewritten.draws.len(), draws);
    assert_eq!(
        rewritten
            .draws
            .iter()
            .map(|d| d.indices.len() / 3)
            .sum::<usize>(),
        triangles
    );
    // Every vertex's TEXCOORD_1 is its lightmap coordinate: looking the
    // light up through the rewritten scene gives the same value.
    for (u, unit) in baked.layout.units.iter().enumerate() {
        assert_eq!(rewritten.streams[u].uv1.as_ref(), Some(&unit.uv));
    }
    let mut found = None;
    for d in &rewritten.draws {
        let st = &rewritten.streams[d.stream];
        for t in d.indices.as_chunks::<3>().0 {
            let p: Vec<Vec3> = t
                .iter()
                .map(|&i| Vec3::from(st.vertices[i as usize].position))
                .collect();
            let n = (p[1] - p[0]).cross(p[2] - p[0]);
            if n.normalize().y < 0.99 || (probe.y - p[0].y).abs() > 1e-3 {
                continue;
            }
            let area = |a: Vec3, b: Vec3, c: Vec3| (b - a).cross(c - a).y;
            let w = [
                area(p[1], p[2], probe) / n.y,
                area(p[2], p[0], probe) / n.y,
                area(p[0], p[1], probe) / n.y,
            ];
            if w.iter().all(|x| *x >= 0.0) {
                let uv1 = st.uv1.as_ref().expect("uv1");
                let uv: Vec2 = (0..3).map(|k| Vec2::from(uv1[t[k] as usize]) * w[k]).sum();
                found = Some(baked.lightmap.sample(uv.x, uv.y));
            }
        }
    }
    let after = found.expect("ground triangle under the probe point");
    assert!((after - before).length() < 1e-4, "{before} vs {after}");
}
