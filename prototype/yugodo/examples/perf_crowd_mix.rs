//! Temporary (CrowdMix agent): crowd update time, one model against a mix
//! of models with per-person colours (`cargo run --release --example perf_crowd_mix`).
use glam::Vec3;
use std::time::Instant;
use yugodo::render::Gpu;
use yugodo::render::crowd::{Crowd, Share};

fn main() {
    let mut gpu = Gpu::new().expect("gpu");
    let load = |p: &str| yugodo::model::load_file(std::path::Path::new(p)).expect("model");
    let shapell = load("models/shapell-vrm1/shapell.vrm");
    let vroid = load("models/vroid-hairsample-female/HairSample_Female.vrm");
    let banana = load("models/cool-banana/24_CoolBanana.vrm");
    let threads: usize = std::thread::available_parallelism().map_or(4, |n| n.get().saturating_sub(1).max(1));
    let subject = yugodo::camera::Subject { min: Vec3::new(-0.4, 0.0, 0.3), max: Vec3::new(0.3, 1.6, 0.9), head: None, eyes: None };
    let cam = yugodo::camera::camera(&subject, &yugodo::camera::View::default(), 1420, 1340).expect("camera");
    let view = Some((cam.eye, cam.view_proj));
    let single = vec![(&shapell, "shapell".to_string(), Share::Weight(1.0))];
    let mix = vec![
        (&vroid, "vroid".to_string(), Share::Weight(1.0)),
        (&shapell, "shapell".to_string(), Share::Weight(1.0)),
        (&banana, "banana".to_string(), Share::Exactly(2)),
    ];
    for (label, models) in [("single", &single), ("mix", &mix), ("single", &single), ("mix", &mix)] {
        let started = Instant::now();
        let mut crowd = Crowd::mixed(&mut gpu, models, 600, threads, true, true, (1.5, 30.0, 15.0)).expect("crowd");
        let build_ms = started.elapsed().as_secs_f64() * 1000.0;
        crowd.set_view(view);
        let mut t = 0.0f32;
        for _ in 0..60 {
            crowd.update(&gpu, t);
            t += 1.0 / 60.0;
        }
        let mut times = Vec::new();
        for _ in 0..300 {
            let s = Instant::now();
            crowd.update(&gpu, t);
            times.push(s.elapsed().as_secs_f64() * 1000.0);
            t += 1.0 / 60.0;
        }
        times.sort_by(f64::total_cmp);
        let counts: Vec<String> = crowd.batches().map(|b| format!("{} {}", b.label, b.len_batch())).collect();
        println!(
            "{label}: median {:.2} ms, p95 {:.2} ms, build {build_ms:.0} ms, detailed {} of {}, {:?}",
            times[150],
            times[285],
            crowd.detailed(),
            crowd.len(),
            counts
        );
    }
}
