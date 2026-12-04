//! Running the tracker over a whole video and summarising the numbers.

use std::collections::BTreeMap;
use std::fmt::Write as _;
use std::path::{Path, PathBuf};

use connect_motion::coords::angle_between;
use connect_motion::{HumanoidBone, MotionFrame, Quat};

use crate::infer::{Result, init};
use crate::video::VideoReader;
use crate::{Improvements, Observation, Tracker, chest_forward, draw};

/// Longest side frames are decoded at.
pub const DECODE_MAX_SIDE: u32 = 720;
/// Frames watched after a bone returns (about 0.2 s at 30 fps).
pub const RETURN_WINDOW: usize = 6;
/// Frames saved as overlays (those that exist).
pub const OVERLAY_EVERY: usize = 45;

#[derive(Clone, Debug)]
pub struct RunOptions {
    pub video: PathBuf,
    pub models: PathBuf,
    /// ONNX Runtime library; `None` looks in `ORT_DYLIB_PATH`, then `runtime/`.
    pub ort: Option<PathBuf>,
    pub out: PathBuf,
    pub smooth: f32,
    pub threads: usize,
    pub fingers: bool,
    pub save_overlays: bool,
    /// Extra frame indices to save as overlays.
    pub extra_overlays: Vec<usize>,
    pub improvements: Improvements,
    /// Keep every frame's output and observation in the summary.
    pub keep_frames: bool,
}

impl RunOptions {
    /// Defaults relative to the crate folder.
    pub fn defaults(root: &Path) -> Self {
        Self {
            video: root.join("../samples/bim-pahang/BIM_Pahang.webm"),
            models: root.join("models"),
            ort: None,
            out: root.join("target/verify"),
            smooth: 0.5,
            threads: 4,
            fingers: true,
            save_overlays: true,
            extra_overlays: Vec::new(),
            improvements: Improvements::default(),
            keep_frames: false,
        }
    }
}

/// File name of the ONNX Runtime library on this platform.
pub fn ort_library_name() -> &'static str {
    if cfg!(windows) {
        "onnxruntime.dll"
    } else if cfg!(target_os = "macos") {
        "libonnxruntime.dylib"
    } else {
        "libonnxruntime.so"
    }
}

/// Where the ONNX Runtime library is expected, if it exists.
pub fn find_ort(explicit: Option<&Path>, root: &Path) -> Option<PathBuf> {
    let candidates = [
        explicit.map(Path::to_path_buf),
        std::env::var_os("ORT_DYLIB_PATH").map(PathBuf::from),
        Some(root.join("runtime").join(ort_library_name())),
    ];
    candidates.into_iter().flatten().find(|p| p.is_file())
}

/// Timing statistics in milliseconds.
#[derive(Clone, Debug, Default)]
pub struct Stats {
    pub count: usize,
    pub mean: f64,
    pub p50: f64,
    pub p95: f64,
    pub max: f64,
}

impl Stats {
    fn of(mut values: Vec<f64>) -> Self {
        if values.is_empty() {
            return Self::default();
        }
        values.sort_by(f64::total_cmp);
        let at = |q: f64| values[((values.len() - 1) as f64 * q).round() as usize];
        Self {
            count: values.len(),
            mean: values.iter().sum::<f64>() / values.len() as f64,
            p50: at(0.5),
            p95: at(0.95),
            max: *values.last().unwrap_or(&0.0),
        }
    }
}

