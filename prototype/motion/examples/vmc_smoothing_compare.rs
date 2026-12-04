//! Compare body smoothing on a recorded VMC stream as it would be drawn at
//! 60 Hz: the old order (One Euro per received packet, the picture shows the
//! latest result) against the new one (raw packets, a spring stepped every
//! drawn frame, `connect_motion::spring`).
//!
//! Recording format: repeated `[f64 seconds][u32 length][packet bytes]`
//! (little-endian), e.g. from a small UDP logger on the VMC port.
//!
//! `cargo run --release --example vmc_smoothing_compare -- <file> [smooth]`

use connect_motion::coords::angle_between;
use connect_motion::one_euro::FrameFilter;
use connect_motion::spring::QuatSpring;
use connect_motion::vmc::VmcReceiver;
use connect_motion::{HumanoidBone, Quat};

fn main() {
    let mut args = std::env::args().skip(1);
    let path = args.next().expect("recording file");
    let smooth: f32 = args.next().map(|s| s.parse().expect("smooth")).unwrap_or(0.3);
    let data = std::fs::read(&path).expect("read recording");
    let mut packets = Vec::new();
    let mut at = 0;
    while at + 12 <= data.len() {
        let t = f64::from_le_bytes(data[at..at + 8].try_into().unwrap());
        let n = u32::from_le_bytes(data[at + 8..at + 12].try_into().unwrap()) as usize;
        packets.push((t, data[at + 12..at + 12 + n].to_vec()));
        at += 12 + n;
    }
    let end = packets.last().map(|p| p.0).unwrap_or(0.0);
    println!("{} packets over {:.1} s ({:.1}/s), smooth {smooth}", packets.len(), end, packets.len() as f64 / end);

    let bones = [HumanoidBone::Hips, HumanoidBone::Spine, HumanoidBone::Head, HumanoidBone::LeftUpperArm, HumanoidBone::RightLowerArm];
    let dt = 1.0 / 60.0;
    let mut receiver = VmcReceiver::new();
    let mut filter = FrameFilter::new(smooth);
    let mut old_latest: Option<connect_motion::MotionFrame> = None;
    let mut springs: Vec<QuatSpring> = bones.iter().map(|_| QuatSpring::default()).collect();
    let mut old: Vec<Vec<Quat>> = vec![Vec::new(); bones.len()];
    let mut new: Vec<Vec<Quat>> = vec![Vec::new(); bones.len()];
    let mut raw: Vec<Vec<Quat>> = vec![Vec::new(); bones.len()];
    let mut next = 0;
    let mut t = 0.0;
    while t < end {
        t += dt;
        while next < packets.len() && packets[next].0 <= t {
            receiver.feed_packet(&packets[next].1).ok();
            let frame = receiver.frame(packets[next].0);
            old_latest = Some(filter.update(&frame));
            next += 1;
        }
        let Some(latest) = &old_latest else { continue };
        let now = receiver.frame(t);
        for (i, bone) in bones.iter().enumerate() {
            let (Some(o), Some(r)) = (latest.pose.get(*bone), now.pose.get(*bone)) else { continue };
            old[i].push(o);
            raw[i].push(r);
            new[i].push(springs[i].step(r, smooth, dt as f32));
        }
    }

    // Per drawn frame: how far the bone turned. "held" = frames that did not
    // move at all while the bone was moving overall; "jerk" = RMS change of
    // that step from one frame to the next (what reads as shaking).
    let stats = |q: &[Quat]| {
        let steps: Vec<f32> = q.windows(2).map(|p| angle_between(p[0], p[1]).to_degrees()).collect();
        let held = steps.iter().filter(|s| **s < 1e-4).count() as f32 / steps.len().max(1) as f32;
        let jerk = (steps.windows(2).map(|p| (p[1] - p[0]).powi(2)).sum::<f32>() / steps.len().max(2) as f32).sqrt();
        let mean = steps.iter().sum::<f32>() / steps.len().max(1) as f32;
        (held * 100.0, jerk, mean)
    };
    println!("{:<14} {:>22} {:>22} {:>22}", "bone", "raw held% / jerk°", "old held% / jerk°", "new held% / jerk°");
    for (i, bone) in bones.iter().enumerate() {
        let (rh, rj, _) = stats(&raw[i]);
        let (oh, oj, _) = stats(&old[i]);
        let (nh, nj, _) = stats(&new[i]);
        println!("{:<14} {:>12.0}% {:>8.3} {:>12.0}% {:>8.3} {:>12.0}% {:>8.3}", format!("{bone:?}"), rh, rj, oh, oj, nh, nj);
    }
}
