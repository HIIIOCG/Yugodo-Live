//! One physics step of the VRM spring bone algorithm.
//!
//! The update follows three-vrm's `VRMSpringBoneJoint.update` (which in turn
//! follows UniVRM): Verlet integration of each joint's tail in centre space,
//! a pull towards the rest direction, gravity, a length constraint, collider
//! push-out, and finally the joint rotation that points the bone at the tail.

use std::fmt;

use glam::{Mat4, Quat, Vec3};

use crate::model::{ColliderShape, JointParams, Skeleton, SpringSetup, Tail};

/// Output: the local rotation a simulated node should use.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct JointPose {
    pub node: usize,
    pub rotation: Quat,
}

#[derive(Clone, Debug, PartialEq)]
pub enum SetupError {
    /// A joint, tail, centre or collider refers to a node that does not exist.
    NodeOutOfRange { what: &'static str, node: usize },
    /// A spring lists a collider group or a group lists a collider that does not exist.
    IndexOutOfRange { what: &'static str, index: usize },
    /// The same node is simulated by two joints.
    DuplicateJoint { node: usize },
}

impl fmt::Display for SetupError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::NodeOutOfRange { what, node } => write!(f, "{what} refers to missing node {node}"),
            Self::IndexOutOfRange { what, index } => write!(f, "{what} index {index} is out of range"),
            Self::DuplicateJoint { node } => write!(f, "node {node} is simulated by two joints"),
        }
    }
}

impl std::error::Error for SetupError {}

#[derive(Clone, Debug)]
struct JointState {
    node: usize,
    parent: Option<usize>,
    spring: usize,
    params: JointParams,
    /// Rest local transform of the joint node.
    init_local: Mat4,
    init_rotation: Quat,
    /// Tail position in the joint's rest local space.
    child_local: Vec3,
    /// Unit direction of `child_local`.
    axis: Vec3,
    /// Tail positions in centre space (current and previous step).
    current_tail: Vec3,
    previous_tail: Vec3,
    /// Result of the last step.
    rotation: Quat,
}

#[derive(Clone, Debug)]
struct SpringState {
    colliders: Vec<usize>,
    center: Option<usize>,
}

/// The spring bone solver. Holds the per-joint state between steps.
#[derive(Clone, Debug)]
pub struct SpringSolver {
    node_count: usize,
    joints: Vec<JointState>,
    springs: Vec<SpringState>,
    colliders: Vec<(usize, ColliderShape)>,
    /// For every node: the nearest node at or above it that is a joint.
    anchor: Vec<Option<usize>>,
    /// For every node: its joint index, if simulated.
    joint_of_node: Vec<Option<usize>>,
    initialized: bool,
    work: Vec<Mat4>,
}

/// Upper bound on collider push / length passes per joint and step.
pub const COLLISION_PASSES: usize = 8;

fn safe_normalize(v: Vec3, fallback: Vec3) -> Vec3 {
    v.try_normalize().unwrap_or(fallback)
}

