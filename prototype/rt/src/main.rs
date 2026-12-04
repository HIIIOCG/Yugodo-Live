use std::process::ExitCode;

use rt::gpu::Backend;

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    match args.first().map(String::as_str) {
        Some("probe") | None => {
            for backend in Backend::for_this_os() {
                match rt::probe::probe(*backend) {
                    Ok(r) => {
                        println!("{:?}: {} ({})", r.backend, r.adapter, r.driver);
                        if let Some(c) = &r.dx12_compiler {
                            println!("  shader compiler: {c}");
                        }
                        println!("  ray query offered: {}", r.ray_query_offered);
                        match &r.smoke_test {
                            Ok((hit, miss)) => {
                                println!("  smoke test: ok (hit t = {hit}, miss = {miss})")
                            }
                            Err(e) => println!("  smoke test: {e}"),
                        }
                    }
                    Err(e) => println!("{backend:?}: {e}"),
                }
            }
            ExitCode::SUCCESS
        }
        Some("info") => {
            let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR"));
            let room =
                root.join("../yugodo/scenes/shapespark-example-room/shapespark-example-room.glb");
            let character =
                root.join("../yugodo/models/vroid-hairsample-female/HairSample_Female.vrm");
            let room_scene = scene::load_file(&room).expect("room");
            println!(
                "room bounds {:?} {:?}",
                room_scene.bounds_min, room_scene.bounds_max
            );
            for c in &room_scene.cameras {
                println!("camera {} {:?}", c.name, c.world.w_axis);
            }
            for l in &room_scene.lights {
                println!(
                    "light {} {:?} {:?} {}",
                    l.name, l.kind, l.world.w_axis, l.intensity
                );
            }
            let setup = rt::world::load_setup(&room, &character).expect("setup");
            let w = &setup.world;
            println!(
                "triangles {} vertices {} draws {} materials {} images {}",
                w.triangles(),
                w.positions.len(),
                w.draws.len(),
                w.materials.len(),
                w.images.len()
            );
            println!("character bounds {:?}", w.part_bounds(1));
            println!("eye {:?} target {:?}", setup.eye, setup.target);
            for warning in w.warnings.iter().take(10) {
                println!("warning {warning}");
            }
            ExitCode::SUCCESS
        }
        Some("render") => {
            let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR"));
            let mut options = rt::bench::BenchOptions::defaults(root);
            let mut rest = args[1..].iter();
            while let Some(arg) = rest.next() {
                match arg.as_str() {
                    "--force-fallback" => options.force_fallback = true,
                    "--backend" => match rest.next().and_then(|b| Backend::parse(b)) {
                        Some(b) => options.backends = vec![b],
                        None => {
                            eprintln!("--backend needs dx12, vulkan or metal");
                            return ExitCode::from(2);
                        }
                    },
                    "--size" => match rest.next().map(String::as_str) {
                        Some("1080") => options.sizes = vec![(1920, 1080)],
                        Some("4k") | Some("2160") => options.sizes = vec![(3840, 2160)],
                        _ => {
                            eprintln!("--size needs 1080 or 4k");
                            return ExitCode::from(2);
                        }
                    },
                    other => {
                        eprintln!("unknown argument {other}");
                        return ExitCode::from(2);
                    }
                }
            }
            match rt::bench::run(&options) {
                Ok((results, log)) => {
                    let table = rt::bench::table(&results);
                    println!("{log}\n{table}");
                    let file = if options.force_fallback {
                        "timings_forced_fallback.txt"
                    } else {
                        "timings.txt"
                    };
                    let _ = std::fs::write(options.out.join(file), format!("{log}\n{table}"));
                    ExitCode::SUCCESS
                }
                Err(e) => {
                    eprintln!("error: {e}");
                    ExitCode::FAILURE
                }
            }
        }
        Some(other) => {
            eprintln!("unknown command {other}");
            ExitCode::from(2)
        }
    }
}