#[derive(Clone, Debug, Default)]
pub struct Summary {
    pub video: String,
    pub frame_size: (u32, u32),
    pub fps: f64,
    pub frames: usize,
    pub pose_frames: usize,
    pub person_detector_runs: u64,
    pub left_hand_frames: usize,
    pub right_hand_frames: usize,
    pub unassigned_hands: usize,
    pub mean_pose_confidence: f32,
    pub mean_arm_visibility: f32,
    pub timing: BTreeMap<&'static str, Stats>,
    /// Frames whose chest faced away from the camera.
    pub chest_away_frames: usize,
    /// Largest frame-to-frame rotation of any bone after smoothing, degrees.
    pub max_jump_deg: f32,
    pub max_jump_bone: String,
    /// Frame-to-frame rotations above 45 degrees after smoothing.
    pub jumps_over_45: usize,
    /// Same, before smoothing.
    pub raw_max_jump_deg: f32,
    /// Where the raw maximum happened.
    pub raw_max_jump_at: (usize, String),
    /// Raw (before smoothing) turns above 45 degrees: (frame, bone, degrees).
    pub raw_big_jumps: Vec<(usize, String, f32)>,
    /// Every smoothed jump above 45 degrees: (frame, bone, degrees).
    pub big_jumps: Vec<(usize, String, f32)>,
    /// Bones coming back after frames without data: (frame, bone, largest
    /// turn of the output between consecutive frames over the return frame
    /// and the next [`RETURN_WINDOW`] - 1 frames; the first is measured from
    /// the last output before the gap).
    pub reappear_events: Vec<(usize, String, f32)>,
    pub overlays: Vec<PathBuf>,
    /// Every frame's output and observation (only with `keep_frames`).
    pub outputs: Vec<MotionFrame>,
    pub observations: Vec<Observation>,
}

impl Summary {
    /// (count, mean degrees, max degrees) of [`Summary::reappear_events`].
    pub fn reappear_stats(&self) -> (usize, f32, f32) {
        let n = self.reappear_events.len();
        let sum: f32 = self.reappear_events.iter().map(|e| e.2).sum();
        let max = self.reappear_events.iter().map(|e| e.2).fold(0.0, f32::max);
        (n, if n == 0 { 0.0 } else { sum / n as f32 }, max)
    }

    pub fn pose_rate(&self) -> f64 {
        self.pose_frames as f64 / self.frames.max(1) as f64
    }

    /// Human-readable report.
    pub fn text(&self) -> String {
        let mut s = String::new();
        let rate = |n: usize| 100.0 * n as f64 / self.frames.max(1) as f64;
        let _ = writeln!(
            s,
            "video        {} ({}x{} decoded, {:.2} fps)",
            self.video, self.frame_size.0, self.frame_size.1, self.fps
        );
        let _ = writeln!(s, "frames       {}", self.frames);
        let _ = writeln!(
            s,
            "pose found   {} ({:.1}%), person detector ran {} times",
            self.pose_frames,
            rate(self.pose_frames),
            self.person_detector_runs
        );
        let _ = writeln!(
            s,
            "left hand    {} ({:.1}%)",
            self.left_hand_frames,
            rate(self.left_hand_frames)
        );
        let _ = writeln!(
            s,
            "right hand   {} ({:.1}%)",
            self.right_hand_frames,
            rate(self.right_hand_frames)
        );
        let _ = writeln!(s, "unassigned hands {}", self.unassigned_hands);
        let _ = writeln!(
            s,
            "confidence   pose {:.3}, arm visibility {:.3}",
            self.mean_pose_confidence, self.mean_arm_visibility
        );
        let _ = writeln!(s, "timing (ms)  count   mean    p50    p95    max");
        for (name, t) in &self.timing {
            let _ = writeln!(
                s,
                "  {name:<18} {:>5} {:>6.2} {:>6.2} {:>6.2} {:>6.2}",
                t.count, t.mean, t.p50, t.p95, t.max
            );
        }
        let _ = writeln!(
            s,
            "flips        chest facing away in {} frames",
            self.chest_away_frames
        );
        let _ = writeln!(
            s,
            "jumps        smoothed max {:.1} deg ({}), {} over 45 deg; raw max {:.1} deg",
            self.max_jump_deg, self.max_jump_bone, self.jumps_over_45, self.raw_max_jump_deg
        );
        let (count, mean, max) = self.reappear_stats();
        let _ = writeln!(
            s,
            "reappearing  {count} bone returns, turn on return mean {mean:.1} deg, max {max:.1} deg"
        );
        for (frame, bone, degrees) in &self.big_jumps {
            let _ = writeln!(s, "  jump at frame {frame}: {bone} {degrees:.1} deg");
        }
        for path in &self.overlays {
            let _ = writeln!(s, "overlay      {}", path.display());
        }
        s
    }

