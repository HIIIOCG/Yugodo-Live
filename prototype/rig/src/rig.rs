//! Pose → node transforms → spring bones → skinning matrices.

use std::time::{Duration, Instant};

use glam::{Mat4, Quat, Vec3};
use springbone::{Collider, ColliderShape, JointPose, Skeleton, SpringRunner, SpringSetup, StepConfig};

use crate::bone_map::BoneMap;
use crate::collision::{self, ArmSide, BodyCapsule, CollisionSettings, SkirtShell};
use crate::glb::{self, RestVertex, Skin};
use crate::humanoid::{HumanoidBone, HumanoidPose};

/// Which way the model's rest pose faces in its own (model) space.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Facing {
    /// VRM 1.0 and the standard frame: the character looks towards +Z.
    PlusZ,
    /// VRM 0.x: the character looks towards −Z (rotated 180° about Y).
    MinusZ,
}

impl Facing {
    /// Rotation taking standard-frame vectors into model space.
    pub fn model_from_standard(self) -> Quat {
        match self {
            Facing::PlusZ => Quat::IDENTITY,
            Facing::MinusZ => Quat::from_rotation_y(std::f32::consts::PI),
        }
    }
}

/// Wall-clock time of each stage of [`Rig::update`].
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct FrameTimings {
    /// `apply_pose`, first part: humanoid retargeting and forward kinematics.
    pub pose: Duration,
    /// `apply_pose`, second part: arm correction against the body capsules
    /// (zero when switched off).
    pub collision: Duration,
    /// `run_springs`: spring bones and the second forward kinematics pass
    /// (zero on a model without spring bones).
    pub springs: Duration,
    /// `update_joint_matrices`: world × inverse bind for every skin.
    pub matrices: Duration,
}

impl FrameTimings {
    pub fn total(&self) -> Duration {
        self.pose + self.collision + self.springs + self.matrices
    }
}

/// How one humanoid bone of the model is driven.
#[derive(Clone, Debug)]
struct Binding {
    bone: HumanoidBone,
    node: usize,
    /// Rest world rotation of the node's actual parent (identity for roots).
    parent_rest_world: Quat,
    /// Rest local rotation of the node.
    rest_local: Quat,
    /// Humanoid ancestors the model lacks, between this bone and its nearest
    /// mapped humanoid ancestor, outermost first. Their rotations are folded
    /// into this bone.
    folded: Vec<HumanoidBone>,
}

#[derive(Clone)]
pub struct Rig {
    skeleton: Skeleton,
    facing: Facing,
    bone_map: BoneMap,
    bindings: Vec<Binding>,
    hips: Option<(usize, Mat4)>,
    /// Nodes ordered parents first.
    order: Vec<usize>,
    translation: Vec<Vec3>,
    rotation: Vec<Quat>,
    scale: Vec<Vec3>,
    world: Vec<Mat4>,
    springs: Option<SpringRunner>,
    skins: Vec<Skin>,
    joint_matrices: Vec<Vec<Mat4>>,
    warnings: Vec<String>,
    /// The VRM's own spring settings, before generated colliders are added.
    base_springs: SpringSetup,
    /// Rest-pose skinned vertices (empty when built without a mesh).
    vertices: Vec<RestVertex>,
    capsules: Vec<BodyCapsule>,
    collision: CollisionSettings,
    arm_sides: Vec<ArmSide>,
    skirt_shell: Option<SkirtShell>,
    /// Hips node and the model's up direction in its local space.
    body_axis: Option<(usize, Vec3)>,
    arm_correction_degrees: [f32; 2],
    /// Last input of [`Rig::set_node_poses`] (standard frame).
    node_pose_input: Vec<(usize, Quat)>,
    /// Nodes outside the humanoid map posed by hand: raw local rotations.
    node_poses: Vec<(usize, Quat)>,
    /// The part of `node_poses` on spring joints: their new rest rotations.
    spring_rest: Vec<(usize, Quat)>,
    /// Per node: how much of its parent's own rotation (relative to the
    /// parent's rest) it follows; 1 everywhere unless set with
    /// [`Rig::set_parent_follow`].
    follow: Vec<f32>,
    /// Extra colliders of the lower-body springs, from
    /// [`Rig::set_skirt_colliders`].
    skirt_colliders: Vec<Collider>,
    /// Gravity (power per second, straight down) replacing the VRM's own on
    /// the lower-body springs.
    skirt_gravity: Option<f32>,
    /// Nodes moved from their rest place: offsets in the parent's local space.
    node_offsets: Vec<(usize, Vec3)>,
}

