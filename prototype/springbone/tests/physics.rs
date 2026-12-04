//! Solver behaviour: equilibrium angles, colliders, centre space, long runs.

mod common;

use common::*;
use springbone::{Collider, ColliderShape, Mat4, Quat, Spring, SpringSetup, SpringSolver, Vec3};

/// Run `steps` steps on the rest pose and return the tail of joint 0.
fn settle(stiffness: f32, gravity: f32, steps: usize) -> Vec3 {
    let skeleton = horizontal_chain(1, 1.0);
    let setup = chain_setup(&skeleton, params(stiffness, gravity, 0.4, 0.0), None);
    let world = skeleton.rest_world();
    let mut solver = SpringSolver::new(&skeleton, &setup).unwrap();
    for _ in 0..steps {
        solver.step(&world, STEP);
    }
    solver.tails_world(&world)[0]
}

#[test]
fn single_segment_hangs_at_the_balance_of_stiffness_and_gravity() {
    // Head at (0, 1, 0), rest direction +X. At rest the per-step pull towards
    // the rest direction (stiffness) and gravity must have no tangential
    // component left: stiffness * sin(a) = gravity * cos(a), so tan(a) = g / s.
    for (s, g) in [(1.0f32, 1.0f32), (2.0, 1.0), (1.0, 3.0), (0.5, 0.2)] {
        let tail = settle(s, g, 1200);
        let angle = angle_below_horizontal(tail - Vec3::new(0.0, 1.0, 0.0));
        let expected = (g / s).atan().to_degrees();
        assert!((angle - expected).abs() < 0.5, "s={s} g={g}: {angle} deg, expected {expected}");
        assert!(((tail - Vec3::new(0.0, 1.0, 0.0)).length() - 1.0).abs() < 1e-4, "length kept");
    }
}

#[test]
fn without_stiffness_the_segment_hangs_straight_down() {
    let tail = settle(0.0, 1.0, 3000);
    let angle = angle_below_horizontal(tail - Vec3::new(0.0, 1.0, 0.0));
    assert!(angle > 89.0, "{angle}");
}

#[test]
fn without_forces_the_rest_pose_does_not_move() {
    let skeleton = horizontal_chain(3, 0.3);
    let setup = chain_setup(&skeleton, params(1.0, 0.0, 0.4, 0.0), None);
    let world = skeleton.rest_world();
    let mut solver = SpringSolver::new(&skeleton, &setup).unwrap();
    for _ in 0..600 {
        solver.step(&world, STEP);
    }
    for pose in solver.poses() {
        assert!(angle_deg(pose.rotation, Quat::IDENTITY) < 1e-3);
    }
}

fn falling_onto(shape: ColliderShape, hit_radius: f32) -> (Vec<f32>, f32) {
    // A one-metre segment falls from horizontal around its head at (0, 1, 0);
    // the collider sits in the arc it sweeps.
    let skeleton = horizontal_chain(1, 1.0);
    let mut setup = chain_setup(&skeleton, params(0.0, 2.0, 0.2, hit_radius), None);
    setup.colliders.push(Collider { node: 0, shape });
    setup.collider_groups.push(vec![0]);
    setup.springs[0].collider_groups.push(0);
    let world = skeleton.rest_world();
    let mut solver = SpringSolver::new(&skeleton, &setup).unwrap();
    let mut gaps = Vec::new();
    for _ in 0..1200 {
        solver.step(&world, STEP);
        let tail = solver.tails_world(&world)[0];
        let gap = match shape {
            ColliderShape::Sphere { offset, radius } => (tail - offset).length() - radius - hit_radius,
            ColliderShape::Capsule { offset, tail: end, radius } => {
                let seg = end - offset;
                let t = (seg.dot(tail - offset) / seg.length_squared()).clamp(0.0, 1.0);
                (tail - (offset + seg * t)).length() - radius - hit_radius
            }
        };
        gaps.push(gap);
    }
    let final_tail = solver.tails_world(&world)[0];
    (gaps, angle_below_horizontal(final_tail - Vec3::new(0.0, 1.0, 0.0)))
}