    /// The same numbers as JSON.
    pub fn json(&self) -> String {
        let mut s = String::from("{\n");
        let _ = writeln!(s, "  \"video\": {:?},", self.video);
        let _ = writeln!(
            s,
            "  \"frame_size\": [{}, {}],",
            self.frame_size.0, self.frame_size.1
        );
        let _ = writeln!(s, "  \"fps\": {:.3},", self.fps);
        let _ = writeln!(s, "  \"frames\": {},", self.frames);
        let _ = writeln!(s, "  \"pose_frames\": {},", self.pose_frames);
        let _ = writeln!(s, "  \"pose_rate\": {:.4},", self.pose_rate());
        let _ = writeln!(
            s,
            "  \"person_detector_runs\": {},",
            self.person_detector_runs
        );
        let _ = writeln!(s, "  \"left_hand_frames\": {},", self.left_hand_frames);
        let _ = writeln!(s, "  \"right_hand_frames\": {},", self.right_hand_frames);
        let _ = writeln!(s, "  \"unassigned_hands\": {},", self.unassigned_hands);
        let _ = writeln!(
            s,
            "  \"mean_pose_confidence\": {:.4},",
            self.mean_pose_confidence
        );
        let _ = writeln!(
            s,
            "  \"mean_arm_visibility\": {:.4},",
            self.mean_arm_visibility
        );
        let _ = writeln!(s, "  \"timing_ms\": {{");
        let entries: Vec<String> = self
            .timing
            .iter()
            .map(|(k, t)| format!("    \"{k}\": {{\"count\": {}, \"mean\": {:.3}, \"p50\": {:.3}, \"p95\": {:.3}, \"max\": {:.3}}}", t.count, t.mean, t.p50, t.p95, t.max))
            .collect();
        let _ = writeln!(s, "{}", entries.join(",\n"));
        let _ = writeln!(s, "  }},");
        let _ = writeln!(s, "  \"chest_away_frames\": {},", self.chest_away_frames);
        let _ = writeln!(s, "  \"max_jump_deg\": {:.2},", self.max_jump_deg);
        let _ = writeln!(s, "  \"max_jump_bone\": {:?},", self.max_jump_bone);
        let _ = writeln!(s, "  \"jumps_over_45\": {},", self.jumps_over_45);
        let _ = writeln!(s, "  \"raw_max_jump_deg\": {:.2},", self.raw_max_jump_deg);
        let (count, mean, max) = self.reappear_stats();
        let _ = writeln!(s, "  \"reappear_count\": {count},");
        let _ = writeln!(s, "  \"reappear_mean_deg\": {mean:.2},");
        let _ = writeln!(s, "  \"reappear_max_deg\": {max:.2}");
        s.push_str("}\n");
        s
    }
}

