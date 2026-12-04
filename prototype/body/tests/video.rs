//! Whole-video check on the CC0 sample. Needs the ONNX Runtime library (see
//! README); without it the test prints why and passes, so `cargo test` still
//! works on a machine that has not fetched it.

use std::path::Path;

use connect_body::report::{RunOptions, find_ort, run};

#[test]
fn cc0_sample_video() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR"));
    if find_ort(None, root).is_none() {
        eprintln!("skipped: ONNX Runtime library not found (runtime/ or ORT_DYLIB_PATH)");
        return;
    }
    let mut options = RunOptions::defaults(root);
    options.save_overlays = false;
    let summary = run(&options).expect("pipeline runs");
    eprintln!("{}", summary.text());

    assert!(summary.frames >= 180, "whole video decoded");
    assert!(
        summary.pose_rate() >= 0.95,
        "pose found in {:.1}% of frames",
        summary.pose_rate() * 100.0
    );
    assert_eq!(
        summary.chest_away_frames, 0,
        "chest never turns away from the camera"
    );
    assert!(
        summary.raw_max_jump_deg < 90.0,
        "no bone flips before smoothing: {:.1}",
        summary.raw_max_jump_deg
    );
    // With the improvements: no turn over 45° between output frames, and
    // bones coming back after a gap do not jump.
    assert_eq!(summary.jumps_over_45, 0, "{:?}", summary.big_jumps);
    let (returns, _, worst_return) = summary.reappear_stats();
    assert!(returns > 0, "the video has bones that come and go");
    assert!(
        worst_return < 15.0,
        "largest turn after a return: {worst_return:.1}"
    );
    // The signer's hands are in view a good part of the video.
    assert!(summary.left_hand_frames + summary.right_hand_frames >= summary.frames / 2);
}
