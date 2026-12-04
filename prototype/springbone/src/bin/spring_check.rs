//! Reads the spring settings of a VRM file, sways the whole model for a few
//! seconds, holds it still, and prints counts and stability numbers.
//!
//! Usage: spring_check <file.vrm> [seconds, at least 3; default 6]
//!
//! Only the JSON chunk is read. Nothing is written to disk.

use std::time::Instant;

use springbone::vrm::{self, VrmVersion};
use springbone::{Mat4, Quat, SpringRunner, StepConfig, Vec3};

fn main() {
    let mut args = std::env::args().skip(1);
    let Some(path) = args.next() else {
        eprintln!("usage: spring_check <file.vrm> [seconds]");
        std::process::exit(2);
    };
    let seconds: f64 = args.next().and_then(|s| s.parse().ok()).filter(|s: &f64| *s >= 3.0).unwrap_or(6.0);
    let bytes = match std::fs::read(&path) {
        Ok(b) => b,
        Err(e) => {
            eprintln!("cannot read {path}: {e}");
            std::process::exit(1);
        }
    };
    let model = match vrm::load_glb(&bytes) {
        Ok(m) => m,
        Err(e) => {
            eprintln!("cannot parse {path}: {e}");
            std::process::exit(1);
        }
    };
    let version = match model.version {
        VrmVersion::Vrm0 => "0.x (secondaryAnimation)",
        VrmVersion::Vrm1 => "1.0 (VRMC_springBone)",
    };
    let setup = &model.setup;
    println!("VRM {version}");
    println!("nodes {}  springs {}  joints {}  colliders {}  collider groups {}  warnings {}",
        model.skeleton.nodes.len(), setup.springs.len(), setup.joint_count(), setup.colliders.len(),
        setup.collider_groups.len(), model.warnings.len());
    let with_center = setup.springs.iter().filter(|s| s.center.is_some()).count();
    println!("springs with a center {with_center}");
    if setup.joint_count() == 0 {
        println!("no spring joints; nothing to simulate");
        return;
    }

    let rest = model.skeleton.rest_world();
    let pose_at = |t: f64| -> Vec<Mat4> {
        // Sway for the first 60 % of the run, then hold still. The sway
        // fades in and out (sine window) so the pose never jumps.
        let sway = seconds * 0.6;
        let (x, yaw) = if t < sway {
            let window = (std::f64::consts::PI * t / sway).sin();
            (
                window * 0.3 * (std::f64::consts::TAU * 0.8 * t).sin(),
                window * 0.6 * (std::f64::consts::TAU * 0.5 * t).sin(),
            )
        } else {
            (0.0, 0.0)
        };
        let g = Mat4::from_rotation_translation(Quat::from_rotation_y(yaw as f32), Vec3::new(x as f32, 0.0, 0.0));
        rest.iter().map(|m| g * *m).collect()
    };

    let run = |hz: f64| -> (Vec<Quat>, Vec<Quat>, Stats) {
        let mut mid: Vec<Quat> = Vec::new();
        let mut runner = SpringRunner::new(&model.skeleton, setup, StepConfig::default()).expect("valid setup");
        let dt = 1.0 / hz;
        let frames = (seconds * hz).round() as usize;
        runner.update(&pose_at(0.0), 0.0);
        let rest_rot: Vec<Quat> = runner.poses().iter().map(|p| p.rotation).collect();
        let mut stats = Stats::default();
        let mut last: Vec<Quat> = rest_rot.clone();
        let started = Instant::now();
        for f in 1..=frames {
            let t = f as f64 * dt;
            let world = pose_at(t);
            let out: Vec<Quat> = runner.update(&world, dt).iter().map(|p| p.rotation).collect();
            for (i, q) in out.iter().enumerate() {
                if !q.is_finite() {
                    stats.non_finite += 1;
                    continue;
                }
                let change = angle_deg(last[i], *q);
                if change > stats.max_change { stats.max_change = change; stats.max_at = (f, i); }
                if t > seconds - 0.5 {
                    stats.settle_change = stats.settle_change.max(change);
                }
                if f == frames {
                    stats.final_sag = stats.final_sag.max(angle_deg(rest_rot[i], *q));
                }
            }
            if (t - 1.5).abs() < 1.0e-9 {
                mid = out.clone();
            }
            last = out;
        }
        stats.steps = runner.stats().total_steps;
        stats.micros_per_step = started.elapsed().as_secs_f64() * 1.0e6 / stats.steps.max(1) as f64;
        (mid, last, stats)
    };

    let (reference_mid, reference, stats) = run(60.0);
    println!("60 Hz: {} steps, {:.1} us/step (debug builds are slower)", stats.steps, stats.micros_per_step);
    println!("  non-finite rotations   {}", stats.non_finite);
    println!("  max change per update  {:.2} deg (frame {}, joint {})", stats.max_change, stats.max_at.0, stats.max_at.1);
    println!("  last 0.5 s max change  {:.4} deg   (settling; small = stable)", stats.settle_change);
    println!("  final sag from rest    {:.1} deg   (gravity and stiffness balance)", stats.final_sag);
    for hz in [24.0, 144.0] {
        let (other_mid, other, s) = run(hz);
        let max_diff = |a: &[Quat], b: &[Quat]| a.iter().zip(b).map(|(a, b)| angle_deg(*a, *b)).fold(0.0f32, f32::max);
        println!(
            "{hz:>4} Hz: max difference from 60 Hz  at 1.5 s (moving) {:.3} deg  at the end {:.3} deg  non-finite {}",
            max_diff(&reference_mid, &other_mid),
            max_diff(&reference, &other),
            s.non_finite
        );
    }
}

#[derive(Default)]
struct Stats {
    steps: u64,
    micros_per_step: f64,
    non_finite: usize,
    max_change: f32,
    max_at: (usize, usize),
    settle_change: f32,
    final_sag: f32,
}

/// Exact angle between two rotations (glam's `angle_between` uses an
/// approximate acos that is noisy for nearly equal rotations).
fn angle_deg(a: Quat, b: Quat) -> f32 {
    let d = a.inverse() * b;
    (2.0 * d.xyz().length().atan2(d.w.abs())).to_degrees()
}