/// An extra spring collider described on the rest pose: positions in the
/// standard frame (+Z forward, metres from the model origin, T-pose), carried
/// by `node` (by the model root when `None`).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct RestCollider {
    pub node: Option<usize>,
    pub from: Vec3,
    /// Equal to `from` for a sphere.
    pub to: Vec3,
    pub radius: f32,
}

/// Passes of the arm correction per arm and frame.
const ARM_CORRECTION_PASSES: usize = 4;

impl Rig {
    /// Build from a `.vrm` file's bytes. VRM 0.x models face −Z, 1.0 models +Z.
    pub fn from_glb(bytes: &[u8]) -> Result<Self, String> {
        let (json, bin) = glb::split(bytes)?;
        let springs = springbone::vrm::from_gltf_json(&json)?;
        let facing = match springs.version {
            springbone::vrm::VrmVersion::Vrm0 => Facing::MinusZ,
            springbone::vrm::VrmVersion::Vrm1 => Facing::PlusZ,
        };
        let n = springs.skeleton.nodes.len();
        let (bone_map, mut warnings) = BoneMap::from_gltf_json(&json, n);
        let (skins, skin_warnings) = glb::skins(&json, bin, n);
        warnings.extend(skin_warnings);
        warnings.extend(springs.warnings.iter().map(|w| format!("spring: {w}")));
        let rest = springs.skeleton.rest_world();
        let (vertices, mesh_warnings) = glb::rest_vertices(&json, bin, &rest);
        warnings.extend(mesh_warnings);
        let mut rig = Self::new(springs.skeleton, bone_map, facing, &springs.setup, skins)?;
        rig.vertices = vertices;
        rig.regenerate_capsules();
        rig.warnings.splice(0..0, warnings);
        Ok(rig)
    }

    /// Build from parts (for models not loaded from a file, and for tests).
    pub fn new(skeleton: Skeleton, bone_map: BoneMap, facing: Facing, springs: &SpringSetup, skins: Vec<Skin>) -> Result<Self, String> {
        let n = skeleton.nodes.len();
        let mut depth = vec![0usize; n];
        for (i, d) in depth.iter_mut().enumerate() {
            let mut p = skeleton.nodes[i].parent;
            while let Some(q) = p {
                *d += 1;
                if *d > n {
                    return Err(format!("node {i} has a parent cycle"));
                }
                p = skeleton.nodes[q].parent;
            }
        }
        let mut order: Vec<usize> = (0..n).collect();
        order.sort_by_key(|&i| depth[i]);
        // Fail early on a bad spring setup; the runner is rebuilt with the
        // generated colliders by `set_bone_map` below.
        if springs.joint_count() > 0 {
            SpringRunner::new(&skeleton, springs, StepConfig::default()).map_err(|e| e.to_string())?;
        }
        let joint_matrices = skins.iter().map(|s| vec![Mat4::IDENTITY; s.joints.len()]).collect();
        let mut rig = Self {
            translation: skeleton.nodes.iter().map(|n| n.translation).collect(),
            rotation: skeleton.nodes.iter().map(|n| n.rotation).collect(),
            scale: skeleton.nodes.iter().map(|n| n.scale).collect(),
            world: skeleton.rest_world(),
            skeleton,
            facing,
            bone_map: BoneMap::new(),
            bindings: Vec::new(),
            hips: None,
            order,
            springs: None,
            skins,
            joint_matrices,
            warnings: Vec::new(),
            base_springs: springs.clone(),
            vertices: Vec::new(),
            capsules: Vec::new(),
            collision: CollisionSettings::default(),
            arm_sides: Vec::new(),
            skirt_shell: None,
            body_axis: None,
            arm_correction_degrees: [0.0; 2],
            node_pose_input: Vec::new(),
            node_poses: Vec::new(),
            spring_rest: Vec::new(),
            follow: vec![1.0; n],
            skirt_colliders: Vec::new(),
            skirt_gravity: None,
            node_offsets: Vec::new(),
        };
        rig.set_bone_map(bone_map);
        rig.update_joint_matrices();
        Ok(rig)
    }