#[test]
fn sphere_collider_is_not_penetrated() {
    let (gaps, angle) = falling_onto(ColliderShape::Sphere { offset: Vec3::new(0.6, 0.3, 0.0), radius: 0.25 }, 0.05);
    let worst = gaps.iter().copied().fold(f32::MAX, f32::min);
    assert!(worst > -1e-4, "penetration {worst}");
    // It must actually be blocked: resting on the sphere, not hanging down.
    assert!(*gaps.last().unwrap() < 1e-3, "tail rests on the collider");
    assert!(angle < 80.0, "{angle}");
}

#[test]
fn capsule_collider_is_not_penetrated() {
    let shape = ColliderShape::Capsule { offset: Vec3::new(0.6, 0.3, -1.0), tail: Vec3::new(0.6, 0.3, 1.0), radius: 0.2 };
    let (gaps, angle) = falling_onto(shape, 0.02);
    let worst = gaps.iter().copied().fold(f32::MAX, f32::min);
    assert!(worst > -1e-4, "penetration {worst}");
    assert!(*gaps.last().unwrap() < 1e-3);
    assert!(angle < 80.0, "{angle}");
}

#[test]
fn center_space_follows_the_character_without_swinging() {
    // The whole model is carried along +X at 3 m/s. With the root as centre
    // the tails move with it, so the result equals the stationary one.
    let skeleton = horizontal_chain(3, 0.3);
    let p = params(1.0, 0.5, 0.4, 0.0);
    let run = |center: Option<usize>, speed: f32| {
        let setup = chain_setup(&skeleton, p, center);
        let mut solver = SpringSolver::new(&skeleton, &setup).unwrap();
        for i in 0..300 {
            let world = moved(&skeleton, Mat4::from_translation(Vec3::X * speed * i as f32 * STEP));
            solver.step(&world, STEP);
        }
        solver.poses().map(|p| p.rotation).collect::<Vec<_>>()
    };
    let still = run(Some(0), 0.0);
    let with_center = run(Some(0), 3.0);
    let without_center = run(None, 3.0);
    let max = |a: &[Quat], b: &[Quat]| a.iter().zip(b).map(|(a, b)| angle_deg(*a, *b)).fold(0.0f32, f32::max);
    assert!(max(&still, &with_center) < 0.01, "{}", max(&still, &with_center));
    assert!(max(&still, &without_center) > 1.0, "the motion matters without a centre");
}

#[test]
fn child_joint_uses_the_parents_new_pose() {
    // With pure gravity every segment of a chain ends up hanging straight
    // down, which only happens if each joint sees its parent's result.
    let skeleton = horizontal_chain(3, 0.3);
    let setup = chain_setup(&skeleton, params(0.0, 2.0, 0.3, 0.0), None);
    let world = skeleton.rest_world();
    let mut solver = SpringSolver::new(&skeleton, &setup).unwrap();
    for _ in 0..3000 {
        solver.step(&world, STEP);
    }
    let result = solver.world_with_result(&skeleton, &world);
    for i in 1..skeleton.nodes.len() - 1 {
        let dir = result[i + 1].w_axis.truncate() - result[i].w_axis.truncate();
        assert!(angle_below_horizontal(dir) > 88.0, "segment {i}: {dir}");
        assert!((dir.length() - 0.3).abs() < 1e-4);
    }
}