/// Run the whole pipeline over `options.video`.
pub fn run(options: &RunOptions) -> Result<Summary> {
    let root = Path::new(env!("CARGO_MANIFEST_DIR"));
    let dylib = find_ort(options.ort.as_deref(), root).ok_or_else(|| {
        format!(
            "ONNX Runtime library not found: pass --ort, set ORT_DYLIB_PATH, or put {} in {}",
            ort_library_name(),
            root.join("runtime").display()
        )
    })?;
    let environment = init(&dylib)?;
    let mut tracker = Tracker::load(
        environment,
        &options.models,
        options.threads,
        options.smooth,
    )?;
    tracker.fingers = options.fingers;
    tracker.set_improvements(options.improvements);
    let mut video = VideoReader::open(&options.video, DECODE_MAX_SIDE)?;
    if options.save_overlays {
        std::fs::create_dir_all(&options.out)?;
    }

    let mut summary = Summary {
        video: options
            .video
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_default(),
        frame_size: (video.width, video.height),
        fps: video.fps,
        ..Summary::default()
    };
    let mut timings: BTreeMap<&'static str, Vec<f64>> = BTreeMap::new();
    let mut previous: Option<(connect_motion::MotionFrame, connect_motion::MotionFrame)> = None;
    let (mut confidence_sum, mut arm_sum) = (0.0f32, 0.0f32);
    // Per bone: last output ever produced, and whether the raw solve had it.
    let mut last_output: BTreeMap<HumanoidBone, Quat> = BTreeMap::new();
    let mut raw_present: BTreeMap<HumanoidBone, bool> = BTreeMap::new();
    // Open return windows: bone -> (event index, frames left).
    let mut windows: BTreeMap<HumanoidBone, (usize, usize)> = BTreeMap::new();

    while let Some(frame) = video.next_frame()? {
        let index = summary.frames;
        let result = tracker.process(&frame, index as f64 / video.fps)?;
        summary.frames += 1;
        let t = &result.timing;
        let mut record = |name: &'static str, v: f64| timings.entry(name).or_default().push(v);
        record("total", t.total_ms);
        record("pose_landmark", t.pose_landmark_ms);
        if let Some(d) = t.person_detector_ms {
            record("person_detector", d);
        }
        if tracker.fingers {
            record("palm_detector", t.palm_detector_ms);
            record("hand_landmarks", t.hand_landmark_ms);
        }
        record("solve_and_filter", t.solve_ms);

        let observation = &result.observation;
        if observation.pose.is_some() {
            summary.pose_frames += 1;
            confidence_sum += result.confidence.pose;
            arm_sum += result.confidence.arms;
        }
        summary.left_hand_frames += observation.left_hand.is_some() as usize;
        summary.right_hand_frames += observation.right_hand.is_some() as usize;
        summary.unassigned_hands += observation.unassigned_hands;
        if chest_forward(&result.smoothed).is_some_and(|z| z <= 0.0) {
            summary.chest_away_frames += 1;
        }
        if let Some((raw_before, smooth_before)) = &previous {
            for bone in HumanoidBone::ALL {
                if let (Some(a), Some(b)) = (
                    smooth_before.pose.get(*bone),
                    result.smoothed.pose.get(*bone),
                ) {
                    let jump = angle_between(a, b).to_degrees();
                    if jump > 45.0 {
                        summary.jumps_over_45 += 1;
                        summary
                            .big_jumps
                            .push((index, bone.name().to_string(), jump));
                    }
                    if jump > summary.max_jump_deg {
                        summary.max_jump_deg = jump;
                        summary.max_jump_bone = bone.name().to_string();
                    }
                }
                if let (Some(a), Some(b)) = (raw_before.pose.get(*bone), result.raw.pose.get(*bone))
                {
                    let jump = angle_between(a, b).to_degrees();
                    if jump > 45.0 {
                        summary
                            .raw_big_jumps
                            .push((index, bone.name().to_string(), jump));
                    }
                    if jump > summary.raw_max_jump_deg {
                        summary.raw_max_jump_deg = jump;
                        summary.raw_max_jump_at = (index, bone.name().to_string());
                    }
                }
            }
        }
        for bone in HumanoidBone::ALL {
            if let Some((event, left)) = windows.get_mut(bone) {
                if let (Some(last), Some(out)) =
                    (last_output.get(bone), result.smoothed.pose.get(*bone))
                {
                    let turn = angle_between(*last, out).to_degrees();
                    let slot = &mut summary.reappear_events[*event].2;
                    *slot = slot.max(turn);
                }
                *left -= 1;
                if *left == 0 {
                    windows.remove(bone);
                }
            }
            let now = result.raw.pose.get(*bone).is_some();
            let before = raw_present.insert(*bone, now).unwrap_or(false);
            if now
                && !before
                && index > 0
                && let (Some(last), Some(out)) =
                    (last_output.get(bone), result.smoothed.pose.get(*bone))
            {
                summary.reappear_events.push((
                    index,
                    bone.name().to_string(),
                    angle_between(*last, out).to_degrees(),
                ));
                windows.insert(
                    *bone,
                    (summary.reappear_events.len() - 1, RETURN_WINDOW - 1),
                );
            }
            if let Some(out) = result.smoothed.pose.get(*bone) {
                last_output.insert(*bone, out);
            }
        }
        if options.save_overlays
            && (index.is_multiple_of(OVERLAY_EVERY) || options.extra_overlays.contains(&index))
        {
            let path = options.out.join(format!("frame_{index:04}.png"));
            draw::save_png(&draw::overlay(&frame, observation), &path)?;
            summary.overlays.push(path);
        }
        if options.keep_frames {
            summary.outputs.push(result.smoothed.clone());
            summary.observations.push(result.observation.clone());
        }
        previous = Some((result.raw, result.smoothed));
    }
    summary.person_detector_runs = tracker.pose.detector_runs;
    summary.mean_pose_confidence = confidence_sum / summary.pose_frames.max(1) as f32;
    summary.mean_arm_visibility = arm_sum / summary.pose_frames.max(1) as f32;
    summary.timing = timings
        .into_iter()
        .map(|(k, v)| (k, Stats::of(v)))
        .collect();
    if options.save_overlays {
        std::fs::write(options.out.join("summary.json"), summary.json())?;
        std::fs::write(options.out.join("summary.txt"), summary.text())?;
    }
    Ok(summary)
}