    pub fn skeleton(&self) -> &Skeleton {
        &self.skeleton
    }

    pub fn facing(&self) -> Facing {
        self.facing
    }

    pub fn bone_map(&self) -> &BoneMap {
        &self.bone_map
    }

    pub fn warnings(&self) -> &[String] {
        &self.warnings
    }

    pub fn skins(&self) -> &[Skin] {
        &self.skins
    }

    pub fn has_springs(&self) -> bool {
        self.springs.is_some()
    }

    pub fn springs(&self) -> Option<&SpringRunner> {
        self.springs.as_ref()
    }

    /// Replace the bone map (after overlaying or hand edits) and recompute
    /// the per-bone rest data. Nodes outside the skeleton are dropped.
    pub fn set_bone_map(&mut self, mut map: BoneMap) {
        let n = self.skeleton.nodes.len();
        let bad: Vec<HumanoidBone> = map.iter().filter(|(_, node)| *node >= n).map(|(b, _)| b).collect();
        for b in bad {
            self.warnings.push(format!("bone map: {} points outside the skeleton, removed", b.name()));
            map.remove(b);
        }
        let rest_world = self.skeleton.rest_world();
        let rot_of = |m: &Mat4| m.to_scale_rotation_translation().1;
        self.bindings = HumanoidBone::ALL
            .iter()
            .filter_map(|&bone| {
                let node = map.get(bone)?;
                let mut folded = Vec::new();
                let mut a = bone.parent();
                while let Some(p) = a {
                    if map.get(p).is_some() {
                        break;
                    }
                    folded.insert(0, p);
                    a = p.parent();
                }
                Some(Binding {
                    bone,
                    node,
                    parent_rest_world: self.skeleton.nodes[node].parent.map_or(Quat::IDENTITY, |p| rot_of(&rest_world[p])),
                    rest_local: self.skeleton.nodes[node].rotation,
                    folded,
                })
            })
            .collect();
        self.hips = map
            .get(HumanoidBone::Hips)
            .map(|h| (h, self.skeleton.nodes[h].parent.map_or(Mat4::IDENTITY, |p| rest_world[p]).inverse()));
        self.bone_map = map;
        // Mapped nodes changed: node poses are converted again on the next
        // `set_node_poses`.
        self.node_pose_input.clear();
        self.node_poses.clear();
        self.spring_rest.clear();
        self.regenerate_capsules();
    }

    /// Body capsules in use (generated, or set with [`Rig::set_body_capsules`]).
    pub fn body_capsules(&self) -> &[BodyCapsule] {
        &self.capsules
    }

    /// Replace the body capsules (hand tuning). Spring bones restart.
    pub fn set_body_capsules(&mut self, capsules: Vec<BodyCapsule>) {
        self.capsules = capsules.into_iter().filter(|c| c.node < self.skeleton.nodes.len()).collect();
        self.rebuild_springs();
    }

    /// Generate the capsules again from the bone map and the mesh, discarding
    /// hand-set ones. Spring bones restart.
    pub fn regenerate_capsules(&mut self) {
        self.capsules = collision::body_capsules(&self.skeleton, &self.bone_map, &self.vertices);
        self.rebuild_springs();
    }

