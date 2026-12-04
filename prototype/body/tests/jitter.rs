//! Regression test for shaking (the character "trembling" with a still
//! person in front of the camera). Uses the CC0 sample only, in memory: three
//! frames, each repeated 120 times with webcam-like pixel noise, plus the
//! whole video for delay and high-frequency residual. Needs the ONNX Runtime
//! library; without it the test prints why and passes.
//!
//! Before landmark and crop smoothing (2026-11-24) the still clips gave
//! 31 deg/s upper-body velocity RMS and single steps up to 15.4 degrees;
//! with it 6.1 deg/s and 6.6 degrees. See `examples/jitter.rs` for the full
//! table.

use std::path::Path;

use connect_body::Tracker;
use connect_body::jitter::{UPPER_BODY, lag, measure, mean_over, still_clip};
use connect_body::report::{DECODE_MAX_SIDE, find_ort};
use connect_body::video::VideoReader;

#[test]
fn still_person_does_not_shake_and_motion_is_not_delayed() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR"));
    let Some(dylib) = find_ort(None, root) else {
        eprintln!("skipped: ONNX Runtime library not found (runtime/ or ORT_DYLIB_PATH)");
        return;
    };
    let environment = connect_body::infer::init(&dylib).expect("ONNX Runtime");
    let mut video =
        VideoReader::open(&root.join("../samples/bim-pahang/BIM_Pahang.webm"), DECODE_MAX_SIDE).expect("sample video");
    let dt = 1.0 / video.fps as f32;
    let mut frames = Vec::new();
    while let Some(f) = video.next_frame().expect("decode") {
        frames.push(f);
    }

    // Still person: every degree per second is jitter.
    let mut velocity = Vec::new();
    let mut largest_step = 0.0f32;
    for (k, pick) in [20usize, 60, 100].into_iter().enumerate() {
        let mut tracker = Tracker::load(environment, &root.join("models"), 4, 0.5).expect("models");
        let mut out = Vec::new();
        for (i, frame) in still_clip(&frames[pick], 120, 4.0, 1 + k as u64).iter().enumerate() {
            let result = tracker.process(frame, i as f64 * dt as f64).expect("process");
            if i >= 30 {
                out.push(result.smoothed.pose);
            }
        }
        let stats = measure(&out, dt);
        let v = mean_over(&stats, &UPPER_BODY, |s| s.velocity_rms);
        for bone in UPPER_BODY {
            if let Some(s) = stats.get(&bone) {
                largest_step = largest_step.max(s.max_step);
                assert_eq!(s.toggles, 0, "{} appears and vanishes on a still person", bone.name());
            }
        }
        eprintln!("still frame {pick}: upper-body velocity RMS {v:.1} deg/s");
        velocity.push(v);
    }
    let mean = velocity.iter().sum::<f32>() / velocity.len() as f32;
    eprintln!("still: mean {mean:.1} deg/s, largest step {largest_step:.1} deg");
    assert!(mean < 12.0, "still person shakes: {mean:.1} deg/s upper-body velocity RMS (was 31 before the fix)");
    assert!(largest_step < 9.0, "a still person's bone stepped {largest_step:.1} degrees in one frame (was 15.4)");

    // Moving video: little high-frequency shake, and not much later than the
    // unfiltered motion.
    let mut reference = Tracker::load(environment, &root.join("models"), 4, 0.0).expect("models");
    reference.set_improvements(connect_body::Improvements {
        landmark_smoothing: false,
        ..Default::default()
    });
    reference.continuity = None;
    let mut tracker = Tracker::load(environment, &root.join("models"), 4, 0.5).expect("models");
    let (mut unfiltered, mut out) = (Vec::new(), Vec::new());
    for (i, frame) in frames.iter().enumerate() {
        let t = i as f64 * dt as f64;
        unfiltered.push(reference.process(frame, t).expect("process").raw.pose);
        out.push(tracker.process(frame, t).expect("process").smoothed.pose);
    }
    let residual = mean_over(&measure(&out, dt), &UPPER_BODY, |s| s.residual_rms);
    let (delay, _) = lag(&unfiltered, &out, dt);
    eprintln!("moving: residual {residual:.2} deg, delay {delay:.0} ms");
    assert!(residual < 1.1, "moving video residual {residual:.2} deg (was 1.31 before the fix)");
    assert!(delay < 70.0, "output {delay:.0} ms behind the unfiltered motion");
}