/// Before/after comparison: one run with [`Improvements::baseline`], one
/// with everything on, side-by-side images and a table.
pub struct Comparison {
    pub before: Summary,
    pub after: Summary,
    pub images: Vec<PathBuf>,
}

impl Comparison {
    pub fn text(&self) -> String {
        let (b, a) = (&self.before, &self.after);
        let (bn, bmean, bmax) = b.reappear_stats();
        let (an, amean, amax) = a.reappear_stats();
        let t = |x: &Summary| x.timing.get("total").map_or(0.0, |t| t.mean);
        let rows = [
            (
                "max turn between frames (smoothed), deg",
                format!("{:.1}", b.max_jump_deg),
                format!("{:.1}", a.max_jump_deg),
            ),
            (
                "turns over 45 deg",
                b.jumps_over_45.to_string(),
                a.jumps_over_45.to_string(),
            ),
            (
                "max turn before smoothing, deg",
                format!("{:.1}", b.raw_max_jump_deg),
                format!("{:.1}", a.raw_max_jump_deg),
            ),
            (
                "raw maximum at (frame, bone)",
                format!("{} {}", b.raw_max_jump_at.0, b.raw_max_jump_at.1),
                format!("{} {}", a.raw_max_jump_at.0, a.raw_max_jump_at.1),
            ),
            ("bone returns after a gap", bn.to_string(), an.to_string()),
            (
                "largest turn/frame within 0.2 s of a return, mean deg",
                format!("{bmean:.1}"),
                format!("{amean:.1}"),
            ),
            (
                "largest turn/frame within 0.2 s of a return, max deg",
                format!("{bmax:.1}"),
                format!("{amax:.1}"),
            ),
            (
                "chest facing away, frames",
                b.chest_away_frames.to_string(),
                a.chest_away_frames.to_string(),
            ),
            (
                "time per frame, mean ms",
                format!("{:.2}", t(b)),
                format!("{:.2}", t(a)),
            ),
        ];
        let mut s = format!("{:<56} {:>22} {:>22}\n", "", "before", "after");
        for (name, x, y) in rows {
            let _ = writeln!(s, "{name:<56} {x:>22} {y:>22}");
        }
        let mut worst: Vec<_> = b.reappear_events.iter().collect();
        worst.sort_by(|x, y| y.2.total_cmp(&x.2));
        let _ = writeln!(s, "\nbefore, largest returns (-> same return after):");
        for (frame, bone, degrees) in worst.iter().take(6) {
            let after = a
                .reappear_events
                .iter()
                .find(|e| e.0 == *frame && e.1 == *bone)
                .map_or(f32::NAN, |e| e.2);
            let _ = writeln!(s, "  frame {frame}: {bone} {degrees:.1} -> {after:.1}");
        }
        let _ = writeln!(s, "\nbefore, turns over 45 deg:");
        for (frame, bone, degrees) in &b.big_jumps {
            let _ = writeln!(s, "  frame {frame}: {bone} {degrees:.1}");
        }
        for (label, summary) in [("before", b), ("after", a)] {
            let _ = writeln!(s, "{label}, raw turns over 45 deg (before smoothing):");
            for (frame, bone, degrees) in &summary.raw_big_jumps {
                let _ = writeln!(s, "  frame {frame}: {bone} {degrees:.1}");
            }
        }
        let _ = writeln!(s, "after, turns over 45 deg:");
        for (frame, bone, degrees) in &a.big_jumps {
            let _ = writeln!(s, "  frame {frame}: {bone} {degrees:.1}");
        }
        for path in &self.images {
            let _ = writeln!(s, "image  {}", path.display());
        }
        s
    }
}