    /// Rest outline of the skirts used by the arm correction (`None` when
    /// the model has no lower-body springs).
    pub fn skirt_shell(&self) -> Option<&SkirtShell> {
        self.skirt_shell.as_ref()
    }

    pub fn collision(&self) -> CollisionSettings {
        self.collision
    }

    /// Change the collision switches and sizes. Spring bones restart, since
    /// their collider list changes.
    pub fn set_collision(&mut self, settings: CollisionSettings) {
        self.collision = settings;
        self.rebuild_springs();
    }

    /// Pose nodes outside the humanoid map (skirt roots, accessories): each
    /// rotation is in the normalised frame like a humanoid bone's (standard
    /// facing, relative to the parent, identity = rest). A plain node takes
    /// the rotation every frame. On a spring joint it becomes the joint's
    /// rest rotation instead: the spring still swings and collides but
    /// settles there; changing those restarts the spring bones. Nodes that
    /// are humanoid bones or outside the skeleton are ignored. Cheap to call
    /// every frame with the same list.
    pub fn set_node_poses(&mut self, poses: &[(usize, Quat)]) {
        if poses == self.node_pose_input.as_slice() {
            return;
        }
        self.node_pose_input = poses.to_vec();
        let n = self.skeleton.nodes.len();
        let rest = self.skeleton.rest_world();
        let f = self.facing.model_from_standard();
        let mapped: Vec<usize> = self.bone_map.iter().map(|(_, node)| node).collect();
        self.node_poses = poses
            .iter()
            .filter(|(node, q)| *node < n && !mapped.contains(node) && q.is_finite())
            .map(|&(node, q)| {
                let p = self.skeleton.nodes[node].parent.map_or(Quat::IDENTITY, |p| rest[p].to_scale_rotation_translation().1);
                let q = f * q * f.inverse();
                (node, (p.inverse() * q * p * self.skeleton.nodes[node].rotation).normalize())
            })
            .collect();
        let joints: Vec<usize> = self.base_springs.springs.iter().flat_map(|s| s.joints.iter().map(|j| j.node)).collect();
        let spring_rest: Vec<(usize, Quat)> = self.node_poses.iter().filter(|(node, _)| joints.contains(node)).copied().collect();
        if spring_rest != self.spring_rest {
            self.spring_rest = spring_rest;
            self.rebuild_springs();
        }
    }

    /// Nodes that follow only part of their parent's rotation: for each
    /// `(node, amount)` the node hangs from its parent turned `amount` (0..=1)
    /// of the way from the parent's rest rotation to its posed one (0 = as if
    /// the parent kept its rest rotation under the grandparent). E.g. the
    /// VRoid front/back skirt roots hang from the thighs; at 0.4 they turn
    /// 40 % as far when the thighs lift to sit. Other nodes follow fully.
    pub fn set_parent_follow(&mut self, follow: &[(usize, f32)]) {
        let n = self.skeleton.nodes.len();
        let mut list = vec![1.0; n];
        for &(node, amount) in follow {
            if node < n && amount.is_finite() && self.skeleton.nodes[node].parent.is_some() {
                list[node] = amount.clamp(0.0, 1.0);
            }
        }
        if list != self.follow {
            self.follow = list;
            self.forward_kinematics();
        }
    }

    /// Move nodes outside the humanoid map from their rest place: each
    /// offset is in metres in the standard frame (+Z forward) with the
    /// parent at its rest orientation, i.e. on the standing model (+Y up).
    /// E.g. lift the VRoid front skirt roots to the belt while sitting. A
    /// moved spring joint restarts the spring bones. Humanoid bones and nodes
    /// outside the skeleton are ignored.
    pub fn set_node_offsets(&mut self, offsets: &[(usize, Vec3)]) {
        let n = self.skeleton.nodes.len();
        let rest = self.skeleton.rest_world();
        let f = self.facing.model_from_standard();
        let mapped: Vec<usize> = self.bone_map.iter().map(|(_, node)| node).collect();
        let list: Vec<(usize, Vec3)> = offsets
            .iter()
            .filter(|(node, o)| *node < n && !mapped.contains(node) && o.is_finite())
            .map(|&(node, o)| {
                let parent = self.skeleton.nodes[node].parent.map_or(Mat4::IDENTITY, |p| rest[p]);
                (node, parent.inverse().transform_vector3(f * o))
            })
            .collect();
        if list != self.node_offsets {
            let joints: Vec<usize> = self.base_springs.springs.iter().flat_map(|s| s.joints.iter().map(|j| j.node)).collect();
            let springs_moved = list.iter().chain(&self.node_offsets).any(|(node, _)| joints.contains(node));
            self.node_offsets = list;
            if springs_moved {
                self.rebuild_springs();
            }
        }
    }

