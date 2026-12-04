//! Plays the idle motion on a model with body collision off and on, and
//! prints the smallest gaps between hands/forearms and the body and skirt.
//!
//! Usage: cargo run --release --example collision_check -- <model.vrm> [motion.vrma]
//!
//! Prints to the console only; nothing is written to disk.

use std::time::Duration;

use rig::collision::{point_segment, segment_closest};
use rig::{CollisionSettings, HumanoidBone as B, HumanoidPose, Quat, Rig, Vec3};

fn main() {
    let mut args = std::env::args().skip(1);
    let model = args.next().expect("usage: collision_check <model.vrm> [motion.vrma]");
    let motion = args.next().unwrap_or_else(|| "../motion-assets/chatvrm-idle-loop/idle_loop.vrma".into());
    let bytes = std::fs::read(&model).expect("model");
    let clip = vrma::Clip::load(&std::fs::read(&motion).expect("motion")).expect("vrma");

    let started = std::time::Instant::now();
    let rig = Rig::from_glb(&bytes).expect("rig");
    println!("Rig::from_glb {:.1} ms", started.elapsed().as_secs_f64() * 1e3);
    println!("capsules (part, radius m, from mesh):");
    for c in rig.body_capsules() {
        println!("  {:?} {:.3} {}", c.part, c.radius, c.from_mesh);
    }
    println!("lower-body springs: {}", rig.lower_body_springs().len());

    let d = CollisionSettings::default();
    for (label, settings) in [
        ("collision off", CollisionSettings::off()),
        ("arms, no shell", CollisionSettings { arm_outside_skirt: false, springs_with_hands: false, ..d }),
        ("arms + shell", CollisionSettings { springs_with_hands: false, ..d }),
        ("+ body springs", CollisionSettings { springs_with_body: true, ..d }),
        ("defaults", d),
    ] {
        let mut rig = Rig::from_glb(&bytes).expect("rig");
        rig.set_collision(settings);
        let r = play(&mut rig, &clip);
        println!(
            "{label:>14}: body gap {:+.4} m  skirt gap {:+.4} m  arm correction max {:.2} deg (step {:.3})  spring step {:.2} deg  frame {:.1} us (collision {:.1} us)",
            r.body_gap, r.skirt_gap, r.correction, r.correction_step, r.spring_step, r.frame_us, r.collision_us
        );
    }
}

pub struct Report {
    pub body_gap: f32,
    pub skirt_gap: f32,
    pub correction: f32,
    pub correction_step: f32,
    pub spring_step: f32,
    pub frame_us: f64,
    pub collision_us: f64,
}

fn qangle(a: Quat, b: Quat) -> f32 {
    let d = a.inverse() * b;
    (2.0 * d.xyz().length().atan2(d.w.abs())).to_degrees()
}

fn play(rig: &mut Rig, clip: &vrma::Clip) -> Report {
    let fps = 30.0;
    let hips_scale = clip.hips_scale(rig.hips_rest_height().unwrap());
    let frames = (clip.duration() * fps) as usize;
    let mut r = Report { body_gap: f32::MAX, skirt_gap: f32::MAX, correction: 0.0, correction_step: 0.0, spring_step: 0.0, frame_us: 0.0, collision_us: 0.0 };
    let mut total = Duration::ZERO;
    let mut collision = Duration::ZERO;
    let mut last_corr = [0.0f32; 2];
    let mut last_springs: Option<Vec<Quat>> = None;
    let spring_nodes: Vec<usize> = rig.springs().map(|s| s.solver().joint_nodes().collect()).unwrap_or_default();
    for f in 0..=frames {
        let sample = clip.sample(f as f32 / fps, vrma::Wrap::Loop);
        let mut pose = HumanoidPose::new();
        for (bone, q) in &sample.bones {
            pose.set(B::from_name(bone.name()).unwrap(), Quat::from_array(*q));
        }
        pose.hips_position = sample.hips_position.map(|p| Vec3::from_array(p) * hips_scale);
        let t = rig.update(&pose, 1.0 / fps as f64);
        total += t.total();
        collision += t.collision;
        let world = rig.world();
        let caps = rig.body_capsules();
        for arm in caps.iter().filter(|c| c.part.is_hand_or_forearm()) {
            let (a0, a1) = arm.segment(world);
            for body in caps.iter().filter(|c| c.part.is_body()) {
                let (b0, b1) = body.segment(world);
                let (s, t) = segment_closest(a0, a1, b0, b1);
                let d = ((a0 + (a1 - a0) * s) - (b0 + (b1 - b0) * t)).length() - arm.radius - body.radius;
                r.body_gap = r.body_gap.min(d);
            }
            for (head, tail, hit) in rig.lower_body_spring_segments() {
                let d = point_segment(tail, a0, a1).0 - arm.radius - hit;
                r.skirt_gap = r.skirt_gap.min(d);
                let _ = head;
            }
        }
        let corr = rig.arm_correction_degrees();
        for i in 0..2 {
            r.correction = r.correction.max(corr[i]);
            if f > 0 {
                r.correction_step = r.correction_step.max((corr[i] - last_corr[i]).abs());
            }
        }
        last_corr = corr;
        let now: Vec<Quat> = spring_nodes.iter().map(|&n| world[n].to_scale_rotation_translation().1).collect();
        if let Some(prev) = &last_springs
            && f as f32 >= fps
        {
            for (a, b) in prev.iter().zip(&now) {
                r.spring_step = r.spring_step.max(qangle(*a, *b));
            }
        }
        last_springs = Some(now);
    }
    r.frame_us = total.as_secs_f64() * 1e6 / (frames + 1) as f64;
    r.collision_us = collision.as_secs_f64() * 1e6 / (frames + 1) as f64;
    r
}
