//! How much the tracked bones shake, on the CC0 sample video, in memory only
//! (no camera, nothing written):
//!
//! - **still**: one frame repeated with webcam-like pixel noise. The person
//!   does not move, so every degree per second of output is jitter. Also
//!   prints where the noise comes from: crop (ROI) movement, world landmark
//!   noise, hands appearing and vanishing.
//! - **moving**: the whole video, high-frequency residual per bone.
//!
//! ```text
//! cargo run --release --example jitter -- [--smooth 0.5] [--sigma 4] [--frames 20,60,100,140] [--old]
//! ```
//!
//! Diagnostics (environment variables, moving video only): `JITTER_TRACE`
//! prints the right upper arm's per-frame turn around frames 130-149;
//! `JITTER_NO_CROP` / `JITTER_NO_LANDMARKS` switch one part of the
//! smoothing off.

use std::collections::BTreeMap;
use std::path::Path;

use connect_body::{Improvements, Tracker};
use connect_body::jitter::{BoneJitter, UPPER_BODY, lag, measure, mean_over, still_clip};
use connect_body::report::{DECODE_MAX_SIDE, find_ort};
use connect_body::video::VideoReader;
use connect_motion::{HumanoidBone, HumanoidPose};
use glam::{Vec2, Vec3};

type Res<T> = Result<T, Box<dyn std::error::Error + Send + Sync>>;
type Stats = BTreeMap<HumanoidBone, BoneJitter>;

fn std_dev(values: &[f32]) -> f32 {
    let mean = values.iter().sum::<f32>() / values.len().max(1) as f32;
    (values.iter().map(|v| (v - mean).powi(2)).sum::<f32>() / values.len().max(1) as f32).sqrt()
}

fn average(all: &[Stats], bone: HumanoidBone, f: impl Fn(&BoneJitter) -> f32) -> f32 {
    let v: Vec<f32> = all.iter().filter_map(|m| m.get(&bone)).map(f).collect();
    v.iter().sum::<f32>() / v.len().max(1) as f32
}

