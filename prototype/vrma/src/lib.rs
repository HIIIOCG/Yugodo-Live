//! Reader for VRM Animation files (`.vrma`, glTF extension
//! `VRMC_vrm_animation` 1.0).
//!
//! [`Clip::load`] parses a file; [`Clip::sample`] returns a [`Pose`] at any
//! time with interpolation (slerp for rotations) and optional looping;
//! [`Clip::bake`] samples the whole clip at a fixed frame rate.
//!
//! Output is expressed for VRM 1.0 *normalized* humanoid bones: every bone's
//! rest rotation is the identity and its axes are aligned with the model
//! space (Y up, model faces +Z). See README.md for the exact definitions.

pub mod bones;
mod gltf;
pub mod math;
mod track;

pub use bones::{HumanBone, PRESET_EXPRESSIONS};
pub use math::{Quat, Vec3};
pub use track::Interpolation;

use math::{IDENTITY, MAT_IDENTITY, Mat4};
use serde_json::Value;
use std::collections::BTreeMap;
use track::Track;

pub type Res<T> = Result<T, String>;

/// Deepest node hierarchy accepted (guards recursion-free walks against
/// pathological files; real rigs are < 64 deep).
const MAX_NODES: usize = 1 << 16;

/// How [`Clip::sample`] treats times outside `0..=duration`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Wrap {
    /// `t` is taken modulo the duration (idle loops).
    Loop,
    /// Hold the first / last frame.
    Clamp,
}

/// A VRM expression referenced by the animation.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Expression {
    /// `happy`, `blink`, ... or a custom name.
    pub name: String,
    /// `true` for `expressions.preset`, `false` for `expressions.custom`.
    pub preset: bool,
}

/// The animated state at one moment.
#[derive(Debug, Clone, PartialEq)]
pub struct Pose {
    /// Time in seconds inside the clip (after wrapping).
    pub time: f32,
    /// Local rotation of each normalized humanoid bone, relative to its
    /// nearest humanoid ancestor that the clip has (see README). `[x, y, z, w]`.
    pub bones: BTreeMap<HumanBone, Quat>,
    /// Hips position in the clip's model space, metres. `None` when the clip
    /// does not animate the hips translation. Scale it with
    /// [`Clip::hips_scale`] for a model of a different size.
    pub hips_position: Option<Vec3>,
    /// Expression weights, 0..=1, keyed by expression name.
    pub expressions: BTreeMap<String, f32>,
    /// Local rotation of the `lookAt` node when the clip has one.
    pub look_at: Option<Quat>,
}

/// Static facts about a clip, for listings and logs.
#[derive(Debug, Clone)]
pub struct ClipInfo {
    pub spec_version: Option<String>,
    pub generator: Option<String>,
    pub duration: f32,
    /// Number of distinct key times over all used channels.
    pub key_times: usize,
    /// Median spacing of the key times, as frames per second.
    pub estimated_fps: Option<f32>,
    pub interpolations: Vec<Interpolation>,
    pub bones: Vec<HumanBone>,
    /// Bones whose rotation actually changes during the clip.
    pub animated_bones: Vec<HumanBone>,
    pub expressions: Vec<Expression>,
    pub has_hips_translation: bool,
    pub has_look_at: bool,
    pub rest_hips_position: Vec3,
    pub warnings: Vec<String>,
}