    /// Extra colliders for the lower-body springs (skirts), e.g. thighs and
    /// a seat while sitting. Spring bones restart when the list changes;
    /// cheap to call every frame with the same list.
    pub fn set_skirt_colliders(&mut self, colliders: &[RestCollider]) {
        let n = self.skeleton.nodes.len();
        let rest = self.skeleton.rest_world();
        let f = self.facing.model_from_standard();
        let root = self.bone_map.get(HumanoidBone::Hips).map(|mut h| {
            while let Some(p) = self.skeleton.nodes[h].parent {
                h = p;
            }
            h
        });
        let list: Vec<Collider> = colliders
            .iter()
            .filter(|c| c.from.is_finite() && c.to.is_finite() && c.radius.is_finite() && c.radius > 0.0)
            .filter_map(|c| {
                let node = c.node.filter(|&x| x < n).or(root)?;
                let inv = rest[node].inverse();
                let (a, b) = (inv.transform_point3(f * c.from), inv.transform_point3(f * c.to));
                let shape = if (a - b).length_squared() < 1e-12 {
                    ColliderShape::Sphere { offset: a, radius: c.radius }
                } else {
                    ColliderShape::Capsule { offset: a, tail: b, radius: c.radius }
                };
                Some(Collider { node, shape })
            })
            .collect();
        if list != self.skirt_colliders {
            self.skirt_colliders = list;
            self.rebuild_springs();
        }
    }

    /// Gravity for the lower-body springs (power per second, straight down
    /// in model space), replacing the VRM's own; `None` keeps the file's.
    /// Spring bones restart when it changes.
    pub fn set_skirt_gravity(&mut self, gravity: Option<f32>) {
        let gravity = gravity.filter(|g| g.is_finite()).map(|g| g.max(0.0));
        if gravity != self.skirt_gravity {
            self.skirt_gravity = gravity;
            self.rebuild_springs();
        }
    }

    /// How far the arm correction turned each upper arm in the last frame
    /// (degrees; left, right).
    pub fn arm_correction_degrees(&self) -> [f32; 2] {
        self.arm_correction_degrees
    }

    /// Springs that get the generated colliders (index into the VRM's springs).
    pub fn lower_body_springs(&self) -> Vec<usize> {
        collision::lower_body_springs(&self.skeleton, &self.bone_map, &self.base_springs)
    }

    /// Current segments of the lower-body springs (skirts): joint position,
    /// tail position (model space) and the joint's hit radius. For
    /// diagnostics and tests.
    pub fn lower_body_spring_segments(&self) -> Vec<(Vec3, Vec3, f32)> {
        let Some(runner) = &self.springs else { return Vec::new() };
        let solver = runner.solver();
        let tails = solver.tails_world(&self.world);
        let mut hit = std::collections::HashMap::new();
        for spring in &self.base_springs.springs {
            for j in spring.joints.iter().filter(|j| collision::hangs_from_lower_body(&self.skeleton, &self.bone_map, j.node)) {
                hit.insert(j.node, j.params.hit_radius);
            }
        }
        solver
            .joint_nodes()
            .zip(tails)
            .filter_map(|(node, tail)| hit.get(&node).map(|r| (self.world[node].w_axis.truncate(), tail, *r)))
            .collect()
    }