/// Run before and after, write `compare.txt` and `compare_NNNN.png` (video
/// with landmarks | solved skeleton before | after) into `options.out`.
pub fn compare(options: &RunOptions) -> Result<Comparison> {
    let mut before_options = options.clone();
    before_options.improvements = Improvements::baseline();
    before_options.keep_frames = true;
    before_options.save_overlays = false;
    let before = run(&before_options)?;
    let mut after_options = before_options.clone();
    after_options.improvements = Improvements::default();
    let after = run(&after_options)?;

    // Frames to show: the worst returns and jumps before, plus fixed points.
    let mut worst: Vec<&(usize, String, f32)> = before.reappear_events.iter().collect();
    worst.sort_by(|x, y| y.2.total_cmp(&x.2));
    let mut frames: Vec<usize> = worst.iter().map(|e| e.0).take(4).collect();
    frames.extend(before.big_jumps.iter().map(|e| e.0));
    frames.extend([45, 90, 135]);
    frames.extend(options.extra_overlays.iter().copied());
    frames.sort_unstable();
    frames.dedup();
    frames.retain(|f| *f < before.outputs.len().min(after.outputs.len()));

    std::fs::create_dir_all(&options.out)?;
    let mut video = VideoReader::open(&options.video, DECODE_MAX_SIDE)?;
    let mut images = Vec::new();
    let mut index = 0;
    while let Some(frame) = video.next_frame()? {
        if frames.contains(&index) {
            let side = frame.height;
            let image = draw::side_by_side(&[
                draw::overlay(&frame, &after.observations[index]),
                draw::skeleton_panel(&before.outputs[index].pose, side, [220, 60, 60]),
                draw::skeleton_panel(&after.outputs[index].pose, side, [60, 200, 90]),
            ]);
            let path = options.out.join(format!("compare_{index:04}.png"));
            draw::save_png(&image, &path)?;
            images.push(path);
        }
        index += 1;
    }
    let comparison = Comparison {
        before,
        after,
        images,
    };
    std::fs::write(options.out.join("compare.txt"), comparison.text())?;
    Ok(comparison)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn stats_percentiles() {
        let s = Stats::of((1..=100).map(f64::from).collect());
        assert_eq!(s.count, 100);
        assert!((s.mean - 50.5).abs() < 1e-9);
        assert_eq!(s.max, 100.0);
        assert!(s.p50 >= 50.0 && s.p50 <= 51.0);
        assert!(s.p95 >= 95.0 && s.p95 <= 96.0);
        assert_eq!(Stats::of(vec![]).count, 0);
    }
}
