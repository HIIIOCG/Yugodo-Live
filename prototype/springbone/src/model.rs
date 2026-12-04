//! Input data: the skeleton's rest pose and the spring settings.

use glam::{Mat4, Quat, Vec3};

/// Length of the virtual tail VRM 0.x gives a spring bone that has no child
/// (UniVRM and three-vrm both use 7 cm along the bone's own offset direction).
pub const VRM0_LEAF_TAIL_LENGTH: f32 = 0.07;

/// One node of the skeleton in its rest pose (the glTF node transform).
#[derive(Clone, Debug)]
pub struct Node {
    pub name: String,
    pub parent: Option<usize>,
    pub translation: Vec3,
    pub rotation: Quat,
    pub scale: Vec3,
}

impl Node {
    pub fn local_matrix(&self) -> Mat4 {
        Mat4::from_scale_rotation_translation(self.scale, self.rotation, self.translation)
    }
}

/// Every node that the springs, their colliders or their centres can touch,
/// with parent links. Node indices are the indices used everywhere else
/// (for a glTF file they are simply the glTF node indices).
#[derive(Clone, Debug, Default)]
pub struct Skeleton {
    pub nodes: Vec<Node>,
}

impl Skeleton {
    /// World matrices of the rest pose (root nodes are placed at the origin).
    pub fn rest_world(&self) -> Vec<Mat4> {
        let mut world: Vec<Option<Mat4>> = vec![None; self.nodes.len()];
        for index in 0..self.nodes.len() {
            self.world_of(index, &mut world, 0);
        }
        world.into_iter().map(|m| m.unwrap_or(Mat4::IDENTITY)).collect()
    }

    fn world_of(&self, index: usize, cache: &mut [Option<Mat4>], depth: usize) -> Mat4 {
        if let Some(m) = cache[index] {
            return m;
        }
        let local = self.nodes[index].local_matrix();
        // A malformed file could contain a parent cycle; stop instead of overflowing.
        let m = match self.nodes[index].parent {
            Some(p) if p < self.nodes.len() && depth < self.nodes.len() => {
                self.world_of(p, cache, depth + 1) * local
            }
            _ => local,
        };
        cache[index] = Some(m);
        m
    }

    /// Children of `index`, in node order.
    pub fn children(&self, index: usize) -> Vec<usize> {
        (0..self.nodes.len())
            .filter(|&i| self.nodes[i].parent == Some(index))
            .collect()
    }

    /// Whether `ancestor` is a strict ancestor of `node`.
    pub fn is_ancestor(&self, ancestor: usize, node: usize) -> bool {
        let mut current = self.nodes.get(node).and_then(|n| n.parent);
        let mut guard = 0;
        while let Some(p) = current {
            if p == ancestor {
                return true;
            }
            guard += 1;
            if guard > self.nodes.len() {
                return false;
            }
            current = self.nodes.get(p).and_then(|n| n.parent);
        }
        false
    }

    pub fn find(&self, name: &str) -> Option<usize> {
        self.nodes.iter().position(|n| n.name == name)
    }
}

/// Physical settings of one joint. Units follow the VRM specifications.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct JointParams {
    /// Pull back towards the rest direction (per second).
    pub stiffness: f32,
    /// Strength of `gravity_dir` (per second).
    pub gravity_power: f32,
    /// Direction of the external force, in world space.
    pub gravity_dir: Vec3,
    /// 0 keeps all velocity, 1 removes all of it each step.
    pub drag_force: f32,
    /// Radius of the tail used against colliders (metres).
    pub hit_radius: f32,
}

impl Default for JointParams {
    /// The VRMC_springBone defaults.
    fn default() -> Self {
        Self {
            stiffness: 1.0,
            gravity_power: 0.0,
            gravity_dir: Vec3::NEG_Y,
            drag_force: 0.5,
            hit_radius: 0.0,
        }
    }
}

/// Where the simulated segment of a joint ends.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Tail {
    /// At another node (normally the child): its rest position decides the
    /// segment direction and length.
    Node(usize),
    /// At a fixed offset in the joint node's local space (rest pose).
    Offset(Vec3),
}

/// One simulated segment: the node that rotates, and where its tail is.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct SpringJoint {
    pub node: usize,
    pub tail: Tail,
    pub params: JointParams,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum ColliderShape {
    /// Sphere at `offset` in the collider node's local space.
    Sphere { offset: Vec3, radius: f32 },
    /// Capsule from `offset` to `tail`, both in the node's local space.
    Capsule { offset: Vec3, tail: Vec3, radius: f32 },
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Collider {
    pub node: usize,
    pub shape: ColliderShape,
}

/// A group of joints sharing colliders and a centre.
#[derive(Clone, Debug, Default)]
pub struct Spring {
    pub name: String,
    pub joints: Vec<SpringJoint>,
    /// Indices into [`SpringSetup::collider_groups`].
    pub collider_groups: Vec<usize>,
    /// Node whose space the tails are simulated in. When the centre moves,
    /// the tails move with it instead of lagging behind (VRM `center`).
    pub center: Option<usize>,
}

impl Spring {
    /// A VRM 1.0 spring: consecutive joints form segments; the last joint
    /// only marks the end of the chain and is not rotated itself.
    pub fn from_chain(
        name: impl Into<String>,
        joints: &[(usize, JointParams)],
        collider_groups: Vec<usize>,
        center: Option<usize>,
    ) -> Self {
        let joints = joints
            .windows(2)
            .map(|pair| SpringJoint {
                node: pair[0].0,
                tail: Tail::Node(pair[1].0),
                params: pair[0].1,
            })
            .collect();
        Self { name: name.into(), joints, collider_groups, center }
    }

    /// A VRM 0.x bone group: every root and all of its descendants become
    /// joints with the same settings. A joint's tail is its first child; a
    /// leaf gets a 7 cm virtual tail continuing its own offset direction.
    pub fn from_vrm0_group(
        name: impl Into<String>,
        skeleton: &Skeleton,
        roots: &[usize],
        params: JointParams,
        collider_groups: Vec<usize>,
        center: Option<usize>,
    ) -> Self {
        let mut joints: Vec<SpringJoint> = Vec::new();
        let mut stack: Vec<usize> = roots.iter().rev().copied().collect();
        while let Some(node) = stack.pop() {
            if node >= skeleton.nodes.len() || joints.iter().any(|j| j.node == node) {
                continue;
            }
            let children = skeleton.children(node);
            let tail = match children.first() {
                Some(&child) => Tail::Node(child),
                None => {
                    let dir = skeleton.nodes[node]
                        .translation
                        .try_normalize()
                        .unwrap_or(Vec3::Y);
                    Tail::Offset(dir * VRM0_LEAF_TAIL_LENGTH)
                }
            };
            joints.push(SpringJoint { node, tail, params });
            stack.extend(children.iter().rev());
        }
        Self { name: name.into(), joints, collider_groups, center }
    }
}

/// All spring settings of one model.
#[derive(Clone, Debug, Default)]
pub struct SpringSetup {
    pub colliders: Vec<Collider>,
    /// Each group lists indices into `colliders`.
    pub collider_groups: Vec<Vec<usize>>,
    pub springs: Vec<Spring>,
}

impl SpringSetup {
    pub fn joint_count(&self) -> usize {
        self.springs.iter().map(|s| s.joints.len()).sum()
    }
}
