//! Webcam body tracking prototype.
//!
//! Frame in (from a video file standing in for a webcam), standard VRM motion
//! out: MediaPipe BlazePose and hand landmark models run through ONNX Runtime
//! (CPU), landmarks are solved into a [`connect_motion::HumanoidPose`]
//! (upper body and fingers), then smoothed with the One Euro filter.

pub mod detect;
pub mod draw;
pub mod hand;
pub mod image_ops;
pub mod infer;
pub mod jitter;
pub mod pose;
pub mod report;
pub mod smooth;
pub mod solve;
pub mod video;

use std::path::Path;
use std::time::Instant;

use connect_motion::continuity::Continuity;
use connect_motion::one_euro::FrameFilter;
use connect_motion::{MotionFrame, Quat};
use ort::environment::Environment;

use crate::hand::{HandLandmarks, HandTracker};
use crate::image_ops::Frame;
use crate::infer::Result;
use crate::pose::{PoseLandmarks, PoseTracker};
use crate::solve::{BodyInput, Features, HandInput, SolveOptions, Solver, pose_index};

/// What the models saw in one frame.
#[derive(Clone, Debug, Default)]
pub struct Observation {
    pub pose: Option<PoseLandmarks>,
    /// Hands assigned to the person's left / right wrist.
    pub left_hand: Option<HandLandmarks>,
    pub right_hand: Option<HandLandmarks>,
    /// Hands found but not near either wrist.
    pub unassigned_hands: usize,
}

/// Per-frame timings in milliseconds.
#[derive(Clone, Copy, Debug, Default)]
pub struct Timing {
    /// `None` when tracking reused the previous crop.
    pub person_detector_ms: Option<f64>,
    pub pose_landmark_ms: f64,
    pub palm_detector_ms: f64,
    pub hand_landmark_ms: f64,
    pub solve_ms: f64,
    pub total_ms: f64,
}

/// Confidence summary of one frame, 0..1 each (0 when absent).
#[derive(Clone, Copy, Debug, Default)]
pub struct Confidence {
    pub pose: f32,
    /// Mean visibility of shoulders, elbows and wrists.
    pub arms: f32,
    pub left_hand: f32,
    pub right_hand: f32,
}

/// Everything produced for one frame.
#[derive(Clone, Debug)]
pub struct FrameResult {
    pub observation: Observation,
    /// Solved pose before smoothing.
    pub raw: MotionFrame,
    /// After the One Euro filter and (when on) the continuity stage: the
    /// tracker's output.
    pub smoothed: MotionFrame,
    pub timing: Timing,
    pub confidence: Confidence,
}

pub struct Tracker {
    pub pose: PoseTracker,
    pub hands: HandTracker,
    pub solver: Solver,
    pub filter: FrameFilter,
    /// Occlusion hold and re-appearance transitions; `None` to switch off.
    pub continuity: Option<Continuity>,
    /// Track hands at all (they cost a second pair of models).
    pub fingers: bool,
    /// Smooth landmarks before solving (and the pose crop); see [`smooth`].
    pub smooth_landmarks: bool,
    pose_world: smooth::LandmarkSmoother,
    pose_image: smooth::LandmarkSmoother,
    /// Person's left, right hand.
    hand_world: [smooth::LandmarkSmoother; 2],
    hand_image: [smooth::LandmarkSmoother; 2],
}

/// Every improvement over the first version, switchable for comparisons.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Improvements {
    pub solver: Features,
    pub continuity: bool,
    pub identity_lock: bool,
    /// Landmark and crop smoothing before the solver.
    pub landmark_smoothing: bool,
}

impl Default for Improvements {
    fn default() -> Self {
        Self {
            solver: Features::default(),
            continuity: true,
            identity_lock: true,
            landmark_smoothing: true,
        }
    }
}

impl Improvements {
    /// The first version.
    pub fn baseline() -> Self {
        Self {
            solver: Features::baseline(),
            continuity: false,
            identity_lock: false,
            landmark_smoothing: false,
        }
    }
}

fn ms(start: Instant) -> f64 {
    start.elapsed().as_secs_f64() * 1000.0
}

impl Tracker {
    /// Load the four models from `models` (the folder with `SOURCES.md`).
    pub fn load(
        environment: &Environment,
        models: &Path,
        threads: usize,
        smooth: f32,
    ) -> Result<Self> {
        Ok(Self {
            pose: PoseTracker::load(environment, models, threads)?,
            hands: HandTracker::load(environment, models, threads)?,
            solver: Solver::default(),
            filter: FrameFilter::new(smooth),
            continuity: Some(Continuity::default()),
            fingers: true,
            smooth_landmarks: true,
            pose_world: smooth::LandmarkSmoother::new(smooth::OneEuro::POSE_WORLD),
            pose_image: smooth::LandmarkSmoother::new(smooth::OneEuro::POSE_IMAGE),
            hand_world: std::array::from_fn(|_| smooth::LandmarkSmoother::new(smooth::OneEuro::HAND_WORLD)),
            hand_image: std::array::from_fn(|_| smooth::LandmarkSmoother::new(smooth::OneEuro::HAND_IMAGE)),
        })
    }

    /// Switch improvements on or off (call before the first frame).
    pub fn set_improvements(&mut self, improvements: Improvements) {
        self.solver = Solver::new(SolveOptions {
            features: improvements.solver,
            ..self.solver.options
        });
        self.continuity = improvements.continuity.then(Continuity::default);
        self.pose.identity_lock = improvements.identity_lock;
        self.pose.smooth_roi = improvements.landmark_smoothing;
        self.hands.smooth_roi = improvements.landmark_smoothing;
        self.smooth_landmarks = improvements.landmark_smoothing;
    }