    fn rebuild_springs(&mut self) {
        self.arm_sides = collision::arm_sides(&self.bone_map, &self.capsules);
        self.skirt_shell = collision::skirt_shell(&self.skeleton, &self.bone_map, &self.base_springs);
        let rest = self.skeleton.rest_world();
        self.body_axis = self
            .bone_map
            .get(HumanoidBone::Hips)
            .map(|h| (h, rest[h].inverse().transform_vector3(Vec3::Y).normalize_or(Vec3::Y)));
        let mut setup = collision::spring_setup_with_body(&self.base_springs, &self.skeleton, &self.bone_map, &self.capsules, &self.collision);
        self.add_skirt_extras(&mut setup);
        // Posed spring joints rest where they are posed.
        let posed;
        let skeleton = if self.spring_rest.is_empty() && self.node_offsets.is_empty() {
            &self.skeleton
        } else {
            let mut s = self.skeleton.clone();
            for &(node, q) in &self.spring_rest {
                s.nodes[node].rotation = q;
            }
            for &(node, o) in &self.node_offsets {
                s.nodes[node].translation += o;
            }
            posed = s;
            &posed
        };
        self.springs = if setup.joint_count() > 0 {
            match SpringRunner::new(skeleton, &setup, StepConfig::default()) {
                Ok(r) => Some(r),
                Err(e) => {
                    self.warnings.push(format!("spring bones disabled: {e}"));
                    None
                }
            }
        } else {
            None
        };
    }

    /// Extra colliders and gravity of the lower-body springs (see
    /// [`Rig::set_skirt_colliders`], [`Rig::set_skirt_gravity`]). Springs
    /// mixing lower-body and other joints are split first, as
    /// [`collision::spring_setup_with_body`] does.
    fn add_skirt_extras(&self, setup: &mut SpringSetup) {
        if self.skirt_colliders.is_empty() && self.skirt_gravity.is_none() {
            return;
        }
        let lower = |node: usize| collision::hangs_from_lower_body(&self.skeleton, &self.bone_map, node);
        let mut springs = Vec::with_capacity(setup.springs.len());
        let mut targets = Vec::new();
        for spring in setup.springs.drain(..) {
            let (low, other): (Vec<_>, Vec<_>) = spring.joints.iter().cloned().partition(|j| lower(j.node));
            if !other.is_empty() {
                springs.push(springbone::Spring { joints: other, ..spring.clone() });
            }
            if !low.is_empty() {
                targets.push(springs.len());
                springs.push(springbone::Spring { joints: low, ..spring });
            }
        }
        setup.springs = springs;
        let group = if self.skirt_colliders.is_empty() {
            None
        } else {
            let start = setup.colliders.len();
            setup.colliders.extend_from_slice(&self.skirt_colliders);
            setup.collider_groups.push((start..setup.colliders.len()).collect());
            Some(setup.collider_groups.len() - 1)
        };
        for t in targets {
            let spring = &mut setup.springs[t];
            if let Some(g) = group {
                spring.collider_groups.push(g);
            }
            if let Some(g) = self.skirt_gravity {
                for j in &mut spring.joints {
                    j.params.gravity_power = g;
                    j.params.gravity_dir = Vec3::NEG_Y;
                }
            }
        }
    }

    /// Turn each upper arm outward at the shoulder until its forearm and hand
    /// capsules clear the body capsules (a few passes; continuous in the pose,
    /// so the arm never jumps).
    fn correct_arms(&mut self) {
        self.arm_correction_degrees = [0.0; 2];
        if !self.collision.enabled || !self.collision.arm_correction {
            return;
        }
        for (i, side) in self.arm_sides.clone().iter().enumerate() {
            let mut total = Quat::IDENTITY;
            for _ in 0..ARM_CORRECTION_PASSES {
                let Some((push, point)) = collision::arm_push(side, &self.capsules, self.skirt_shell.as_ref(), self.body_axis, &self.world, &self.collision) else { break };
                let pivot = self.world[side.upper_arm].w_axis.truncate();
                let turn = collision::turn_towards(pivot, point, push);
                let parent = self.skeleton.nodes[side.upper_arm].parent.map_or(Quat::IDENTITY, |p| self.world[p].to_scale_rotation_translation().1);
                let r = &mut self.rotation[side.upper_arm];
                *r = (parent.inverse() * turn * parent * *r).normalize();
                total = turn * total;
                self.forward_kinematics();
            }
            if i < 2 {
                let d = total;
                self.arm_correction_degrees[i] = (2.0 * d.xyz().length().atan2(d.w.abs())).to_degrees();
            }
        }
    }

