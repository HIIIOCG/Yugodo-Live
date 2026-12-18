//! Timestamped samples of the facial signal. Playback affects only the capture preview.
use connect_motion::{ArkitBlendShape, ExpressionKey, HumanoidBone, MotionFrame};
use glam::Quat;
use serde::{Deserialize, Serialize};
use std::{
    io::Write,
    path::{Path, PathBuf},
    time::{Duration, Instant, SystemTime},
};

const LIMIT: Duration = Duration::from_secs(30);
const MAX_FRAMES: usize = 3600;
const BONES: [HumanoidBone; 3] = [
    HumanoidBone::Head,
    HumanoidBone::LeftEye,
    HumanoidBone::RightEye,
];

#[derive(Clone, Serialize, Deserialize)]
struct Frame {
    ms: u32,
    weights: Vec<f32>,
    rotations: [Option<[f32; 4]>; 3],
}

impl Frame {
    fn capture(ms: u32, motion: &MotionFrame) -> Self {
        Self {
            ms,
            weights: ArkitBlendShape::ALL
                .iter()
                .map(|s| {
                    motion
                        .expressions
                        .get(&ExpressionKey::Arkit(*s))
                        .unwrap_or(0.0)
                })
                .collect(),
            rotations: BONES.map(|bone| motion.pose.get(bone).map(|q| q.to_array())),
        }
    }
    fn motion(&self) -> MotionFrame {
        let mut motion = MotionFrame::new(self.ms as f64 / 1000.0);
        for (&shape, &weight) in ArkitBlendShape::ALL.iter().zip(&self.weights) {
            motion.expressions.set(shape, weight);
        }
        for (bone, rotation) in BONES.into_iter().zip(self.rotations) {
            if let Some(q) = rotation {
                motion.pose.set(bone, Quat::from_array(q));
            }
        }
        motion
    }
}

