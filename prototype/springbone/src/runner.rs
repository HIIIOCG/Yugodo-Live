//! Fixed-step clock around [`SpringSolver`].
//!
//! Same scheme as Yugo's spring node ("Spring time and diagnostics"):
//! physics always advances in steps of one fixed length, independent of how
//! often the caller updates. Each update adds the real elapsed time to a
//! time debt and runs every step that is due. The driving pose is sampled at
//! update time and interpolated at each internal step; the output rotation is
//! interpolated between the last two steps, which adds one step of latency
//! but hides uneven update timing.

use glam::{Mat4, Quat};

use crate::model::{Skeleton, SpringSetup};
use crate::solver::{JointPose, SetupError, SpringSolver};

/// What to do with the time that exceeds `max_steps_per_update`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Overflow {
    /// Keep it and catch up on later updates (Yugo's behaviour).
    Keep,
    /// Forget it; the simulation runs slower than real time during a stall.
    Drop,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct StepConfig {
    /// Length of one physics step in seconds.
    pub step: f64,
    /// At most this many steps run in one update.
    pub max_steps_per_update: u32,
    pub overflow: Overflow,
    /// Interpolate the output between the last two steps.
    pub interpolate_output: bool,
}

impl Default for StepConfig {
    /// Yugo's values: 1/60 s steps, at most 240 per update, keep the rest.
    fn default() -> Self {
        Self { step: 1.0 / 60.0, max_steps_per_update: 240, overflow: Overflow::Keep, interpolate_output: true }
    }
}

/// Counters for a diagnostics overlay.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct RunnerStats {
    /// Steps run by the last update.
    pub last_steps: u32,
    /// Seconds not yet simulated.
    pub pending: f64,
    /// Steps since the last reset.
    pub total_steps: u64,
    /// Output interpolation factor of the last update (0 = previous step, 1 = latest).
    pub alpha: f32,
}

#[derive(Clone)]
pub struct SpringRunner {
    solver: SpringSolver,
    config: StepConfig,
    /// Pose at the previous update and at the latest update.
    previous_sample: Vec<Mat4>,
    latest_sample: Vec<Mat4>,
    /// Time debt: latest update time minus the time of the last step.
    debt: f64,
    /// Elapsed time between the previous and the latest update.
    sample_span: f64,
    previous_rotations: Vec<Quat>,
    output: Vec<JointPose>,
    stats: RunnerStats,
    reset_pending: bool,
    scratch: Vec<Mat4>,
}

impl SpringRunner {
    pub fn new(skeleton: &Skeleton, setup: &SpringSetup, config: StepConfig) -> Result<Self, SetupError> {
        let solver = SpringSolver::new(skeleton, setup)?;
        let output = solver.poses().collect();
        Ok(Self {
            solver,
            config: StepConfig { step: config.step.max(1.0e-6), ..config },
            previous_sample: Vec::new(),
            latest_sample: Vec::new(),
            debt: 0.0,
            sample_span: 0.0,
            previous_rotations: Vec::new(),
            output,
            stats: RunnerStats::default(),
            reset_pending: true,
            scratch: Vec::new(),
        })
    }

    pub fn config(&self) -> StepConfig {
        self.config
    }

    pub fn solver(&self) -> &SpringSolver {
        &self.solver
    }

    pub fn stats(&self) -> RunnerStats {
        self.stats
    }

    /// Output of the last update: one local rotation per simulated node.
    pub fn poses(&self) -> &[JointPose] {
        &self.output
    }

    /// Discard all motion. The next [`update`](Self::update) restarts from
    /// the pose it is given, with joints at rest and zero velocity.
    pub fn request_reset(&mut self) {
        self.reset_pending = true;
    }

    /// Advance by `elapsed` seconds of real time. `world` is the driving pose
    /// at the end of that time: one world matrix per skeleton node (the
    /// animated body without spring rotations).
    pub fn update(&mut self, world: &[Mat4], elapsed: f64) -> &[JointPose] {
        let elapsed = if elapsed.is_finite() { elapsed.max(0.0) } else { 0.0 };
        if self.reset_pending {
            self.reset_pending = false;
            self.solver.reset(world);
            self.previous_sample = world.to_vec();
            self.latest_sample = world.to_vec();
            self.debt = 0.0;
            self.sample_span = 0.0;
            self.previous_rotations = self.solver.poses().map(|p| p.rotation).collect();
            self.output = self.solver.poses().collect();
            self.stats = RunnerStats::default();
            return &self.output;
        }
        std::mem::swap(&mut self.previous_sample, &mut self.latest_sample);
        self.latest_sample.clear();
        self.latest_sample.extend_from_slice(world);
        self.sample_span = elapsed;
        self.debt += elapsed;

        let step = self.config.step;
        let due = ((self.debt + 1.0e-9) / step).floor();
        let count = due.min(self.config.max_steps_per_update as f64) as u32;
        for k in 1..=count {
            // Time of this step measured back from the latest update.
            let before_latest = self.debt - k as f64 * step;
            let factor = if self.sample_span > 0.0 {
                (1.0 - before_latest / self.sample_span).clamp(0.0, 1.0) as f32
            } else {
                1.0
            };
            interpolate_pose(&self.previous_sample, &self.latest_sample, factor, &mut self.scratch);
            if k == count {
                self.previous_rotations.clear();
                self.previous_rotations.extend(self.solver.poses().map(|p| p.rotation));
            }
            self.solver.step(&self.scratch, step as f32);
        }
        self.debt -= count as f64 * step;
        if self.config.overflow == Overflow::Drop && self.debt >= step {
            self.debt %= step;
        }
        self.debt = self.debt.max(0.0);

        // The latest step sits `debt` seconds before now. Showing the state
        // one step behind now lands between the previous and the latest step,
        // at `debt / step` of the way.
        let alpha = if self.config.interpolate_output { (self.debt / step).clamp(0.0, 1.0) as f32 } else { 1.0 };
        self.output.clear();
        for (pose, previous) in self.solver.poses().zip(self.previous_rotations.iter()) {
            let rotation = if self.config.interpolate_output { previous.slerp(pose.rotation, alpha) } else { pose.rotation };
            self.output.push(JointPose { node: pose.node, rotation });
        }
        if count > 0 {
            self.stats.total_steps += count as u64;
        }
        self.stats.last_steps = count;
        self.stats.pending = self.debt;
        self.stats.alpha = alpha;
        &self.output
    }
}

/// Per-node linear interpolation of translation and scale, spherical of rotation.
fn interpolate_pose(a: &[Mat4], b: &[Mat4], t: f32, out: &mut Vec<Mat4>) {
    out.clear();
    if t >= 1.0 || a.len() != b.len() {
        out.extend_from_slice(b);
        return;
    }
    if t <= 0.0 {
        out.extend_from_slice(a);
        return;
    }
    out.extend(a.iter().zip(b).map(|(ma, mb)| {
        if ma == mb {
            return *mb;
        }
        let (sa, ra, ta) = ma.to_scale_rotation_translation();
        let (sb, rb, tb) = mb.to_scale_rotation_translation();
        Mat4::from_scale_rotation_translation(sa.lerp(sb, t), ra.slerp(rb, t), ta.lerp(tb, t))
    }));
}