    /// Height of the hips above the model origin at rest (for scaling a
    /// motion's hips position, e.g. `vrma::Clip::hips_scale`).
    pub fn hips_rest_height(&self) -> Option<f32> {
        let rest = self.skeleton.rest_world();
        self.bone_map.get(HumanoidBone::Hips).map(|h| rest[h].w_axis.y)
    }

    /// Set every node's local transform from the pose (unmapped nodes and
    /// bones the pose leaves out go back to rest). Spring bones are not run.
    pub fn apply_pose(&mut self, pose: &HumanoidPose) {
        self.retarget(pose);
        self.correct_arms();
    }

    fn retarget(&mut self, pose: &HumanoidPose) {
        for (i, node) in self.skeleton.nodes.iter().enumerate() {
            self.translation[i] = node.translation;
            self.rotation[i] = node.rotation;
            self.scale[i] = node.scale;
        }
        for &(node, q) in &self.node_poses {
            self.rotation[node] = q;
        }
        for &(node, o) in &self.node_offsets {
            self.translation[node] += o;
        }
        let f = self.facing.model_from_standard();
        for b in &self.bindings {
            let mut q = Quat::IDENTITY;
            for &a in &b.folded {
                q *= pose.get(a).unwrap_or(Quat::IDENTITY);
            }
            q *= pose.get(b.bone).unwrap_or(Quat::IDENTITY);
            let q = f * q * f.inverse();
            // three-vrm VRMHumanoidRig: raw local = P⁻¹ · q · P · R, with P the
            // parent's rest world rotation and R the rest local rotation.
            let local = b.parent_rest_world.inverse() * q * b.parent_rest_world * b.rest_local;
            self.rotation[b.node] = local.normalize();
        }
        if let (Some((hips, parent_inv)), Some(p)) = (self.hips, pose.hips_position)
            && p.is_finite()
        {
            self.translation[hips] = parent_inv.transform_point3(f * p);
        }
        self.forward_kinematics();
    }

    fn forward_kinematics(&mut self) {
        for &i in &self.order {
            let local = Mat4::from_scale_rotation_translation(self.scale[i], self.rotation[i], self.translation[i]);
            self.world[i] = match self.skeleton.nodes[i].parent {
                Some(p) if self.follow[i] < 1.0 => {
                    // Hang from the parent turned only part of its way.
                    let r = self.skeleton.nodes[p].rotation.slerp(self.rotation[p], self.follow[i]);
                    let parent_local = Mat4::from_scale_rotation_translation(self.scale[p], r, self.translation[p]);
                    let grand = self.skeleton.nodes[p].parent.map_or(Mat4::IDENTITY, |g| self.world[g]);
                    grand * parent_local * local
                }
                Some(p) => self.world[p] * local,
                None => local,
            };
        }
    }

    /// Turn `node` (its children follow) by a rotation given in model space,
    /// about the node's own origin, and recompute the world matrices. For
    /// corrections after [`Rig::apply_pose`] and before [`Rig::run_springs`]
    /// (inverse kinematics); the next `apply_pose` starts over from the pose.
    pub fn turn_world(&mut self, node: usize, turn: Quat) {
        if node >= self.rotation.len() || !turn.is_finite() {
            return;
        }
        let parent = self.skeleton.nodes[node].parent.map_or(Quat::IDENTITY, |p| self.world[p].to_scale_rotation_translation().1);
        let r = &mut self.rotation[node];
        *r = (parent.inverse() * turn * parent * *r).normalize();
        self.forward_kinematics();
    }