    /// Smooth the observation's landmarks in place (see [`smooth`]).
    fn smooth_observation(&mut self, observation: &mut Observation, frame: &Frame, time: f64) {
        let scale = frame.width.max(frame.height).max(1) as f32;
        match &mut observation.pose {
            Some(pose) => {
                let visibility = pose.visibility.clone();
                self.pose_world.apply(&mut pose.world, Some(&visibility), 1.0, time);
                // Picture points: the first 33 have a visibility, the
                // alignment points after them do not (full cutoff).
                self.pose_image.apply(&mut pose.image, Some(&visibility), scale, time);
            }
            None => {
                self.pose_world.reset();
                self.pose_image.reset();
            }
        }
        for (i, hand) in [&mut observation.left_hand, &mut observation.right_hand].into_iter().enumerate() {
            match hand {
                Some(hand) => {
                    self.hand_world[i].apply(&mut hand.world, None, 1.0, time);
                    self.hand_image[i].apply(&mut hand.image, None, scale, time);
                }
                None => {
                    self.hand_world[i].reset();
                    self.hand_image[i].reset();
                }
            }
        }
    }

    /// Match hands to the pose's wrists: each hand goes to the nearer wrist
    /// if it is within one hand-crop size; a side keeps its best hand.
    fn assign(
        pose: &PoseLandmarks,
        hands: Vec<HandLandmarks>,
        frame: &Frame,
        observation: &mut Observation,
    ) {
        for hand in hands {
            let wrist = hand.image[0].truncate();
            // A wrist outside the picture gives an unreliable hand frame (the
            // model has to guess the palm's orientation).
            if wrist.x < 0.0
                || wrist.y < 0.0
                || wrist.x >= frame.width as f32
                || wrist.y >= frame.height as f32
            {
                observation.unassigned_hands += 1;
                continue;
            }
            let distance = |i: usize| (pose.image[i].truncate() - wrist).length();
            let (left, right) = (
                distance(pose_index::LEFT_WRIST),
                distance(pose_index::RIGHT_WRIST),
            );
            let (side_slot, nearest) = if left <= right {
                (&mut observation.left_hand, left)
            } else {
                (&mut observation.right_hand, right)
            };
            if nearest > hand.roi.side {
                observation.unassigned_hands += 1;
                continue;
            }
            if side_slot
                .as_ref()
                .is_none_or(|kept| kept.score < hand.score)
            {
                if side_slot.is_some() {
                    observation.unassigned_hands += 1;
                }
                *side_slot = Some(hand);
            } else {
                observation.unassigned_hands += 1;
            }
        }
    }

    /// Process one frame taken at `timestamp` seconds.
    pub fn process(&mut self, frame: &Frame, timestamp: f64) -> Result<FrameResult> {
        let start = Instant::now();
        let mut timing = Timing::default();
        let mut observation = Observation::default();

        let (pose, pose_timing) = self.pose.process(frame, timestamp)?;
        timing.person_detector_ms = pose_timing.detector_ms;
        timing.pose_landmark_ms = pose_timing.landmark_ms;
        if self.fingers {
            let (hands, hand_timing) = self.hands.process(frame, timestamp)?;
            timing.palm_detector_ms = hand_timing.palm_ms;
            timing.hand_landmark_ms = hand_timing.landmark_ms;
            match &pose {
                Some(p) => Self::assign(p, hands, frame, &mut observation),
                None => observation.unassigned_hands = hands.len(),
            }
        }
        observation.pose = pose;
        if self.smooth_landmarks {
            self.smooth_observation(&mut observation, frame, timestamp);
        }

        let solve_start = Instant::now();
        let mut raw = MotionFrame::new(timestamp);
        let mut confidence = Confidence::default();
        let body = observation.pose.as_ref().map(|pose| {
            confidence.pose = pose.score;
            let arms = [11, 12, 13, 14, 15, 16];
            confidence.arms =
                arms.iter().map(|i| pose.visibility[*i]).sum::<f32>() / arms.len() as f32;
            BodyInput {
                world: &pose.world,
                visibility: &pose.visibility,
            }
        });
        fn hand_input(hand: &Option<HandLandmarks>) -> Option<HandInput<'_>> {
            hand.as_ref().map(|h| HandInput { world: &h.world })
        }
        raw.pose = self.solver.solve(
            body.as_ref(),
            hand_input(&observation.left_hand),
            hand_input(&observation.right_hand),
            timestamp,
        );
        if observation.pose.is_some() {
            confidence.left_hand = observation.left_hand.as_ref().map_or(0.0, |h| h.score);
            confidence.right_hand = observation.right_hand.as_ref().map_or(0.0, |h| h.score);
        }
        let filtered = self.filter.update(&raw);
        let smoothed = match &mut self.continuity {
            Some(continuity) => continuity.update(&filtered),
            None => filtered,
        };
        timing.solve_ms = ms(solve_start);
        timing.total_ms = ms(start);
        Ok(FrameResult {
            observation,
            raw,
            smoothed,
            timing,
            confidence,
        })
    }
}

/// Facing check used against flips: the chest's forward axis should point
/// at the camera (+Z) for a person facing it.
pub fn chest_forward(frame: &MotionFrame) -> Option<f32> {
    use connect_motion::HumanoidBone as B;
    let spine = frame.pose.get(B::Spine)?;
    let get = |b: B| frame.pose.get(b).unwrap_or(Quat::IDENTITY);
    Some((get(B::Hips) * spine * get(B::Chest) * get(B::UpperChest) * connect_motion::Vec3::Z).z)
}
