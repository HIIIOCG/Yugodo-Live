//! Check the crowd's per-person recolours on every bundled model: renders a
//! row of four recoloured people and the same row unrecoloured, saves both
//! PNGs and prints how much of each figure is near black.
//! `cargo run --release --example crowd_tint_preview -- <output folder>`
use yugodo::camera::View;
use yugodo::render::crowd::{Crowd, Submission};
use yugodo::light::Lighting;
use yugodo::render::Gpu;

fn main() {
    let out = std::path::PathBuf::from(std::env::args().nth(1).unwrap_or_else(|| "target/crowd-tint".into()));
    std::fs::create_dir_all(&out).expect("output folder");
    let mut gpu = Gpu::new().expect("gpu");
    let dir = std::path::Path::new("models");
    let background = [120u8, 160, 200];
    for name in yugodo::server::scan_models(dir) {
        if name.starts_with("private/") {
            continue;
        }
        let Ok(model) = yugodo::model::load_file(&dir.join(&name)) else { continue };
        let tinted = match Crowd::lineup(&mut gpu, &model, 4) {
            Ok(c) => c,
            Err(e) => {
                println!("{name}: skipped ({e})");
                continue;
            }
        };
        let plain = Crowd::new(&mut gpu, &model, 4, 4.0 * 0.6, Submission::Instanced, 1, false).expect("plain");
        let mut line = format!("{name}:");
        for (label, mut crowd) in [("tinted", tinted), ("plain", plain)] {
            crowd.update(&gpu, 0.0);
            let models: Vec<_> = crowd.models().collect();
            let frame = gpu
                .render_scene(&models, &crowd.subject, &View::default(), &Lighting::default(), 1600, 900, background, 4, &fx::Settings::default())
                .expect("render");
            let (mut figure, mut black) = (0usize, 0usize);
            for p in frame.rgb.chunks_exact(3) {
                if p.iter().zip(background).all(|(a, b)| a.abs_diff(b) <= 3) {
                    continue;
                }
                figure += 1;
                if p.iter().all(|&c| c < 14) {
                    black += 1;
                }
            }
            let file = out.join(format!("{}-{label}.png", name.replace(['/', '\\', '.'], "_")));
            std::fs::write(&file, yugodo::render::encode_png(&frame).expect("png")).expect("write");
            line += &format!(" {label} near-black {:.2}% of {figure} px;", 100.0 * black as f64 / figure.max(1) as f64);
        }
        println!("{line}");
    }
}