    /// Move `node` (its children follow) by an offset given in model space
    /// and recompute the world matrices. See [`Rig::turn_world`].
    pub fn move_world(&mut self, node: usize, offset: Vec3) {
        if node >= self.translation.len() || !offset.is_finite() {
            return;
        }
        let parent = self.skeleton.nodes[node].parent.map_or(Mat4::IDENTITY, |p| self.world[p]);
        let local = parent.inverse().transform_vector3(offset);
        if local.is_finite() {
            self.translation[node] += local;
            self.forward_kinematics();
        }
    }

    /// The skinned vertices at rest (empty when built without a mesh).
    pub fn rest_vertices(&self) -> &[RestVertex] {
        &self.vertices
    }

    /// Stage 3 of a frame: `world[joint] × inverseBind[joint]` for every skin,
    /// from the current world matrices. Read them with [`Rig::joint_matrices`].
    pub fn update_joint_matrices(&mut self) {
        for (skin, out) in self.skins.iter().zip(self.joint_matrices.iter_mut()) {
            for ((joint, ibm), m) in skin.joints.iter().zip(&skin.inverse_bind).zip(out.iter_mut()) {
                *m = self.world[*joint] * *ibm;
            }
        }
    }

    /// Stage 2 of a frame: advance the spring bones by `dt` seconds from the
    /// pose set by the last [`Rig::apply_pose`], write their rotations and
    /// recompute the world matrices. Call it once per `apply_pose`; calling
    /// it again without a new pose advances the springs a second time.
    /// Does nothing on a model without spring bones.
    pub fn run_springs(&mut self, dt: f64) {
        if let Some(runner) = self.springs.as_mut() {
            let poses: Vec<JointPose> = runner.update(&self.world, dt).to_vec();
            for p in poses {
                self.rotation[p.node] = p.rotation;
            }
            self.forward_kinematics();
        }
    }

    /// One frame: pose → world matrices → spring bones (advanced by `dt`
    /// seconds) → joint matrices for skinning. Same as calling
    /// [`Rig::apply_pose`], [`Rig::run_springs`] and
    /// [`Rig::update_joint_matrices`] in that order; returns how long each
    /// stage took.
    pub fn update(&mut self, pose: &HumanoidPose, dt: f64) -> FrameTimings {
        let start = Instant::now();
        self.retarget(pose);
        let posed = Instant::now();
        self.correct_arms();
        let corrected = Instant::now();
        self.run_springs(dt);
        let sprung = Instant::now();
        self.update_joint_matrices();
        let done = Instant::now();
        FrameTimings { pose: posed - start, collision: corrected - posed, springs: sprung - corrected, matrices: done - sprung }
    }

    /// Spring bones restart from the next frame's pose.
    pub fn reset_springs(&mut self) {
        if let Some(r) = self.springs.as_mut() {
            r.request_reset();
        }
    }

    /// World (model-space) matrix of every node after the last update.
    pub fn world(&self) -> &[Mat4] {
        &self.world
    }

    /// Local rotation of every node after the last update.
    pub fn local_rotations(&self) -> &[Quat] {
        &self.rotation
    }

    /// `world[joint] × inverseBind[joint]` for every joint of skin `index`:
    /// the array a GPU skinning shader indexes with `JOINTS_0`.
    pub fn joint_matrices(&self, index: usize) -> &[Mat4] {
        &self.joint_matrices[index]
    }

    /// World matrix of a humanoid bone after the last update.
    pub fn bone_world(&self, bone: HumanoidBone) -> Option<Mat4> {
        self.bone_map.get(bone).map(|n| self.world[n])
    }

    /// A model-space point expressed in the standard frame (+Z forward).
    pub fn to_standard(&self, p: Vec3) -> Vec3 {
        self.facing.model_from_standard().inverse() * p
    }
}