#[derive(Debug, Clone)]
struct Node {
    parent: Option<usize>,
    /// `node.matrix` when present (such nodes cannot be animated).
    matrix: Option<Mat4>,
    t: Vec3,
    r: Quat,
    s: Vec3,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum Path {
    Translation,
    Rotation,
    Scale,
}

#[derive(Debug, Clone)]
pub struct Clip {
    nodes: Vec<Node>,
    /// Parents before children.
    order: Vec<usize>,
    tracks: Vec<(usize, Path, Track)>,
    /// Animated nodes' tracks by node: (translation, rotation, scale) indices into `tracks`.
    node_tracks: Vec<[Option<usize>; 3]>,
    bones: Vec<BoneBinding>,
    hips_node: Option<usize>,
    expressions: Vec<(Expression, usize)>,
    look_at_node: Option<usize>,
    duration: f32,
    rest_hips_position: Vec3,
    info: ClipInfo,
}

#[derive(Debug, Clone)]
struct BoneBinding {
    bone: HumanBone,
    node: usize,
    /// Index into `bones` of the nearest humanoid ancestor present in the clip.
    parent: Option<usize>,
    rest_world_rot: Quat,
}

fn vec3_of(v: Option<&Value>, default: Vec3) -> Res<Vec3> {
    match v {
        None => Ok(default),
        Some(v) => {
            let f = gltf::floats_of(v).filter(|f| f.len() == 3 && f.iter().all(|x| x.is_finite()));
            f.map(|f| [f[0], f[1], f[2]]).ok_or_else(|| "node has an invalid translation or scale".into())
        }
    }
}

impl Clip {
    /// Parse a `.vrma` file from memory.
    pub fn load(data: &[u8]) -> Res<Clip> {
        let g = gltf::parse_glb(data)?;
        let mut warnings = Vec::new();
        let ext = g
            .json
            .pointer("/extensions/VRMC_vrm_animation")
            .ok_or("not a VRM Animation file: extensions.VRMC_vrm_animation is missing")?;
        let spec_version = ext.get("specVersion").and_then(Value::as_str).map(str::to_owned);
        match spec_version.as_deref() {
            Some("1.0") => {}
            Some(v) => warnings.push(format!("specVersion {v:?} is not 1.0; reading it as 1.0")),
            None => warnings.push("specVersion is missing; reading the file as 1.0".into()),
        }
        let generator = g.json.pointer("/asset/generator").and_then(Value::as_str).map(str::to_owned);

        // ---- nodes -------------------------------------------------------
        let raw_nodes = g.array("nodes");
        if raw_nodes.len() > MAX_NODES {
            return Err(format!("{} nodes; the limit is {MAX_NODES}", raw_nodes.len()));
        }
        let mut nodes = Vec::with_capacity(raw_nodes.len());
        for (i, n) in raw_nodes.iter().enumerate() {
            let matrix = match n.get("matrix") {
                None => None,
                Some(m) => {
                    let f = gltf::floats_of(m).filter(|f| f.len() == 16 && f.iter().all(|x| x.is_finite()));
                    let f = f.ok_or_else(|| format!("node {i} has an invalid matrix"))?;
                    let mut out = [0.0; 16];
                    out.copy_from_slice(&f);
                    Some(out)
                }
            };
            let r = match n.get("rotation") {
                None => IDENTITY,
                Some(v) => {
                    let f = gltf::floats_of(v).filter(|f| f.len() == 4 && f.iter().all(|x| x.is_finite()));
                    let f = f.ok_or_else(|| format!("node {i} has an invalid rotation"))?;
                    math::normalize([f[0], f[1], f[2], f[3]])
                }
            };
            nodes.push(Node {
                parent: None,
                matrix,
                t: vec3_of(n.get("translation"), [0.0; 3]).map_err(|e| format!("node {i}: {e}"))?,
                r,
                s: vec3_of(n.get("scale"), [1.0; 3]).map_err(|e| format!("node {i}: {e}"))?,
            });
        }
        for (i, n) in raw_nodes.iter().enumerate() {
            for c in n.get("children").and_then(Value::as_array).map_or(&[][..], Vec::as_slice) {
                let c = gltf::usize_of(c).filter(|c| *c < nodes.len()).ok_or_else(|| format!("node {i} has an invalid child"))?;
                if nodes[c].parent.is_some() || c == i {
                    return Err(format!("node {c} has more than one parent"));
                }
                nodes[c].parent = Some(i);
            }
        }
        // Parents-first order; a node reachable from no root is part of a cycle.
        let mut order = Vec::with_capacity(nodes.len());
        let mut children: Vec<Vec<usize>> = vec![Vec::new(); nodes.len()];
        for (i, n) in nodes.iter().enumerate() {
            if let Some(p) = n.parent {
                children[p].push(i);
            }
        }
        let mut stack: Vec<usize> = (0..nodes.len()).filter(|i| nodes[*i].parent.is_none()).collect();
        while let Some(i) = stack.pop() {
            order.push(i);
            stack.extend(children[i].iter().copied());
        }
        if order.len() != nodes.len() {
            return Err("the node hierarchy contains a cycle".into());
        }

        // ---- animation channels -------------------------------------------
        let animations = g.array("animations");
        if animations.len() > 1 {
            warnings.push(format!("{} animations in the file; only the first is used", animations.len()));
        }
        let mut tracks: Vec<(usize, Path, Track)> = Vec::new();
        let mut node_tracks: Vec<[Option<usize>; 3]> = vec![[None; 3]; nodes.len()];
        let mut interpolations = Vec::new();
        if let Some(anim) = animations.first() {
            let samplers = anim.get("samplers").and_then(Value::as_array).map_or(&[][..], Vec::as_slice);
            let channels = anim.get("channels").and_then(Value::as_array).map_or(&[][..], Vec::as_slice);
            for (ci, ch) in channels.iter().enumerate() {
                let target = ch.get("target");
                let Some(node) = target.and_then(|t| t.get("node")).and_then(gltf::usize_of) else {
                    warnings.push(format!("channel {ci} has no target node; skipped"));
                    continue;
                };
                if node >= nodes.len() {
                    return Err(format!("channel {ci} targets missing node {node}"));
                }
                let path = match target.and_then(|t| t.get("path")).and_then(Value::as_str) {
                    Some("translation") => Path::Translation,
                    Some("rotation") => Path::Rotation,
                    Some("scale") => Path::Scale,
                    other => {
                        warnings.push(format!("channel {ci} animates {other:?}; skipped"));
                        continue;
                    }
                };
                if nodes[node].matrix.is_some() {
                    return Err(format!("channel {ci} animates node {node}, which uses a matrix"));
                }
                let sampler = ch
                    .get("sampler")
                    .and_then(gltf::usize_of)
                    .and_then(|s| samplers.get(s))
                    .ok_or_else(|| format!("channel {ci} has an invalid sampler"))?;
                let interp = Interpolation::parse(sampler.get("interpolation").and_then(Value::as_str))?;
                let input = sampler.get("input").and_then(gltf::usize_of).ok_or_else(|| format!("channel {ci}: sampler has no input"))?;
                let output = sampler.get("output").and_then(gltf::usize_of).ok_or_else(|| format!("channel {ci}: sampler has no output"))?;
                let (times, tw) = g.read_floats(input)?;
                if tw != 1 {
                    return Err(format!("channel {ci}: sampler input is not SCALAR"));
                }
                let (values, width) = g.read_floats(output)?;
                let expected = if path == Path::Rotation { 4 } else { 3 };
                if width != expected {
                    return Err(format!("channel {ci}: {path:?} output has {width} components"));
                }
                let track = Track::new(times, values, width, interp, path == Path::Rotation)
                    .map_err(|e| format!("channel {ci}: {e}"))?;
                if !interpolations.contains(&interp) {
                    interpolations.push(interp);
                }
                let slot = &mut node_tracks[node][path as usize];
                if slot.is_some() {
                    warnings.push(format!("node {node} has two {path:?} channels; the later one is used"));
                }
                *slot = Some(tracks.len());
                tracks.push((node, path, track));
            }
        } else {
            warnings.push("the file has no animation; every sample is the rest pose".into());
        }
        let duration = tracks.iter().map(|(_, _, t)| t.end_time()).fold(0.0f32, f32::max);

        // ---- humanoid bones -------------------------------------------------
        let rest_world = world_matrices(&nodes, &order, |_, n| local_matrix(n));
        let mut present: BTreeMap<HumanBone, usize> = BTreeMap::new();
        if let Some(map) = ext.pointer("/humanoid/humanBones").and_then(Value::as_object) {
            for (name, v) in map {
                let Some(bone) = HumanBone::from_name(name) else {
                    warnings.push(format!("unknown humanoid bone {name:?}; skipped"));
                    continue;
                };
                let node = v.get("node").and_then(gltf::usize_of).filter(|n| *n < nodes.len());
                let node = node.ok_or_else(|| format!("humanoid bone {name} has an invalid node"))?;
                present.insert(bone, node);
            }
        }
        if present.is_empty() {
            warnings.push("the file maps no humanoid bones".into());
        }
        let mut bones: Vec<BoneBinding> = Vec::new();
        for bone in HumanBone::ALL {
            let Some(&node) = present.get(&bone) else { continue };
            let parent = bone
                .ancestors()
                .find(|a| present.contains_key(a))
                .and_then(|a| bones.iter().position(|b| b.bone == a));
            bones.push(BoneBinding { bone, node, parent, rest_world_rot: math::mat_rotation(&rest_world[node]) });
        }
        let hips_node = present.get(&HumanBone::Hips).copied();
        let rest_hips_position = hips_node.map_or([0.0; 3], |n| translation_of(&rest_world[n]));

        // ---- expressions and look-at ------------------------------------------
        let mut expressions = Vec::new();
        for (key, preset) in [("preset", true), ("custom", false)] {
            if let Some(map) = ext.pointer(&format!("/expressions/{key}")).and_then(Value::as_object) {
                for (name, v) in map {
                    let node = v.get("node").and_then(gltf::usize_of).filter(|n| *n < nodes.len());
                    let node = node.ok_or_else(|| format!("expression {name} has an invalid node"))?;
                    if preset && !PRESET_EXPRESSIONS.contains(&name.as_str()) {
                        warnings.push(format!("{name:?} is not a VRM 1.0 preset expression"));
                    }
                    expressions.push((Expression { name: name.clone(), preset }, node));
                }
            }
        }
        let look_at_node = match ext.pointer("/lookAt/node") {
            None => None,
            Some(v) => Some(gltf::usize_of(v).filter(|n| *n < nodes.len()).ok_or("lookAt has an invalid node")?),
        };

        // ---- key-time statistics ---------------------------------------------
        let mut times: Vec<f32> = tracks.iter().flat_map(|(_, _, t)| t.times.iter().copied()).collect();
        times.sort_by(f32::total_cmp);
        times.dedup_by(|a, b| (*a - *b).abs() < 1e-5);
        let estimated_fps = {
            let mut gaps: Vec<f32> = times.windows(2).map(|w| w[1] - w[0]).collect();
            gaps.sort_by(f32::total_cmp);
            gaps.get(gaps.len() / 2).filter(|g| **g > 0.0).map(|g| 1.0 / g)
        };

        let has_hips_translation = hips_node.is_some_and(|n| node_tracks[n][Path::Translation as usize].is_some());
        let mut clip = Clip {
            nodes,
            order,
            tracks,
            node_tracks,
            hips_node,
            expressions,
            look_at_node,
            duration,
            rest_hips_position,
            info: ClipInfo {
                spec_version,
                generator,
                duration,
                key_times: times.len(),
                estimated_fps,
                interpolations,
                bones: bones.iter().map(|b| b.bone).collect(),
                animated_bones: Vec::new(),
                expressions: Vec::new(),
                has_hips_translation,
                has_look_at: look_at_node.is_some(),
                rest_hips_position,
                warnings,
            },
            bones,
        };
        clip.info.expressions = clip.expressions.iter().map(|(e, _)| e.clone()).collect();
        clip.info.animated_bones = clip.find_animated_bones(&times);
        Ok(clip)
    }

