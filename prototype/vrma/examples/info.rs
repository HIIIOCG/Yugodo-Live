//! Print what a .vrma contains: `cargo run --example info -- <file.vrma>`

fn main() {
    let Some(path) = std::env::args().nth(1) else {
        eprintln!("usage: info <file.vrma>");
        std::process::exit(2);
    };
    let data = std::fs::read(&path).unwrap_or_else(|e| {
        eprintln!("cannot read {path}: {e}");
        std::process::exit(1);
    });
    let clip = match vrma::Clip::load(&data) {
        Ok(c) => c,
        Err(e) => {
            eprintln!("error: {e}");
            std::process::exit(1);
        }
    };
    let i = clip.info();
    println!("file: {path}");
    println!("specVersion: {:?}", i.spec_version);
    println!("generator: {:?}", i.generator);
    println!("duration: {:.4} s", i.duration);
    println!("key times: {}", i.key_times);
    println!("estimated fps: {:?}", i.estimated_fps);
    println!("interpolation: {:?}", i.interpolations);
    println!("bones ({}): {}", i.bones.len(), i.bones.iter().map(|b| b.name()).collect::<Vec<_>>().join(", "));
    println!(
        "animated bones ({}): {}",
        i.animated_bones.len(),
        i.animated_bones.iter().map(|b| b.name()).collect::<Vec<_>>().join(", ")
    );
    println!(
        "expressions: {}",
        i.expressions.iter().map(|e| format!("{}{}", e.name, if e.preset { "" } else { " (custom)" })).collect::<Vec<_>>().join(", ")
    );
    println!("hips translation: {}", i.has_hips_translation);
    println!("lookAt: {}", i.has_look_at);
    println!("rest hips position (m): {:?}", i.rest_hips_position);
    let first = clip.sample(0.0, vrma::Wrap::Clamp);
    let last = clip.sample(clip.duration(), vrma::Wrap::Clamp);
    let seam = first
        .bones
        .keys()
        .map(|b| vrma::math::angle_between(first.bones[b], last.bones[b]))
        .fold(0.0f32, f32::max);
    println!("loop seam (largest bone angle first vs last frame): {:.3} deg", seam.to_degrees());
    for w in &i.warnings {
        println!("warning: {w}");
    }
}
