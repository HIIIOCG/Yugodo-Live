//! GPU checks on whatever adapters this machine has. Without a usable GPU
//! the tests print why and pass, so `cargo test` still works headless.

use std::path::Path;

use rt::bench::{BenchOptions, run};
use rt::gpu::Backend;
use rt::render::Technique;

#[test]
fn ray_query_smoke_test_where_offered() {
    for backend in Backend::for_this_os() {
        match rt::probe::probe(*backend) {
            Ok(result) => {
                eprintln!(
                    "{backend:?}: {} ray query offered: {}",
                    result.adapter, result.ray_query_offered
                );
                if result.ray_query_offered {
                    let (hit, miss) = result
                        .smoke_test
                        .expect("ray query offered but the smoke test failed");
                    assert!((hit - 2.0).abs() < 1e-3);
                    assert!(miss < 0.0);
                }
            }
            Err(e) => eprintln!("{backend:?}: skipped ({e})"),
        }
    }
}

fn small(force_fallback: bool, out: &str) -> BenchOptions {
    let root = Path::new(env!("CARGO_MANIFEST_DIR"));
    let mut options = BenchOptions::defaults(root);
    options.out = root.join("target").join(out);
    options.sizes = vec![(320, 180)];
    options.warmup = 2;
    options.frames = 2;
    options.force_fallback = force_fallback;
    options
}

fn not_black(path: &Path) -> bool {
    let image = image::open(path).expect("image written").to_rgb8();
    let mean: f64 = image
        .pixels()
        .map(|p| p.0.iter().map(|c| *c as f64).sum::<f64>())
        .sum::<f64>()
        / (image.width() * image.height() * 3) as f64;
    mean > 20.0
}

#[test]
fn renders_with_every_technique_and_falls_back_when_forced() {
    let options = small(false, "test-verify");
    let (results, log) = match run(&options) {
        Ok(r) => r,
        Err(e) => {
            eprintln!("skipped: {e}");
            return;
        }
    };
    eprintln!("{log}");
    if results.is_empty() {
        eprintln!("skipped: no backend opened");
        return;
    }
    for r in &results {
        assert!(
            r.total.mean > 0.0 || r.passes.iter().all(Option::is_none),
            "timings recorded"
        );
        let name = match r.technique {
            Technique::RayQuery => "rt",
            Technique::Fallback => "fallback",
        };
        let path = options
            .out
            .join(format!("{}_{name}_180p_final.png", r.backend));
        assert!(not_black(&path), "{} looks black", path.display());
    }
    // Every backend that opened also ran the fallback.
    let backends: std::collections::BTreeSet<_> =
        results.iter().map(|r| r.backend.clone()).collect();
    for b in &backends {
        assert!(
            results
                .iter()
                .any(|r| &r.backend == b && r.technique == Technique::Fallback)
        );
    }

    // Pretending ray query is missing: only the fallback runs.
    let forced = small(true, "test-verify-forced");
    let (results, _) = run(&forced).expect("fallback run");
    assert!(!results.is_empty());
    assert!(results.iter().all(|r| r.technique == Technique::Fallback));
}