    pub fn info(&self) -> &ClipInfo {
        &self.info
    }

    /// Length in seconds (the last key time over all channels).
    pub fn duration(&self) -> f32 {
        self.duration
    }

    /// Hips position at rest, in the clip's model space (metres).
    pub fn rest_hips_position(&self) -> Vec3 {
        self.rest_hips_position
    }

    /// Factor for [`Pose::hips_position`] when playing on a model whose
    /// normalized hips rest height is `target_hips_height` metres (the same
    /// rule three-vrm uses: model hips height / clip hips height).
    pub fn hips_scale(&self, target_hips_height: f32) -> f32 {
        let y = self.rest_hips_position[1];
        if y.abs() > 1e-6 { target_hips_height / y } else { 1.0 }
    }

    /// Pose at `time` seconds.
    pub fn sample(&self, time: f32, wrap: Wrap) -> Pose {
        let t = wrap_time(time, self.duration, wrap);
        let mut buf = [0.0f32; 4];
        let mut locals: Vec<(Vec3, Quat, Vec3)> = Vec::with_capacity(self.nodes.len());
        for (i, n) in self.nodes.iter().enumerate() {
            let mut trs = (n.t, n.r, n.s);
            if let Some(k) = self.node_tracks[i][Path::Translation as usize] {
                self.tracks[k].2.sample(t, &mut buf);
                trs.0 = [buf[0], buf[1], buf[2]];
            }
            if let Some(k) = self.node_tracks[i][Path::Rotation as usize] {
                self.tracks[k].2.sample(t, &mut buf);
                trs.1 = [buf[0], buf[1], buf[2], buf[3]];
            }
            if let Some(k) = self.node_tracks[i][Path::Scale as usize] {
                self.tracks[k].2.sample(t, &mut buf);
                trs.2 = [buf[0], buf[1], buf[2]];
            }
            locals.push(trs);
        }
        let world = world_matrices(&self.nodes, &self.order, |i, n| match n.matrix {
            Some(m) => m,
            None => math::trs(locals[i].0, locals[i].1, locals[i].2),
        });

        // Normalized world rotation of each bone: animated world * inverse(rest world).
        let normalized: Vec<Quat> = self
            .bones
            .iter()
            .map(|b| math::normalize(math::mul(math::mat_rotation(&world[b.node]), math::conj(b.rest_world_rot))))
            .collect();
        let bones = self
            .bones
            .iter()
            .enumerate()
            .map(|(i, b)| {
                let local = match b.parent {
                    Some(p) => math::mul(math::conj(normalized[p]), normalized[i]),
                    None => normalized[i],
                };
                (b.bone, math::normalize(local))
            })
            .collect();
        let hips_position = self
            .hips_node
            .filter(|_| self.info.has_hips_translation)
            .map(|n| translation_of(&world[n]));
        let expressions = self
            .expressions
            .iter()
            .map(|(e, node)| (e.name.clone(), locals[*node].0[0].clamp(0.0, 1.0)))
            .collect();
        let look_at = self.look_at_node.map(|n| locals[n].1);
        Pose { time: t, bones, hips_position, expressions, look_at }
    }

