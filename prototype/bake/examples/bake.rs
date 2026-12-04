//! Bakes one scene file and prints what it took.
//!
//! cargo run --release --example bake -- <scene.glb|gltf> [--cpu] [--draft] [--no-cache] [--out DIR]

use std::path::PathBuf;
use std::time::Instant;

use bake::{BakeSettings, Backend, Progress};

fn main() -> Result<(), String> {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let path = PathBuf::from(args.first().ok_or("usage: bake <scene> [--cpu] [--draft] [--no-cache] [--out DIR]")?);
    let flag = |f: &str| args.iter().any(|a| a == f);
    let out = args.iter().position(|a| a == "--out").and_then(|i| args.get(i + 1)).map(PathBuf::from).unwrap_or_else(|| PathBuf::from("target/verify"));
    let mut settings = BakeSettings::default();
    // --sun x,y,z: direction towards the sun.
    if let Some(v) = args.iter().position(|a| a == "--sun").and_then(|i| args.get(i + 1)) {
        let c: Vec<f32> = v.split(',').filter_map(|x| x.parse().ok()).collect();
        if c.len() == 3 {
            let sun = bake::SunLight { direction: -glam::Vec3::new(c[0], c[1], c[2]).normalize(), ..Default::default() };
            settings = settings.with_sun(sun, 0.3);
        }
    }
    if let Some(v) = args.iter().position(|a| a == "--density").and_then(|i| args.get(i + 1)).and_then(|v| v.parse().ok()) {
        settings.texels_per_meter = v;
    }
    if let Some(v) = args.iter().position(|a| a == "--samples").and_then(|i| args.get(i + 1)).and_then(|v| v.parse().ok()) {
        settings.samples = v;
    }
    if flag("--draft") {
        settings = settings.draft();
    }
    if flag("--cpu") {
        settings.backend = Backend::Cpu;
    }
    let gpu = if settings.backend == Backend::Cpu { None } else { bake::open_ray_query_device() };
    let ctx = gpu.as_ref().map(|g| bake::GpuContext { device: &g.device, queue: &g.queue, name: format!("{} {:?}", g.adapter_name, g.backend) });
    let progress = Progress::default();
    let start = Instant::now();
    let baked = if flag("--no-cache") {
        let scene = scene::load_file(&path)?;
        println!("load {:.0} ms", start.elapsed().as_secs_f64() * 1000.0);
        bake::bake(&scene, &settings, ctx, &progress)?
    } else {
        bake::load_or_bake(&path, &settings, &PathBuf::from("target/bake-cache"), ctx, &progress)?
    };
    let s = &baked.stats;
    println!("backend {}  total {:.0} ms (wall {:.0} ms)", s.backend, s.total_ms, start.elapsed().as_secs_f64() * 1000.0);
    println!(
        "atlas {} x {} at {:.1} texels/m, {} charts, {} units from TEXCOORD_1 ({} rejected)",
        baked.layout.width, baked.layout.height, baked.layout.texels_per_meter, baked.layout.charts, baked.layout.file_uv1_units, baked.layout.rejected_uv1_units
    );
    println!("triangles {} (traced {}), texels {}, buried {}, probes {} ({:?} at {:.2} m), rays {:.1} M", s.triangles, s.traced_triangles, s.texels, s.buried_texels, s.probes, baked.probes.dims, baked.probes.spacing, s.rays as f64 / 1e6);
    for (name, ms) in &s.stages {
        println!("  {name:10} {ms:8.0} ms");
    }
    let stem = path.file_stem().and_then(|s| s.to_str()).unwrap_or("scene");
    let exposure = std::f32::consts::PI / settings.sun.map(|s| s.illuminance).unwrap_or(1.0);
    let exposure = args.iter().position(|a| a == "--exposure").and_then(|i| args.get(i + 1)).and_then(|v| v.parse::<f32>().ok()).map(|e| e * exposure).unwrap_or(exposure);
    bake::preview::lightmap_png(&baked.lightmap, exposure, &out.join(format!("{stem}_lightmap.png")))?;
    // --cam ex,ey,ez,tx,ty,tz (repeatable): render views with the bake applied.
    let cams: Vec<Vec<f32>> = args
        .windows(2)
        .filter(|w| w[0] == "--cam")
        .map(|w| w[1].split(',').filter_map(|v| v.parse().ok()).collect())
        .filter(|v: &Vec<f32>| v.len() == 6)
        .collect();
    if !cams.is_empty() {
        let g = gpu.as_ref().ok_or("views need a GPU")?;
        let scene = scene::load_file(&path)?;
        let view = bake::view::SceneView::new(&g.device, &g.queue, &scene, &baked);
        for (k, c) in cams.iter().enumerate() {
            let camera = bake::view::Camera { eye: glam::Vec3::new(c[0], c[1], c[2]), target: glam::Vec3::new(c[3], c[4], c[5]), fov: 60f32.to_radians() };
            let (img, ms) = view.render(camera, 1280, 720, exposure, bake::view::Shading::Baked, &[], settings.sun, 1);
            let file = out.join(format!("{stem}_view{k}.png"));
            img.save(&file).map_err(|e| e.to_string())?;
            println!("{} ({:?} ms)", file.display(), ms);
        }
    }
    Ok(())
}