impl SpringSolver {
    pub fn new(skeleton: &Skeleton, setup: &SpringSetup) -> Result<Self, SetupError> {
        let n = skeleton.nodes.len();
        let check = |what: &'static str, node: usize| {
            if node < n { Ok(()) } else { Err(SetupError::NodeOutOfRange { what, node }) }
        };
        for c in &setup.colliders {
            check("collider", c.node)?;
        }
        for group in &setup.collider_groups {
            for &c in group {
                if c >= setup.colliders.len() {
                    return Err(SetupError::IndexOutOfRange { what: "collider", index: c });
                }
            }
        }
        let rest_world = skeleton.rest_world();
        let mut joints = Vec::new();
        let mut springs = Vec::new();
        let mut joint_of_node = vec![None; n];
        for (spring_index, spring) in setup.springs.iter().enumerate() {
            if let Some(c) = spring.center {
                check("center", c)?;
            }
            let mut colliders = Vec::new();
            for &g in &spring.collider_groups {
                let group = setup
                    .collider_groups
                    .get(g)
                    .ok_or(SetupError::IndexOutOfRange { what: "collider group", index: g })?;
                for &c in group {
                    if !colliders.contains(&c) {
                        colliders.push(c);
                    }
                }
            }
            springs.push(SpringState { colliders, center: spring.center });
            for joint in &spring.joints {
                check("joint", joint.node)?;
                if joint_of_node[joint.node].is_some() {
                    return Err(SetupError::DuplicateJoint { node: joint.node });
                }
                let node = &skeleton.nodes[joint.node];
                let child_local = match joint.tail {
                    Tail::Node(t) => {
                        check("tail", t)?;
                        rest_world[joint.node].inverse().transform_point3(rest_world[t].w_axis.truncate())
                    }
                    Tail::Offset(v) => v,
                };
                let axis = safe_normalize(child_local, Vec3::Y);
                joint_of_node[joint.node] = Some(joints.len());
                joints.push(JointState {
                    node: joint.node,
                    parent: node.parent.filter(|&p| p < n),
                    spring: spring_index,
                    params: joint.params,
                    init_local: node.local_matrix(),
                    init_rotation: node.rotation,
                    child_local,
                    axis,
                    current_tail: Vec3::ZERO,
                    previous_tail: Vec3::ZERO,
                    rotation: node.rotation,
                });
            }
        }
        // Ancestors before descendants, so every joint sees its parent's new pose.
        let depth = |mut node: usize| {
            let mut d = 0;
            while let Some(p) = skeleton.nodes[node].parent.filter(|&p| p < n) {
                d += 1;
                node = p;
                if d > n {
                    break;
                }
            }
            d
        };
        joints.sort_by_key(|j| depth(j.node));
        for (i, j) in joints.iter().enumerate() {
            joint_of_node[j.node] = Some(i);
        }
        let mut anchor = vec![None; n];
        for (node, slot) in anchor.iter_mut().enumerate() {
            let mut current = Some(node);
            let mut guard = 0;
            while let Some(c) = current {
                if joint_of_node[c].is_some() {
                    *slot = Some(c);
                    break;
                }
                guard += 1;
                if guard > n {
                    break;
                }
                current = skeleton.nodes[c].parent.filter(|&p| p < n);
            }
        }
        Ok(Self {
            node_count: n,
            joints,
            springs,
            colliders: setup.colliders.iter().map(|c| (c.node, c.shape)).collect(),
            anchor,
            joint_of_node,
            initialized: false,
            work: Vec::new(),
        })
    }

    pub fn joint_count(&self) -> usize {
        self.joints.len()
    }

    pub fn node_count(&self) -> usize {
        self.node_count
    }

    pub fn is_initialized(&self) -> bool {
        self.initialized
    }

    /// Simulated nodes, in solve order.
    pub fn joint_nodes(&self) -> impl Iterator<Item = usize> + '_ {
        self.joints.iter().map(|j| j.node)
    }

    /// Current local rotations (rest rotations before the first step).
    pub fn poses(&self) -> impl Iterator<Item = JointPose> + '_ {
        self.joints.iter().map(|j| JointPose { node: j.node, rotation: j.rotation })
    }

    /// Tail world positions of the last step (for debugging and tests).
    pub fn tails_world(&self, world: &[Mat4]) -> Vec<Vec3> {
        self.joints
            .iter()
            .map(|j| self.center_matrix(j.spring, world).transform_point3(j.current_tail))
            .collect()
    }

    /// World matrices after the last step: the input pose with the simulated
    /// rotations applied to joints and everything below them.
    pub fn world_with_result(&self, skeleton: &Skeleton, world: &[Mat4]) -> Vec<Mat4> {
        let mut out = world.to_vec();
        let mut done = vec![false; out.len()];
        for i in 0..out.len() {
            self.result_world(i, skeleton, world, &mut out, &mut done, 0);
        }
        out
    }

    fn result_world(
        &self,
        i: usize,
        skeleton: &Skeleton,
        world: &[Mat4],
        out: &mut [Mat4],
        done: &mut [bool],
        depth: usize,
    ) -> Mat4 {
        if done[i] {
            return out[i];
        }
        let parent = skeleton.nodes[i].parent.filter(|&p| p < out.len());
        let m = if self.anchor.get(i).copied().flatten().is_none() || depth > out.len() {
            world[i]
        } else {
            let parent_world = match parent {
                Some(p) => self.result_world(p, skeleton, world, out, done, depth + 1),
                None => Mat4::IDENTITY,
            };
            let local = match parent {
                Some(p) => world[p].inverse() * world[i],
                None => world[i],
            };
            match self.joint_of_node[i] {
                Some(j) => {
                    let (s, _, t) = local.to_scale_rotation_translation();
                    parent_world * Mat4::from_scale_rotation_translation(s, self.joints[j].rotation, t)
                }
                None => parent_world * local,
            }
        };
        out[i] = m;
        done[i] = true;
        m
    }

    fn center_matrix(&self, spring: usize, world: &[Mat4]) -> Mat4 {
        self.springs[spring].center.map_or(Mat4::IDENTITY, |c| world[c])
    }

    /// World matrix of `node` during a step: joints and nodes below joints
    /// use the newly solved transforms; everything else the input pose.
    fn current_world(&self, node: usize, world: &[Mat4]) -> Mat4 {
        match self.anchor[node] {
            Some(a) if a == node => self.work[a],
            Some(a) => self.work[a] * (world[a].inverse() * world[node]),
            None => world[node],
        }
    }

    fn parent_world(&self, joint: &JointState, world: &[Mat4]) -> Mat4 {
        joint.parent.map_or(Mat4::IDENTITY, |p| self.current_world(p, world))
    }

    fn local_input(joint: &JointState, world: &[Mat4]) -> (Vec3, Vec3) {
        let local = match joint.parent {
            Some(p) => world[p].inverse() * world[joint.node],
            None => world[joint.node],
        };
        let (s, _, t) = local.to_scale_rotation_translation();
        (s, t)
    }

    /// Put every joint back at its rest rotation under the given pose, with
    /// zero velocity. `world` holds one matrix per skeleton node.
    pub fn reset(&mut self, world: &[Mat4]) {
        assert_eq!(world.len(), self.node_count, "one world matrix per node");
        self.work = world.to_vec();
        for i in 0..self.joints.len() {
            let joint = &self.joints[i];
            let parent_world = self.parent_world(joint, world);
            let (s, t) = Self::local_input(joint, world);
            let tail_world = (parent_world * joint.init_local).transform_point3(joint.child_local);
            let center_inv = self.center_matrix(joint.spring, world).inverse();
            let tail = center_inv.transform_point3(tail_world);
            let rotation = joint.init_rotation;
            let node = joint.node;
            let new_world = parent_world * Mat4::from_scale_rotation_translation(s, rotation, t);
            let joint = &mut self.joints[i];
            joint.current_tail = tail;
            joint.previous_tail = tail;
            joint.rotation = rotation;
            self.work[node] = new_world;
        }
        self.initialized = true;
    }

    /// Advance one step of `dt` seconds under the pose `world` (one matrix
    /// per node; simulated nodes may hold anything, only their translation
    /// and scale relative to the parent are used). Initializes on first use.
    pub fn step(&mut self, world: &[Mat4], dt: f32) {
        assert_eq!(world.len(), self.node_count, "one world matrix per node");
        if !self.initialized {
            self.reset(world);
        }
        let dt = dt.clamp(0.0, 0.1);
        self.work.clear();
        self.work.extend_from_slice(world);
        for i in 0..self.joints.len() {
            let joint = &self.joints[i];
            let parent_world = self.parent_world(joint, world);
            let (s, t) = Self::local_input(joint, world);
            let head = parent_world.transform_point3(t);
            let rest_frame = parent_world * joint.init_local;
            let rest_tail = rest_frame.transform_point3(joint.child_local);
            let length = (rest_tail - head).length().max(1.0e-6);
            let center = self.center_matrix(joint.spring, world);
            let center_inv = center.inverse();
            let (_, center_rotation, _) = center.to_scale_rotation_translation();

            let p = joint.params;
            let head_c = center_inv.transform_point3(head);
            let stiff_world = safe_normalize(rest_frame.transform_point3(joint.axis) - head, Vec3::Y);
            let stiff_c = safe_normalize(center_inv.transform_point3(rest_frame.transform_point3(joint.axis)) - head_c, Vec3::Y);
            let gravity_c = center_rotation.inverse() * p.gravity_dir;
            let inertia = (joint.current_tail - joint.previous_tail) * (1.0 - p.drag_force);
            let next_c = joint.current_tail
                + inertia
                + stiff_c * (p.stiffness * dt)
                + gravity_c * (p.gravity_power * dt);

            let mut next = center.transform_point3(next_c);
            next = head + safe_normalize(next - head, stiff_world) * length;
            // three-vrm pushes once per collider. Re-applying the bone length
            // after a push can move the tail back inside, so repeat a few
            // passes until nothing overlaps.
            for _ in 0..COLLISION_PASSES {
                let mut pushed = false;
                for &c in &self.springs[joint.spring].colliders {
                    let (node, shape) = self.colliders[c];
                    if let Some((direction, distance)) = collide(world[node], shape, next, p.hit_radius) {
                        next -= direction * distance;
                        next = head + safe_normalize(next - head, stiff_world) * length;
                        pushed = true;
                    }
                }
                if !pushed {
                    break;
                }
            }

            let to = safe_normalize(rest_frame.inverse().transform_point3(next), joint.axis);
            let rotation = (joint.init_rotation * Quat::from_rotation_arc(joint.axis, to)).normalize();
            let node = joint.node;
            let new_world = parent_world * Mat4::from_scale_rotation_translation(s, rotation, t);
            let joint = &mut self.joints[i];
            joint.previous_tail = joint.current_tail;
            joint.current_tail = center_inv.transform_point3(next);
            joint.rotation = rotation;
            self.work[node] = new_world;
        }
    }
}

/// Signed distance between a tail sphere and a collider. Returns the
/// push direction (unit, from the collider towards the tail) and the
/// distance when they overlap (`distance < 0`).
fn collide(node_world: Mat4, shape: ColliderShape, target: Vec3, target_radius: f32) -> Option<(Vec3, f32)> {
    let (delta, radius) = match shape {
        ColliderShape::Sphere { offset, radius } => (target - node_world.transform_point3(offset), radius),
        ColliderShape::Capsule { offset, tail, radius } => {
            let head = node_world.transform_point3(offset);
            let segment = node_world.transform_point3(tail) - head;
            let to_target = target - head;
            let len_sq = segment.length_squared();
            let ratio = if len_sq <= f32::EPSILON { 0.0 } else { (segment.dot(to_target) / len_sq).clamp(0.0, 1.0) };
            (to_target - segment * ratio, radius)
        }
    };
    let length = delta.length();
    let distance = length - target_radius - radius;
    if distance >= 0.0 {
        return None;
    }
    // Exactly at the centre: push upwards rather than producing NaN.
    let direction = if length > 1.0e-9 { delta / length } else { Vec3::Y };
    Some((direction, distance))
}
