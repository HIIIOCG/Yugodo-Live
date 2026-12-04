//! `cargo run --release --example report -- <scene.glb|scene.gltf> ...`

fn main() {
    let paths: Vec<String> = std::env::args().skip(1).collect();
    if paths.is_empty() {
        eprintln!("usage: report <scene.glb|.gltf> ...");
        std::process::exit(2);
    }
    for p in paths {
        let t0 = std::time::Instant::now();
        match scene::load_file(std::path::Path::new(&p)) {
            Err(e) => println!("{p}: error: {e}"),
            Ok(s) => {
                let r = &s.report;
                println!("== {p}  ({:.0} ms)", t0.elapsed().as_secs_f64() * 1000.0);
                println!("  container {}  nodes {}  draws {}  vertices {}  triangles {}  hidden {} nodes / {} triangles", r.container, r.nodes, r.draws, r.vertices, r.triangles, r.hidden_nodes, r.hidden_triangles);
                println!("  materials {} (blend {}, mask {}, double-sided {}, unlit {})", r.materials, r.blend_materials, r.mask_materials, r.double_sided_materials, r.unlit_materials);
                println!("  images {} {:?}  {} bytes  largest {:?}  non-power-of-two {}  mime mismatches {:?}", r.images, r.image_formats, r.image_bytes, r.largest_image, r.non_power_of_two_images, r.mime_mismatches);
                println!("  bounds min {:?} max {:?}", s.bounds_min.to_array(), s.bounds_max.to_array());
                println!("  cameras {}  lights {}  markers {}", r.cameras, r.lights, r.markers);
                for l in &s.lights {
                    println!("    light {:?} {:?} color {:?} intensity {}", l.source, l.kind, l.color, l.intensity);
                }
                println!("  material fields used {:?}", r.used_fields);
                println!("  vertex data used {:?}", r.attributes);
                println!("  extensions used {:?}", s.extensions_used);
                println!("  unsupported extensions {:?}", r.unsupported_extensions);
                println!("  ignored Hubs components {:?}", r.ignored_hubs_components);
                for (id, detail) in r.viewer_gaps() {
                    println!("  viewer gap: {id}: {detail}");
                }
                for w in &s.warnings {
                    println!("  warning: {w}");
                }
            }
        }
    }
}