fn main() -> Res<()> {
    let root = Path::new(env!("CARGO_MANIFEST_DIR"));
    let mut smooth = 0.5f32;
    let mut sigma = 4.0f32;
    let mut picks = vec![20usize, 60, 100, 140];
    let mut landmark_smoothing = true;
    let mut args = std::env::args().skip(1);
    while let Some(arg) = args.next() {
        if arg == "--old" {
            // The pipeline before landmark and crop smoothing.
            landmark_smoothing = false;
            continue;
        }
        let v = args.next().ok_or("missing value")?;
        match arg.as_str() {
            "--smooth" => smooth = v.parse()?,
            "--sigma" => sigma = v.parse()?,
            "--frames" => picks = v.split(',').map(|s| s.trim().parse()).collect::<Result<_, _>>()?,
            other => return Err(format!("unknown argument {other}").into()),
        }
    }
    let dylib = find_ort(None, root).ok_or("ONNX Runtime library missing")?;
    let environment = connect_body::infer::init(&dylib)?;
    let mut video = VideoReader::open(&root.join("../samples/bim-pahang/BIM_Pahang.webm"), DECODE_MAX_SIDE)?;
    let fps = video.fps as f32;
    let mut frames = Vec::new();
    while let Some(f) = video.next_frame()? {
        frames.push(f);
    }
    let dt = 1.0 / fps;
    println!(
        "video: {} frames {}x{} at {fps:.0} fps; smooth {smooth}, pixel noise sigma {sigma}",
        frames.len(),
        frames[0].width,
        frames[0].height
    );

    // ---- still person ------------------------------------------------------
    let (mut raw_all, mut out_all) = (Vec::<Stats>::new(), Vec::<Stats>::new());
    let mut ms = Vec::new();
    for (k, pick) in picks.iter().enumerate() {
        let mut tracker = Tracker::load(environment, &root.join("models"), 4, smooth)?;
        tracker.set_improvements(Improvements { landmark_smoothing, ..Improvements::default() });
        let clip = still_clip(&frames[*pick], 120, sigma, 1 + k as u64);
        let (mut raw, mut out) = (Vec::<HumanoidPose>::new(), Vec::<HumanoidPose>::new());
        let (mut centers, mut sides) = (Vec::<Vec2>::new(), Vec::<f32>::new());
        let mut world: Vec<Vec<Vec3>> = Vec::new();
        let mut vis: Vec<Vec<f32>> = Vec::new();
        let runs_before = tracker.pose.detector_runs;
        let mut hand_present = [0usize; 2];
        for (i, f) in clip.iter().enumerate() {
            let r = tracker.process(f, i as f64 * dt as f64)?;
            ms.push(r.timing.total_ms as f32);
            // Skip the first second: filters settling.
            if i < 30 {
                continue;
            }
            raw.push(r.raw.pose.clone());
            out.push(r.smoothed.pose.clone());
            if let Some(p) = &r.observation.pose {
                centers.push(p.roi.center);
                sides.push(p.roi.side);
                world.push(p.world.clone());
                vis.push(p.visibility.clone());
            }
            hand_present[0] += r.observation.left_hand.is_some() as usize;
            hand_present[1] += r.observation.right_hand.is_some() as usize;
        }
        let cx: Vec<f32> = centers.iter().map(|c| c.x).collect();
        let cy: Vec<f32> = centers.iter().map(|c| c.y).collect();
        let side_mean = sides.iter().sum::<f32>() / sides.len().max(1) as f32;
        // World landmark noise (cm) of shoulders, elbows, wrists: x, y, z.
        let joints = [11usize, 12, 13, 14, 15, 16];
        let mut axis_noise = [0.0f32; 3];
        for j in joints {
            for (a, n) in axis_noise.iter_mut().enumerate() {
                let v: Vec<f32> = world.iter().map(|w| w[j][a] * 100.0).collect();
                *n += std_dev(&v) / joints.len() as f32;
            }
        }
        let visibility: Vec<String> = joints
            .iter()
            .map(|j| {
                let v: Vec<f32> = vis.iter().map(|v| v[*j]).collect();
                let low = v.iter().filter(|x| **x < 0.5).count();
                format!("{j}:{:.2}({low})", v.iter().sum::<f32>() / v.len().max(1) as f32)
            })
            .collect();
        let rs = measure(&raw, dt);
        let os = measure(&out, dt);
        println!(
            "still frame {pick}: detector runs {}, crop centre std {:.1},{:.1} px, side std {:.1} px of {:.0}; world noise x {:.2} y {:.2} z {:.2} cm; visibility {}; hands present L {}/{} R {}/{}; upper-body velocity RMS raw {:.1} -> out {:.1} deg/s",
            tracker.pose.detector_runs - runs_before,
            std_dev(&cx),
            std_dev(&cy),
            std_dev(&sides),
            side_mean,
            axis_noise[0],
            axis_noise[1],
            axis_noise[2],
            visibility.join(" "),
            hand_present[0],
            raw.len(),
            hand_present[1],
            raw.len(),
            mean_over(&rs, &UPPER_BODY, |s| s.velocity_rms),
            mean_over(&os, &UPPER_BODY, |s| s.velocity_rms),
        );
        raw_all.push(rs);
        out_all.push(os);
    }
    println!("\nstill person, per bone (mean over clips): velocity RMS deg/s raw -> out | max step deg out | toggles out");
    let mut bones: Vec<HumanoidBone> = out_all.iter().flat_map(|m| m.keys().copied()).collect();
    bones.sort();
    bones.dedup();
    for bone in bones {
        println!(
            "  {:<24} {:>7.1} -> {:>6.1} | {:>5.1} | {:>3.0}",
            bone.name(),
            average(&raw_all, bone, |s| s.velocity_rms),
            average(&out_all, bone, |s| s.velocity_rms),
            average(&out_all, bone, |s| s.max_step),
            average(&out_all, bone, |s| s.toggles as f32),
        );
    }
    let summary = |all: &[Stats]| {
        let v: Vec<f32> = all.iter().map(|m| mean_over(m, &UPPER_BODY, |s| s.velocity_rms)).collect();
        v.iter().sum::<f32>() / v.len() as f32
    };
    println!(
        "STILL upper body velocity RMS: raw {:.1}, out {:.1} deg/s",
        summary(&raw_all),
        summary(&out_all)
    );
    let largest = out_all
        .iter()
        .flat_map(|m| UPPER_BODY.iter().filter_map(|b| m.get(b)).map(|s| s.max_step))
        .fold(0.0f32, f32::max);
    println!("STILL largest single step of an upper-body bone: {largest:.1} deg");

    // ---- moving video ------------------------------------------------------
    // Reference: no smoothing at all (no landmark, crop or rotation filter).
    let mut reference = Tracker::load(environment, &root.join("models"), 4, 0.0)?;
    reference.set_improvements(Improvements { landmark_smoothing: false, ..Improvements::default() });
    reference.continuity = None;
    let mut unfiltered = Vec::new();
    for (i, f) in frames.iter().enumerate() {
        unfiltered.push(reference.process(f, i as f64 * dt as f64)?.raw.pose);
    }
    let mut tracker = Tracker::load(environment, &root.join("models"), 4, smooth)?;
    tracker.set_improvements(Improvements { landmark_smoothing, ..Improvements::default() });
    // Diagnostics: switch one part of the smoothing off.
    if std::env::var_os("JITTER_NO_CROP").is_some() {
        tracker.pose.smooth_roi = false;
        tracker.hands.smooth_roi = false;
    }
    if std::env::var_os("JITTER_NO_LANDMARKS").is_some() {
        tracker.smooth_landmarks = false;
    }
    let (mut raw, mut out) = (Vec::new(), Vec::new());
    let mut moving_ms = Vec::new();
    for (i, f) in frames.iter().enumerate() {
        let r = tracker.process(f, i as f64 * dt as f64)?;
        moving_ms.push(r.timing.total_ms as f32);
        raw.push(r.raw.pose.clone());
        out.push(r.smoothed.pose.clone());
    }
    let (us, rs, os) = (measure(&unfiltered, dt), measure(&raw, dt), measure(&out, dt));
    println!(
        "MOVING upper body residual RMS: unfiltered {:.2}, solver input smoothed {:.2}, out {:.2} deg; velocity RMS unfiltered {:.0}, out {:.0} deg/s; tracker mean {:.1} ms",
        mean_over(&us, &UPPER_BODY, |s| s.residual_rms),
        mean_over(&rs, &UPPER_BODY, |s| s.residual_rms),
        mean_over(&os, &UPPER_BODY, |s| s.residual_rms),
        mean_over(&us, &UPPER_BODY, |s| s.velocity_rms),
        mean_over(&os, &UPPER_BODY, |s| s.velocity_rms),
        moving_ms.iter().sum::<f32>() / moving_ms.len() as f32
    );
    if std::env::var_os("JITTER_TRACE").is_some() {
        let bone = HumanoidBone::RightUpperArm;
        let step = |track: &[HumanoidPose], i: usize| match (track[i - 1].get(bone), track[i].get(bone)) {
            (Some(a), Some(b)) => format!("{:6.1}", connect_motion::coords::angle_between(a, b).to_degrees()),
            _ => "     -".into(),
        };
        for i in 130..150 {
            println!("trace {i}: unfiltered {} raw {} out {}", step(&unfiltered, i), step(&raw, i), step(&out, i));
        }
    }
    let (lag, error) = lag(&unfiltered, &out, dt);
    println!("LAG of the output behind the unfiltered motion: {lag:.0} ms (mean difference there {error:.1} deg)");
    Ok(())
}