#[test]
fn long_runs_stay_finite_and_keep_lengths() {
    // Ten simulated minutes of violent, irregular motion with colliders.
    let skeleton = horizontal_chain(5, 0.15);
    let mut setup: SpringSetup = chain_setup(&skeleton, params(0.8, 1.0, 0.1, 0.03), None);
    setup.colliders.push(Collider { node: 0, shape: ColliderShape::Sphere { offset: Vec3::new(0.2, 0.8, 0.0), radius: 0.1 } });
    setup.colliders.push(Collider {
        node: 0,
        shape: ColliderShape::Capsule { offset: Vec3::new(-0.3, 0.6, -0.3), tail: Vec3::new(0.3, 0.6, 0.3), radius: 0.05 },
    });
    setup.collider_groups.push(vec![0, 1]);
    setup.springs[0].collider_groups.push(0);
    let lengths = 0.15f32;
    let mut solver = SpringSolver::new(&skeleton, &setup).unwrap();
    let steps = 36_000;
    let mut last: Vec<Quat> = solver.poses().map(|p| p.rotation).collect();
    let mut settle_change = 0.0f32;
    for i in 0..steps + 600 {
        let t = i as f32 * STEP;
        let g = if i < steps {
            Mat4::from_rotation_translation(
                Quat::from_rotation_y(1.7 * (t * 2.3).sin() + 0.9 * (t * 7.1).sin()) * Quat::from_rotation_x(0.6 * (t * 3.7).sin()),
                Vec3::new(0.5 * (t * 5.3).sin(), 0.3 * (t * 4.1).cos(), 0.4 * (t * 6.7).sin()),
            )
        } else {
            Mat4::IDENTITY
        };
        let world = moved(&skeleton, g);
        solver.step(&world, STEP);
        let result = solver.world_with_result(&skeleton, &world);
        for j in 1..skeleton.nodes.len() - 1 {
            let len = (result[j + 1].w_axis.truncate() - result[j].w_axis.truncate()).length();
            assert!(len.is_finite() && (len - lengths).abs() < 1e-3, "step {i}: segment {j} length {len}");
        }
        let now: Vec<Quat> = solver.poses().map(|p| p.rotation).collect();
        assert!(now.iter().all(|q| q.is_finite()), "step {i}");
        if i >= steps + 540 {
            for (a, b) in last.iter().zip(&now) {
                settle_change = settle_change.max(angle_deg(*a, *b));
            }
        }
        last = now;
    }
    // Ten seconds after the motion stops, the chain is at rest.
    assert!(settle_change < 0.01, "still moving {settle_change} deg per step");
}

#[test]
fn vrm0_group_turns_every_descendant_into_a_joint() {
    let mut skeleton = horizontal_chain(2, 0.2);
    // A branch under j1, so j1 has two children.
    skeleton.nodes.push(node("branch", Some(2), Vec3::new(0.0, -0.2, 0.0)));
    let spring = Spring::from_vrm0_group("g", &skeleton, &[1], params(1.0, 0.0, 0.4, 0.0), vec![], None);
    let nodes: Vec<usize> = spring.joints.iter().map(|j| j.node).collect();
    assert_eq!(nodes, vec![1, 2, 3, 4], "depth first, parents before children");
    // Leaves get a 7 cm virtual tail along their own offset direction.
    assert_eq!(spring.joints[2].tail, springbone::Tail::Offset(Vec3::new(0.07, 0.0, 0.0)));
    assert_eq!(spring.joints[3].tail, springbone::Tail::Offset(Vec3::new(0.0, -0.07, 0.0)));
    let setup = SpringSetup { springs: vec![spring], ..Default::default() };
    let mut solver = SpringSolver::new(&skeleton, &setup).unwrap();
    let world = skeleton.rest_world();
    for _ in 0..120 {
        solver.step(&world, STEP);
    }
    assert!(solver.poses().all(|p| angle_deg(p.rotation, Quat::IDENTITY) < 1e-3));
}

#[test]
fn bad_setups_are_rejected() {
    let skeleton = horizontal_chain(1, 1.0);
    let mut setup = chain_setup(&skeleton, params(1.0, 0.0, 0.4, 0.0), None);
    setup.springs[0].center = Some(99);
    assert!(SpringSolver::new(&skeleton, &setup).is_err());
    let mut setup = chain_setup(&skeleton, params(1.0, 0.0, 0.4, 0.0), None);
    setup.springs.push(setup.springs[0].clone());
    assert!(SpringSolver::new(&skeleton, &setup).is_err(), "duplicate joint");
}