    /// Number of frames [`Clip::bake`] returns at `fps`. A looping clip leaves
    /// out the frame at `duration` (it equals the one at 0).
    pub fn frame_count(&self, fps: f32, wrap: Wrap) -> usize {
        if !(fps.is_finite() && fps > 0.0) {
            return 0;
        }
        let n = (self.duration * fps).round() as usize;
        match wrap {
            Wrap::Loop => n.max(1),
            Wrap::Clamp => n + 1,
        }
    }

    /// Sample every `1 / fps` seconds ("one pose per beat").
    pub fn bake(&self, fps: f32, wrap: Wrap) -> Vec<Pose> {
        (0..self.frame_count(fps, wrap))
            .map(|i| self.sample(i as f32 / fps, wrap))
            .collect()
    }

    fn find_animated_bones(&self, times: &[f32]) -> Vec<HumanBone> {
        let mut moved = vec![false; self.bones.len()];
        let first = self.sample(0.0, Wrap::Clamp);
        for &t in times {
            let pose = self.sample(t, Wrap::Clamp);
            for (i, b) in self.bones.iter().enumerate() {
                if math::angle_between(first.bones[&b.bone], pose.bones[&b.bone]) > 1e-4 {
                    moved[i] = true;
                }
            }
        }
        self.bones.iter().zip(moved).filter(|(_, m)| *m).map(|(b, _)| b.bone).collect()
    }
}

fn wrap_time(time: f32, duration: f32, wrap: Wrap) -> f32 {
    if !time.is_finite() || duration <= 0.0 {
        return 0.0;
    }
    match wrap {
        Wrap::Loop => time.rem_euclid(duration),
        Wrap::Clamp => time.clamp(0.0, duration),
    }
}

fn local_matrix(n: &Node) -> Mat4 {
    n.matrix.unwrap_or_else(|| math::trs(n.t, n.r, n.s))
}

fn translation_of(m: &Mat4) -> Vec3 {
    [m[12], m[13], m[14]]
}

fn world_matrices(nodes: &[Node], order: &[usize], local: impl Fn(usize, &Node) -> Mat4) -> Vec<Mat4> {
    let mut world = vec![MAT_IDENTITY; nodes.len()];
    for &i in order {
        let l = local(i, &nodes[i]);
        world[i] = match nodes[i].parent {
            Some(p) => math::mat_mul(&world[p], &l),
            None => l,
        };
    }
    world
}
