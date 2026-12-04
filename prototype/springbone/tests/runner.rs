//! Fixed-step clock: rate independence, overflow, interpolation, reset.

mod common;

use common::*;
use springbone::{Mat4, Overflow, Quat, SpringRunner, StepConfig, Vec3};

fn sway(t: f64) -> Mat4 {
    Mat4::from_rotation_translation(
        Quat::from_rotation_y((1.2 * (t * 3.0).sin()) as f32),
        Vec3::new((0.4 * (t * 4.0).sin()) as f32, 0.0, 0.0),
    )
}

/// Drive a runner with updates of the given lengths and return the output.
fn drive(dts: &[f64], motion: impl Fn(f64) -> Mat4) -> (Vec<Quat>, u64) {
    let skeleton = horizontal_chain(4, 0.2);
    let setup = chain_setup(&skeleton, params(1.0, 1.0, 0.3, 0.0), None);
    let mut runner = SpringRunner::new(&skeleton, &setup, StepConfig::default()).unwrap();
    runner.update(&moved(&skeleton, motion(0.0)), 0.0);
    let mut t = 0.0;
    for &dt in dts {
        t += dt;
        runner.update(&moved(&skeleton, motion(t)), dt);
    }
    (runner.poses().iter().map(|p| p.rotation).collect(), runner.stats().total_steps)
}

fn max_diff(a: &[Quat], b: &[Quat]) -> f32 {
    a.iter().zip(b).map(|(a, b)| angle_deg(*a, *b)).fold(0.0, f32::max)
}

#[test]
fn update_rate_does_not_change_the_result_for_a_still_pose() {
    let still = |_| Mat4::IDENTITY;
    let reference = drive(&vec![1.0 / 60.0; 120], still);
    assert_eq!(reference.1, 120);
    for hz in [8.0, 24.0, 30.0, 144.0, 240.0] {
        let n = (2.0 * hz) as usize;
        let (out, steps) = drive(&vec![1.0 / hz; n], still);
        assert_eq!(steps, 120, "{hz} Hz");
        assert!(max_diff(&reference.0, &out) < 1e-4, "{hz} Hz: {}", max_diff(&reference.0, &out));
    }
    // Irregular update lengths that add up to the same two seconds.
    let pattern = [0.003, 0.041, 0.017, 0.0005, 0.0385];
    let mut dts: Vec<f64> = pattern.iter().cycle().take(20 * pattern.len()).copied().collect();
    let sum: f64 = dts.iter().sum();
    dts.push(2.0 - sum);
    let (out, steps) = drive(&dts, still);
    assert_eq!(steps, 120);
    assert!(max_diff(&reference.0, &out) < 1e-4);
}

#[test]
fn update_rate_changes_a_moving_result_only_slightly() {
    // The driving pose is interpolated between updates, so slower updates
    // see a smoothed version of the motion; the difference stays small.
    let (reference, _) = drive(&vec![1.0 / 120.0; 240], sway);
    for hz in [30.0, 60.0, 90.0] {
        let (out, steps) = drive(&vec![1.0 / hz; (2.0 * hz) as usize], sway);
        assert_eq!(steps, 120);
        let d = max_diff(&reference, &out);
        assert!(d < 3.0, "{hz} Hz differs by {d} deg");
    }
}

#[test]
fn stalls_are_capped_and_the_rest_is_kept_or_dropped() {
    let skeleton = horizontal_chain(2, 0.3);
    let setup = chain_setup(&skeleton, params(1.0, 1.0, 0.4, 0.0), None);
    let world = skeleton.rest_world();
    let config = StepConfig { max_steps_per_update: 240, ..StepConfig::default() };

    let mut keep = SpringRunner::new(&skeleton, &setup, config).unwrap();
    keep.update(&world, 0.0);
    keep.update(&world, 10.0);
    assert_eq!(keep.stats().last_steps, 240);
    assert!((keep.stats().pending - 6.0).abs() < 1e-6);
    keep.update(&world, 0.0);
    assert_eq!(keep.stats().last_steps, 240, "catching up without new time");
    assert!((keep.stats().pending - 2.0).abs() < 1e-6);

    let mut drop = SpringRunner::new(&skeleton, &setup, StepConfig { overflow: Overflow::Drop, ..config }).unwrap();
    drop.update(&world, 0.0);
    drop.update(&world, 10.0);
    assert_eq!(drop.stats().last_steps, 240);
    assert!(drop.stats().pending < config.step);
}

#[test]
fn output_is_interpolated_between_the_last_two_steps() {
    let skeleton = horizontal_chain(1, 1.0);
    let setup = chain_setup(&skeleton, params(0.0, 3.0, 0.0, 0.0), None);
    let world = skeleton.rest_world();
    let step = 1.0 / 60.0;
    let mut runner = SpringRunner::new(&skeleton, &setup, StepConfig::default()).unwrap();
    runner.update(&world, 0.0);
    runner.update(&world, step);
    let after_one = runner.solver().poses().next().unwrap().rotation;
    // Exactly on a step boundary the output lags one step: the rest pose.
    assert!(angle_deg(runner.poses()[0].rotation, Quat::IDENTITY) < 1e-5);
    runner.update(&world, step * 1.5);
    let after_two = runner.solver().poses().next().unwrap().rotation;
    assert_eq!(runner.stats().last_steps, 1);
    assert!((runner.stats().alpha - 0.5).abs() < 1e-4);
    let expected = after_one.slerp(after_two, 0.5);
    assert!(angle_deg(runner.poses()[0].rotation, expected) < 1e-4);
    // Without interpolation the latest step is shown directly.
    let mut direct = SpringRunner::new(&skeleton, &setup, StepConfig { interpolate_output: false, ..StepConfig::default() }).unwrap();
    direct.update(&world, 0.0);
    direct.update(&world, step);
    assert!(angle_deg(direct.poses()[0].rotation, after_one) < 1e-5);
}

#[test]
fn reset_restarts_from_rest_and_repeats_exactly() {
    let skeleton = horizontal_chain(4, 0.2);
    let setup = chain_setup(&skeleton, params(1.0, 1.0, 0.3, 0.0), None);
    let mut runner = SpringRunner::new(&skeleton, &setup, StepConfig::default()).unwrap();
    let run = |runner: &mut SpringRunner| {
        runner.update(&moved(&skeleton, sway(0.0)), 0.0);
        for i in 1..=90 {
            let t = i as f64 / 45.0;
            runner.update(&moved(&skeleton, sway(t)), 1.0 / 45.0);
        }
        runner.poses().iter().map(|p| p.rotation).collect::<Vec<_>>()
    };
    let first = run(&mut runner);
    assert!(first.iter().any(|q| angle_deg(*q, Quat::IDENTITY) > 1.0), "something moved");

    runner.request_reset();
    runner.update(&skeleton.rest_world(), 0.0);
    assert!(runner.poses().iter().all(|p| angle_deg(p.rotation, Quat::IDENTITY) < 1e-6), "back at rest");
    assert_eq!(runner.stats().total_steps, 0);

    runner.request_reset();
    let second = run(&mut runner);
    assert!(max_diff(&first, &second) < 1e-6, "same input, same result after reset");
}