#[derive(Clone, Default)]
pub(crate) struct Recorder {
    frames: Vec<Frame>,
    started: Option<Instant>,
    playing: Option<Instant>,
    duration_ms: u32,
}
#[derive(Serialize)]
pub(crate) struct Status {
    pub recording: bool,
    pub playing: bool,
    pub frames: usize,
    pub duration_ms: u32,
}
impl Recorder {
    pub fn start(&mut self, now: Instant) {
        if self.started.is_none() {
            *self = Self {
                started: Some(now),
                ..Self::default()
            };
        }
    }
    pub fn stop(&mut self, now: Instant) {
        if let Some(t) = self.started.take() {
            self.duration_ms = now.saturating_duration_since(t).min(LIMIT).as_millis() as u32;
        }
        self.playing = None;
    }
    pub fn push(&mut self, now: Instant, frame: &MotionFrame) {
        if let Some(t) = self.started {
            let elapsed = now.saturating_duration_since(t);
            if elapsed >= LIMIT || self.frames.len() >= MAX_FRAMES {
                self.stop(now);
            } else {
                self.frames
                    .push(Frame::capture(elapsed.as_millis() as u32, frame));
            }
        }
    }
    pub fn play(&mut self, now: Instant) -> bool {
        if self.started.is_some() || self.frames.is_empty() {
            return false;
        }
        self.playing = Some(now);
        true
    }
    pub fn status(&mut self, now: Instant) -> Status {
        if self.started.is_some_and(|t| now.duration_since(t) >= LIMIT) {
            self.stop(now);
        }
        if self
            .playing
            .is_some_and(|t| now.duration_since(t).as_millis() > self.duration_ms as u128)
        {
            self.playing = None;
        }
        Status {
            recording: self.started.is_some(),
            playing: self.playing.is_some(),
            frames: self.frames.len(),
            duration_ms: self.started.map_or(self.duration_ms, |t| {
                now.duration_since(t).as_millis() as u32
            }),
        }
    }
    /// Outer None means live mode. Inner None is a gap in the recorded input.
    pub fn replay(&mut self, now: Instant) -> Option<Option<MotionFrame>> {
        if !self.status(now).playing {
            return None;
        }
        let ms = now.duration_since(self.playing?).as_millis() as u32;
        let count = self.frames.partition_point(|f| f.ms <= ms);
        Some(
            count
                .checked_sub(1)
                .map(|i| &self.frames[i])
                .filter(|f| ms - f.ms < 500)
                .map(Frame::motion),
        )
    }
    /// Reload a saved take through Yugodo's existing face-recording source.
    pub fn read(text: &str) -> Result<(Vec<MotionFrame>, Duration), String> {
        #[derive(Deserialize)]
        struct File {
            format: String,
            duration_ms: u32,
            shapes: Vec<String>,
            bones: Vec<String>,
            frames: Vec<Frame>,
        }
        let file: File = serde_json::from_str(text).map_err(|e| e.to_string())?;
        if file.format != "yugodo-face-take-1"
            || file.frames.is_empty()
            || file.frames.len() > MAX_FRAMES
            || file
                .shapes
                .iter()
                .map(String::as_str)
                .ne(ArkitBlendShape::ALL.iter().map(|s| s.name()))
            || file.bones != ["head", "leftEye", "rightEye"]
            || file.duration_ms > LIMIT.as_millis() as u32
        {
            return Err("invalid face recording header".into());
        }
        let mut previous = 0;
        for f in &file.frames {
            if f.ms < previous
                || f.ms > file.duration_ms
                || f.weights.len() != file.shapes.len()
                || f.weights.iter().any(|w| !(0.0..=1.0).contains(w))
                || f.rotations
                    .iter()
                    .flatten()
                    .any(|q| (Quat::from_array(*q).length_squared() - 1.0).abs() > 0.01)
            {
                return Err("invalid face recording sample".into());
            }
            previous = f.ms;
        }
        Ok((
            file.frames.iter().map(Frame::motion).collect(),
            Duration::from_millis(file.duration_ms.max(1) as u64),
        ))
    }
    pub fn save(&self, directory: &Path) -> Result<PathBuf, String> {
        if self.started.is_some() || self.frames.is_empty() {
            return Err("no completed recording".into());
        }
        let stamp = SystemTime::now()
            .duration_since(SystemTime::UNIX_EPOCH)
            .unwrap_or_default()
            .as_nanos();
        let dest = directory.join(format!("face-{stamp}.json"));
        let data = serde_json::to_vec(&serde_json::json!({
            "format":"yugodo-face-take-1", "duration_ms":self.duration_ms,
            "shapes":ArkitBlendShape::ALL.iter().map(|s|s.name()).collect::<Vec<_>>(),
            "bones":["head","leftEye","rightEye"], "frames":self.frames
        }))
        .map_err(|e| e.to_string())?;
        std::fs::create_dir_all(directory).map_err(|e| e.to_string())?;
        let mut file = std::fs::File::create_new(&dest).map_err(|e| e.to_string())?;
        if let Err(e) = file.write_all(&data).and_then(|_| file.sync_all()) {
            drop(file);
            let _ = std::fs::remove_file(&dest);
            return Err(e.to_string());
        }
        Ok(dest)
    }
}
#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn take_preserves_input_pose_timing_and_signal_gaps() {
        let start = Instant::now();
        let at = |ms| start + Duration::from_millis(ms);
        let mut rec = Recorder::default();
        assert!(!rec.play(start));
        rec.start(start);
        let mut input = MotionFrame::new(0.0);
        input.expressions.set(ArkitBlendShape::JawOpen, 0.91);
        let eye = Quat::from_rotation_y(0.3);
        input.pose.set(HumanoidBone::LeftEye, eye);
        rec.push(at(50), &input);
        input.expressions.set(ArkitBlendShape::JawOpen, 0.4);
        rec.push(at(850), &input);
        rec.stop(at(1000));
        assert!(rec.play(at(2000)));
        assert!(rec.replay(at(2001)).unwrap().is_none());
        let first = rec.replay(at(2050)).unwrap().unwrap();
        assert_eq!(
            first
                .expressions
                .get(&ExpressionKey::Arkit(ArkitBlendShape::JawOpen)),
            Some(0.91)
        );
        assert_eq!(first.pose.get(HumanoidBone::LeftEye), Some(eye));
        assert!(rec.replay(at(2550)).unwrap().is_none());
        assert!(rec.replay(at(2850)).unwrap().is_some());
        assert!(rec.replay(at(3001)).is_none());
        let stamp = SystemTime::now()
            .duration_since(SystemTime::UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let dir =
            std::env::temp_dir().join(format!("yugodo-take-test-{}-{stamp}", std::process::id()));
        let path = rec.save(&dir).unwrap();
        let saved = std::fs::read_to_string(&path).unwrap();
        std::fs::remove_file(path).unwrap();
        std::fs::remove_dir(dir).unwrap();
        let (frames, duration) = Recorder::read(&saved).unwrap();
        assert_eq!(duration, Duration::from_secs(1));
        assert_eq!(frames.len(), 2);
        assert_eq!(frames[0].pose.get(HumanoidBone::LeftEye), Some(eye));
        assert_eq!(
            frames[1]
                .expressions
                .get(&ExpressionKey::Arkit(ArkitBlendShape::JawOpen)),
            Some(0.4)
        );
        assert!(Recorder::read(&saved.replace("jawOpen", "invalid")).is_err());
    }

    #[test]
    fn recording_expires_when_the_sender_stops() {
        let start = Instant::now();
        let mut rec = Recorder::default();
        rec.start(start);
        let status = rec.status(start + LIMIT);
        assert!(!status.recording);
        assert_eq!(status.duration_ms, 30_000);
        assert_eq!(status.frames, 0);
        assert!(!rec.play(start + LIMIT));
    }
}
