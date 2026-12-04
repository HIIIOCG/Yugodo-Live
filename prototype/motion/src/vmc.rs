//! VMC protocol receiving, as pure functions of datagram bytes.
//!
//! Specification: <https://protocol.vmc.info/english.html> (MIT). VMC is OSC
//! over UDP. The messages handled here are what a Performer (VSeeFace,
//! XR Animator, Webcam Motion Capture...) sends to a Marionette:
//!
//! | Address | Arguments |
//! |---|---|
//! | `/VMC/Ext/Root/Pos` | `s` name, `f` px py pz, `f` qx qy qz qw (more ignored) |
//! | `/VMC/Ext/Bone/Pos` | `s` Unity `HumanBodyBones` name, `f` px py pz, `f` qx qy qz qw |
//! | `/VMC/Ext/Blend/Val` | `s` name, `f` value |
//! | `/VMC/Ext/Blend/Apply` | none |
//! | `/VMC/Ext/OK` | `i` loaded (more ignored) |
//! | `/VMC/Ext/T` | `f` time |
//!
//! Following the specification, unknown addresses, unknown bone names and
//! extra arguments are ignored; too few arguments or wrong types drop that one
//! message. Values are in Unity coordinates and are converted to the standard
//! frame here (see [`crate::coords`]).
//!
//! Bone rotations in VMC are local rotations of the sender's model. They match
//! "rotation relative to the T-pose" when the sender's model is normalised
//! (identity rotations in the T-pose), as VRM 0.x models in Unity are.
//!
//! Expression names are VRM 0.x presets in most senders (`Joy`, `A`,
//! `Blink_L`...); they are converted to VRM 1.0 presets. ARKit names from
//! perfect-sync senders become ARKit keys; anything else stays custom.
//! Values received by `Blend/Val` take effect only at the next `Blend/Apply`.

use std::collections::{BTreeMap, VecDeque};

use glam::{Quat, Vec3};

use crate::coords::{unity_position, unity_rotation};
use crate::osc::{decode_packet, OscError, OscMessage};
use crate::{ExpressionKey, Expressions, HumanoidBone, MotionFrame};

/// Port a Marionette listens on by convention.
pub const DEFAULT_PORT: u16 = 39539;

/// Unity `HumanBodyBones` name (case-insensitive) to the VRM 1.0 bone.
///
/// VRM 1.0 added a thumb metacarpal, so Unity's `ThumbProximal`,
/// `ThumbIntermediate` and `ThumbDistal` become VRM 1.0's `ThumbMetacarpal`,
/// `ThumbProximal` and `ThumbDistal`. `LastBone` and unknown names give `None`.
pub fn unity_bone(name: &str) -> Option<HumanoidBone> {
    HumanoidBone::from_name_loose(name)
}

/// One understood VMC message, already in the standard frame.
#[derive(Clone, Debug, PartialEq)]
pub enum VmcEvent {
    Root { position: Vec3, rotation: Quat },
    Bone { bone: HumanoidBone, position: Vec3, rotation: Quat },
    BlendValue { key: ExpressionKey, value: f32 },
    BlendApply,
    Loaded(bool),
    Time(f32),
}

/// `string, 7 floats` starting at `args[0]`.
fn named_transform(message: &OscMessage) -> Option<(&str, Vec3, Quat)> {
    let args = &message.args;
    let name = args.first()?.as_str()?;
    let mut values = [0.0f32; 7];
    for (slot, arg) in values.iter_mut().zip(args.get(1..8)?) {
        *slot = arg.as_f32()?;
    }
    let position = unity_position([values[0], values[1], values[2]])?;
    let rotation = unity_rotation([values[3], values[4], values[5], values[6]])?;
    Some((name, position, rotation))
}

/// Interpret one OSC message. `None` for anything not understood.
pub fn interpret(message: &OscMessage) -> Option<VmcEvent> {
    match message.address.as_str() {
        "/VMC/Ext/Root/Pos" => {
            let (_, position, rotation) = named_transform(message)?;
            Some(VmcEvent::Root { position, rotation })
        }
        "/VMC/Ext/Bone/Pos" => {
            let (name, position, rotation) = named_transform(message)?;
            let bone = unity_bone(name)?;
            Some(VmcEvent::Bone { bone, position, rotation })
        }
        "/VMC/Ext/Blend/Val" => {
            let name = message.args.first()?.as_str()?;
            let value = message.args.get(1)?.as_f32()?;
            if name.trim().is_empty() || !value.is_finite() {
                return None;
            }
            Some(VmcEvent::BlendValue { key: ExpressionKey::from_name_loose(name), value })
        }
        "/VMC/Ext/Blend/Apply" => Some(VmcEvent::BlendApply),
        "/VMC/Ext/OK" => Some(VmcEvent::Loaded(message.args.first()?.as_i32()? == 1)),
        "/VMC/Ext/T" => Some(VmcEvent::Time(message.args.first()?.as_f32()?)),
        _ => None,
    }
}

/// Accumulates VMC messages into the latest complete state.
///
/// Bones arrive spread over many datagrams; each one keeps its latest value
/// until [`VmcReceiver::clear`]. No socket in here: feed it bytes.
#[derive(Clone, Debug, Default)]
pub struct VmcReceiver {
    root: Option<(Vec3, Quat)>,
    bones: Vec<Option<(Vec3, Quat)>>,
    pending: Expressions,
    applied: Expressions,
    loaded: Option<bool>,
    sender_time: Option<f32>,
    /// Messages understood since creation.
    pub accepted: u64,
    /// Datagrams that failed to decode since creation.
    pub rejected: u64,
    /// What has been received, for diagnostics.
    pub stats: VmcStats,
}

/// Most distinct addresses kept in [`VmcStats::recent_addresses`].
const MAX_RECENT_ADDRESSES: usize = 12;
/// Most distinct expression names kept in [`VmcStats::blend_names`].
const MAX_BLEND_NAMES: usize = 256;

/// What a VMC stream has contained so far (for a status display; nothing
/// here changes the motion).
#[derive(Clone, Debug, Default, PartialEq)]
pub struct VmcStats {
    /// Distinct OSC addresses, most recent last (understood or not).
    pub recent_addresses: VecDeque<String>,
    /// Every distinct `/VMC/Ext/Blend/Val` name as sent, with what it became.
    pub blend_names: BTreeMap<String, ExpressionKey>,
    /// `/VMCFacial/Ping` messages (the VMCFacial iPhone app looking for
    /// computers); counted, not listed among the addresses.
    pub pings: u64,
    /// `/VMC/Ext/Blend/Apply` messages: complete expression frames.
    pub applies: u64,
}

/// What the VMCFacial app sends while searching for computers.
pub const VMCFACIAL_PING: &str = "/VMCFacial/Ping";

impl VmcStats {
    fn saw_address(&mut self, address: &str) {
        if let Some(at) = self.recent_addresses.iter().position(|a| a == address) {
            self.recent_addresses.remove(at);
        } else if self.recent_addresses.len() >= MAX_RECENT_ADDRESSES {
            self.recent_addresses.pop_front();
        }
        self.recent_addresses.push_back(address.to_string());
    }

    fn saw_blend(&mut self, name: &str, key: &ExpressionKey) {
        if self.blend_names.len() < MAX_BLEND_NAMES || self.blend_names.contains_key(name) {
            self.blend_names.insert(name.to_string(), key.clone());
        }
    }

    /// Names that became a VRM preset or an ARKit shape.
    pub fn matched(&self) -> impl Iterator<Item = (&str, &ExpressionKey)> + '_ {
        self.blend_names.iter().filter(|(_, k)| !matches!(k, ExpressionKey::Custom(_))).map(|(n, k)| (n.as_str(), k))
    }

    /// Names that are neither (kept as the model's own custom expressions).
    pub fn unknown(&self) -> impl Iterator<Item = &str> + '_ {
        self.blend_names.iter().filter(|(_, k)| matches!(k, ExpressionKey::Custom(_))).map(|(n, _)| n.as_str())
    }
}

impl VmcReceiver {
    pub fn new() -> Self {
        Self { bones: vec![None; HumanoidBone::COUNT], ..Self::default() }
    }

    /// Decode one datagram and apply what it contains. Returns how many
    /// messages were understood, or the decode error (nothing is applied then).
    pub fn feed_packet(&mut self, data: &[u8]) -> Result<usize, OscError> {
        let messages = match decode_packet(data) {
            Ok(messages) => messages,
            Err(error) => {
                self.rejected += 1;
                return Err(error);
            }
        };
        let mut understood = 0;
        for message in &messages {
            if message.address == VMCFACIAL_PING {
                self.stats.pings += 1;
                continue;
            }
            self.stats.saw_address(&message.address);
            let Some(event) = interpret(message) else { continue };
            if let (VmcEvent::BlendValue { key, .. }, Some(name)) = (&event, message.args.first().and_then(|a| a.as_str())) {
                self.stats.saw_blend(name.trim(), key);
            }
            self.apply(event);
            understood += 1;
        }
        self.accepted += understood as u64;
        Ok(understood)
    }

    pub fn apply(&mut self, event: VmcEvent) {
        if self.bones.len() != HumanoidBone::COUNT {
            self.bones = vec![None; HumanoidBone::COUNT];
        }
        match event {
            VmcEvent::Root { position, rotation } => self.root = Some((position, rotation)),
            VmcEvent::Bone { bone, position, rotation } => {
                self.bones[bone.index()] = Some((position, rotation));
            }
            VmcEvent::BlendValue { key, value } => {
                self.pending.set(key, value);
            }
            VmcEvent::BlendApply => {
                self.applied = std::mem::take(&mut self.pending);
                self.stats.applies += 1;
            }
            VmcEvent::Loaded(loaded) => self.loaded = Some(loaded),
            VmcEvent::Time(time) => self.sender_time = Some(time),
        }
    }

    /// Whether the sender reported a loaded model (`/VMC/Ext/OK`).
    pub fn loaded(&self) -> Option<bool> {
        self.loaded
    }

    /// The sender's own clock from `/VMC/Ext/T`.
    pub fn sender_time(&self) -> Option<f32> {
        self.sender_time
    }

    /// Forget everything received (bones, root, expressions).
    pub fn clear(&mut self) {
        *self = Self { accepted: self.accepted, rejected: self.rejected, stats: self.stats.clone(), ..Self::new() };
    }

    /// Whether a rotation for `bone` has been received.
    pub fn has_bone(&self, bone: HumanoidBone) -> bool {
        matches!(self.bones.get(bone.index()), Some(Some(_)))
    }

    /// The current state as standard data stamped with `timestamp`.
    ///
    /// The VMC root transform is folded into the hips: hips rotation becomes
    /// `root * hips`, hips position `root_position + root * hips_position`.
    /// Positions of other bones are dropped (the character's own bone lengths
    /// are used).
    pub fn frame(&self, timestamp: f64) -> MotionFrame {
        let mut frame = MotionFrame::new(timestamp);
        for (bone, slot) in HumanoidBone::ALL.iter().zip(&self.bones) {
            if let Some((_, rotation)) = slot {
                frame.pose.set(*bone, *rotation);
            }
        }
        let hips = self.bones.get(HumanoidBone::Hips.index()).copied().flatten();
        if let Some((hips_position, hips_rotation)) = hips {
            let (root_position, root_rotation) = self.root.unwrap_or((Vec3::ZERO, Quat::IDENTITY));
            frame.pose.set(HumanoidBone::Hips, root_rotation * hips_rotation);
            frame.pose.hips_position = Some(root_position + root_rotation * hips_position);
        }
        frame.expressions = self.applied.clone();
        frame
    }

    /// Only what a face source needs: the applied expressions and the head,
    /// neck and eye rotations (`/VMC/Ext/Blend/*` and those four bones).
    /// The rest of the body is left to the body source.
    pub fn face_frame(&self, timestamp: f64) -> MotionFrame {
        let mut frame = MotionFrame::new(timestamp);
        for bone in FACE_BONES {
            if let Some(Some((_, rotation))) = self.bones.get(bone.index()) {
                frame.pose.set(bone, *rotation);
            }
        }
        frame.expressions = self.applied.clone();
        frame
    }
}

/// The bones a VMC face source passes on.
pub const FACE_BONES: [HumanoidBone; 4] =
    [HumanoidBone::Neck, HumanoidBone::Head, HumanoidBone::LeftEye, HumanoidBone::RightEye];

#[cfg(test)]
mod tests {
    use super::*;
    use crate::coords::angle_between;
    use crate::osc::{encode_bundle, encode_message, OscArg};
    use crate::{ArkitBlendShape, VrmExpression};
    use std::f32::consts::FRAC_PI_2;

    fn transform(address: &str, name: &str, p: [f32; 3], q: [f32; 4]) -> OscMessage {
        let mut args = vec![OscArg::String(name.into())];
        args.extend(p.iter().chain(q.iter()).map(|v| OscArg::Float(*v)));
        OscMessage { address: address.into(), args }
    }

    fn blend(name: &str, value: f32) -> OscMessage {
        OscMessage {
            address: "/VMC/Ext/Blend/Val".into(),
            args: vec![OscArg::String(name.into()), OscArg::Float(value)],
        }
    }

    fn apply() -> OscMessage {
        OscMessage { address: "/VMC/Ext/Blend/Apply".into(), args: vec![] }
    }

    /// `/VMC/Ext/Bone/Pos "Head" 0 0 0  0 0 0 1`, written out byte by byte.
    const HEAD_IDENTITY: &[u8] = &[
        b'/', b'V', b'M', b'C', b'/', b'E', b'x', b't', b'/', b'B', b'o', b'n', b'e', b'/', b'P', b'o',
        b's', 0, 0, 0, // address (17 + 3)
        b',', b's', b'f', b'f', b'f', b'f', b'f', b'f', b'f', 0, 0, 0, // ",sfffffff" (9 + 3)
        b'H', b'e', b'a', b'd', 0, 0, 0, 0, // "Head"
        0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, // position 0, 0, 0
        0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, // qx qy qz = 0
        0x3f, 0x80, 0, 0, // qw = 1.0
    ];

    #[test]
    fn hand_written_bone_packet() {
        let mut receiver = VmcReceiver::new();
        assert_eq!(receiver.feed_packet(HEAD_IDENTITY), Ok(1));
        let frame = receiver.frame(0.0);
        assert_eq!(frame.pose.get(HumanoidBone::Head), Some(Quat::IDENTITY));
        assert_eq!(frame.pose.len(), 1);
    }

    #[test]
    fn bone_rotations_are_converted_from_unity() {
        // Unity: left upper arm turned +90 degrees about Unity Y.
        let half = FRAC_PI_2 / 2.0;
        let q = [0.0, half.sin(), 0.0, half.cos()];
        let message = transform("/VMC/Ext/Bone/Pos", "LeftUpperArm", [0.1, 1.4, 0.0], q);
        let Some(VmcEvent::Bone { bone, position, rotation }) = interpret(&message) else {
            panic!("bone not understood");
        };
        assert_eq!(bone, HumanoidBone::LeftUpperArm);
        assert_eq!(position, Vec3::new(-0.1, 1.4, 0.0));
        assert!(angle_between(rotation, Quat::from_rotation_y(-FRAC_PI_2)) < 1e-5);
    }

    #[test]
    fn thumbs_are_renamed_for_vrm1() {
        assert_eq!(unity_bone("LeftThumbProximal"), Some(HumanoidBone::LeftThumbMetacarpal));
        assert_eq!(unity_bone("LeftThumbIntermediate"), Some(HumanoidBone::LeftThumbProximal));
        assert_eq!(unity_bone("RightThumbDistal"), Some(HumanoidBone::RightThumbDistal));
        assert_eq!(unity_bone("UpperChest"), Some(HumanoidBone::UpperChest));
        assert_eq!(unity_bone("LastBone"), None);
    }

    #[test]
    fn root_is_folded_into_hips() {
        let mut receiver = VmcReceiver::new();
        let turn = Quat::from_rotation_y(FRAC_PI_2); // Unity frame
        let packet = encode_bundle(&[
            transform("/VMC/Ext/Root/Pos", "root", [1.0, 0.0, 0.0], turn.to_array()),
            transform("/VMC/Ext/Bone/Pos", "Hips", [0.0, 0.9, 0.0], [0.0, 0.0, 0.0, 1.0]),
        ]);
        assert_eq!(receiver.feed_packet(&packet), Ok(2));
        let frame = receiver.frame(2.0);
        let hips = frame.pose.get(HumanoidBone::Hips).unwrap();
        assert!(angle_between(hips, Quat::from_rotation_y(-FRAC_PI_2)) < 1e-5);
        let position = frame.pose.hips_position.unwrap();
        assert!((position - Vec3::new(-1.0, 0.9, 0.0)).length() < 1e-5);
    }

    #[test]
    fn expressions_wait_for_apply_and_use_vrm1_names() {
        let mut receiver = VmcReceiver::new();
        receiver
            .feed_packet(&encode_bundle(&[blend("Joy", 0.8), blend("A", 0.3), blend("eyeBlinkLeft", 1.0)]))
            .unwrap();
        assert!(receiver.frame(0.0).expressions.is_empty(), "nothing before Apply");

        receiver.feed_packet(&encode_message(&apply())).unwrap();
        let e = receiver.frame(0.0).expressions;
        assert_eq!(e.get(&VrmExpression::Happy.into()), Some(0.8));
        assert_eq!(e.get(&VrmExpression::Aa.into()), Some(0.3));
        assert_eq!(e.get(&ArkitBlendShape::EyeBlinkLeft.into()), Some(1.0));

        // The next round replaces the previous one as a whole.
        receiver.feed_packet(&encode_bundle(&[blend("Blink_L", 0.5), apply()])).unwrap();
        let e = receiver.frame(0.0).expressions;
        assert_eq!(e.len(), 1);
        assert_eq!(e.get(&VrmExpression::BlinkLeft.into()), Some(0.5));
    }

    #[test]
    fn spec_rules_for_odd_messages() {
        // Extra arguments are ignored.
        let mut long = transform("/VMC/Ext/Root/Pos", "root", [0.0; 3], [0.0, 0.0, 0.0, 1.0]);
        long.args.extend([1.0, 1.0, 1.0, 0.0, 0.0, 0.0].map(OscArg::Float));
        assert!(interpret(&long).is_some());

        // Too few arguments, wrong types, unknown names and addresses: ignored.
        let mut short = transform("/VMC/Ext/Bone/Pos", "Head", [0.0; 3], [0.0, 0.0, 0.0, 1.0]);
        short.args.pop();
        assert!(interpret(&short).is_none());
        let mut wrong = transform("/VMC/Ext/Bone/Pos", "Head", [0.0; 3], [0.0, 0.0, 0.0, 1.0]);
        wrong.args[4] = OscArg::Int(0);
        assert!(interpret(&wrong).is_none());
        assert!(interpret(&transform("/VMC/Ext/Bone/Pos", "Tail", [0.0; 3], [0.0, 0.0, 0.0, 1.0])).is_none());
        assert!(interpret(&transform("/VMC/Ext/Bone/Pos", "Head", [0.0; 3], [0.0; 4])).is_none());
        assert!(interpret(&OscMessage { address: "/VMC/Ext/Cam".into(), args: vec![] }).is_none());

        let ok = OscMessage { address: "/VMC/Ext/OK".into(), args: vec![OscArg::Int(1), OscArg::Int(3)] };
        assert_eq!(interpret(&ok), Some(VmcEvent::Loaded(true)));
        let t = OscMessage { address: "/VMC/Ext/T".into(), args: vec![OscArg::Float(12.5)] };
        assert_eq!(interpret(&t), Some(VmcEvent::Time(12.5)));
    }

    #[test]
    fn bad_datagrams_count_as_rejected() {
        let mut receiver = VmcReceiver::new();
        assert!(receiver.feed_packet(b"garbage").is_err());
        assert!(receiver.feed_packet(&HEAD_IDENTITY[..HEAD_IDENTITY.len() - 2]).is_err());
        assert_eq!(receiver.rejected, 2);
        assert!(receiver.frame(0.0).pose.is_empty());

        receiver.feed_packet(HEAD_IDENTITY).unwrap();
        receiver.clear();
        assert!(receiver.frame(0.0).pose.is_empty());
        assert_eq!(receiver.accepted, 1);
    }

    #[test]
    fn a_full_body_bundle_fits_the_1500_byte_advice_when_split() {
        // Sanity check for a future sender: one bone message is small enough
        // that a 1500-byte bundle holds well over ten of them.
        let one = encode_message(&transform("/VMC/Ext/Bone/Pos", "LeftIndexIntermediate", [0.0; 3], [0.0, 0.0, 0.0, 1.0]));
        assert!(one.len() < 100, "{}", one.len());
    }

    #[test]
    fn face_frame_keeps_expressions_and_head_bones_only() {
        use crate::osc::{encode_bundle, OscArg, OscMessage};
        let bone = |name: &str, q: [f32; 4]| OscMessage {
            address: "/VMC/Ext/Bone/Pos".into(),
            args: [OscArg::String(name.into())]
                .into_iter()
                .chain([0.0, 0.0, 0.0, q[0], q[1], q[2], q[3]].map(OscArg::Float))
                .collect(),
        };
        let blend = |name: &str, v: f32| OscMessage {
            address: "/VMC/Ext/Blend/Val".into(),
            args: vec![OscArg::String(name.into()), OscArg::Float(v)],
        };
        let apply = OscMessage { address: "/VMC/Ext/Blend/Apply".into(), args: vec![] };
        let turn = [0.0, 0.258_819, 0.0, 0.965_926];
        let mut receiver = VmcReceiver::new();
        let packet = encode_bundle(&[
            bone("Head", turn),
            bone("LeftUpperArm", turn),
            blend("Joy", 0.8),
            blend("eyeBlinkLeft", 0.5),
            apply,
        ]);
        receiver.feed_packet(&packet).unwrap();
        let face = receiver.face_frame(1.0);
        assert!(face.pose.get(HumanoidBone::Head).is_some());
        assert!(face.pose.get(HumanoidBone::LeftUpperArm).is_none());
        assert_eq!(face.pose.len(), 1);
        assert_eq!(face.expressions.get(&ExpressionKey::Vrm(crate::VrmExpression::Happy)), Some(0.8));
        assert_eq!(face.expressions.get(&ExpressionKey::Arkit(crate::ArkitBlendShape::EyeBlinkLeft)), Some(0.5));
    }

    #[test]
    fn arkit_names_in_any_case_and_vrm0_presets() {
        use crate::osc::{encode_bundle, OscArg, OscMessage};
        use crate::{ArkitBlendShape as A, VrmExpression as V};
        let blend = |name: &str, v: f32| OscMessage {
            address: "/VMC/Ext/Blend/Val".into(),
            args: vec![OscArg::String(name.into()), OscArg::Float(v)],
        };
        let mut messages: Vec<OscMessage> = vec![
            blend("eyeBlinkLeft", 0.1),
            blend("EyeBlinkRight", 0.2),
            blend("JAWOPEN", 0.3),
            blend("mouthSmile_L", 0.4),
            blend("Blink", 0.5),
            blend("A", 0.6),
            blend("Joy", 0.7),
            blend("MyCustomFace", 0.8),
        ];
        // All 52 ARKit names in PascalCase, the way some senders spell them.
        let pascal: Vec<String> = A::ALL
            .iter()
            .map(|a| {
                let n = a.name();
                n[..1].to_uppercase() + &n[1..]
            })
            .collect();
        messages.extend(pascal.iter().map(|n| blend(n, 0.05)));
        messages.push(OscMessage { address: "/VMC/Ext/Blend/Apply".into(), args: vec![] });
        messages.push(OscMessage { address: "/Some/Unknown".into(), args: vec![] });
        let mut receiver = VmcReceiver::new();
        receiver.feed_packet(&encode_bundle(&messages)).unwrap();
        let frame = receiver.face_frame(0.0);
        let get = |k: ExpressionKey| frame.expressions.get(&k);
        // The PascalCase copies came later in the bundle and win.
        assert_eq!(get(A::EyeBlinkLeft.into()), Some(0.05));
        assert_eq!(get(V::Blink.into()), Some(0.5));
        assert_eq!(get(V::Aa.into()), Some(0.6));
        assert_eq!(get(V::Happy.into()), Some(0.7));
        assert_eq!(get(ExpressionKey::Custom("MyCustomFace".into())), Some(0.8));
        let arkit = frame.expressions.iter().filter(|(k, _)| matches!(k, ExpressionKey::Arkit(_))).count();
        assert_eq!(arkit, 52);

        let stats = &receiver.stats;
        assert_eq!(stats.blend_names.len(), 8 + 52 - 1, "EyeBlinkRight is sent twice");
        assert_eq!(stats.unknown().collect::<Vec<_>>(), ["MyCustomFace"]);
        assert_eq!(stats.blend_names["mouthSmile_L"], ExpressionKey::Arkit(A::MouthSmileLeft));
        assert_eq!(stats.blend_names["JAWOPEN"], ExpressionKey::Arkit(A::JawOpen));
        assert_eq!(
            stats.recent_addresses.iter().map(String::as_str).collect::<Vec<_>>(),
            ["/VMC/Ext/Blend/Val", "/VMC/Ext/Blend/Apply", "/Some/Unknown"]
        );
        assert!(!receiver.has_bone(HumanoidBone::Head));
    }

    /// One frame exactly as the VMCFacial iPhone app sends it (read from its
    /// code): `/VMC/Ext/OK`, `/VMC/Ext/T`, Head / LeftEye / RightEye bones
    /// (no Neck, no Root; ARKit `(x, y, z, w)` sent as Unity `(x, -y, -z, w)`),
    /// all 52 Perfect Sync PascalCase names plus, in "Both" mode, the VRM 0.x
    /// set, one `/VMC/Ext/Blend/Apply` at the end; split into `#bundle`s of
    /// at most 1200 bytes.
    fn vmcfacial_frame(value: f32, arkit_head: Quat, arkit_eyes: Quat, both: bool) -> Vec<Vec<u8>> {
        use crate::osc::{encode_bundle, encode_message, OscArg, OscMessage};
        let bone = |name: &str, q: Quat| OscMessage {
            address: "/VMC/Ext/Bone/Pos".into(),
            args: [OscArg::String(name.into())]
                .into_iter()
                .chain([0.0, 0.0, 0.0, q.x, -q.y, -q.z, q.w].map(OscArg::Float))
                .collect(),
        };
        let blend = |name: &str, v: f32| OscMessage {
            address: "/VMC/Ext/Blend/Val".into(),
            args: vec![OscArg::String(name.into()), OscArg::Float(v)],
        };
        let mut messages = vec![
            OscMessage { address: "/VMC/Ext/OK".into(), args: vec![OscArg::Int(1)] },
            OscMessage { address: "/VMC/Ext/T".into(), args: vec![OscArg::Float(12.5)] },
            bone("Head", arkit_head),
            bone("LeftEye", arkit_eyes),
            bone("RightEye", arkit_eyes),
        ];
        for shape in crate::ArkitBlendShape::ALL {
            let n = shape.name();
            messages.push(blend(&(n[..1].to_uppercase() + &n[1..]), value));
        }
        if both {
            for name in ["Blink_L", "Blink_R", "A", "I", "U", "E", "O", "Joy"] {
                messages.push(blend(name, value));
            }
        }
        messages.push(OscMessage { address: "/VMC/Ext/Blend/Apply".into(), args: vec![] });
        // Greedy split into bundles of at most 1200 bytes, as the app does.
        let mut bundles = Vec::new();
        let mut current: Vec<OscMessage> = Vec::new();
        for message in messages {
            let mut trial = current.clone();
            trial.push(message.clone());
            if !current.is_empty() && encode_bundle(&trial).len() > 1200 {
                bundles.push(encode_bundle(&current));
                current = vec![message];
            } else {
                current = trial;
            }
        }
        bundles.push(encode_bundle(&current));
        assert!(bundles.iter().all(|b| b.len() <= 1200));
        assert!(encode_message(&blend("x", 0.0)).len() < 1200);
        bundles
    }

    #[test]
    fn vmcfacial_frames_apply_whole_never_partial() {
        use crate::{ArkitBlendShape as A, VrmExpression as V};
        // ARKit's face frame is the standard frame (+X the face's own left,
        // +Y up, +Z out of the face): head turned 20 degrees to the user's
        // left, eyes 10 degrees up.
        let head = Quat::from_rotation_y(20f32.to_radians());
        let eyes = Quat::from_rotation_x(-10f32.to_radians());
        let first = vmcfacial_frame(0.1, Quat::IDENTITY, Quat::IDENTITY, true);
        let second = vmcfacial_frame(0.9, head, eyes, true);
        assert!(second.len() >= 3, "one frame spans {} datagrams", second.len());

        let mut receiver = VmcReceiver::new();
        for datagram in &first {
            receiver.feed_packet(datagram).unwrap();
        }
        let get = |r: &VmcReceiver, k: ExpressionKey| r.face_frame(0.0).expressions.get(&k).unwrap();
        assert_eq!(get(&receiver, A::JawOpen.into()), 0.1);
        // Every datagram but the last of the next frame: the expressions
        // stay those of the previous complete frame (no flicker).
        for datagram in &second[..second.len() - 1] {
            receiver.feed_packet(datagram).unwrap();
            assert_eq!(get(&receiver, A::JawOpen.into()), 0.1);
            assert_eq!(get(&receiver, A::TongueOut.into()), 0.1);
            assert_eq!(get(&receiver, V::BlinkLeft.into()), 0.1);
        }
        receiver.feed_packet(second.last().unwrap()).unwrap();
        let face = receiver.face_frame(1.0);
        let arkit = face.expressions.iter().filter(|(k, _)| matches!(k, ExpressionKey::Arkit(_))).count();
        assert_eq!(arkit, 52);
        for key in [A::EyeBlinkLeft.into(), A::BrowOuterUpLeft.into(), A::MouthSmileRight.into(), A::TongueOut.into()] {
            assert_eq!(face.expressions.get(&key), Some(0.9), "{key:?}");
        }
        for preset in [V::BlinkLeft, V::BlinkRight, V::Aa, V::Ih, V::Ou, V::Ee, V::Oh, V::Happy] {
            assert_eq!(face.expressions.get(&preset.into()), Some(0.9), "{preset:?}");
        }

        // Pose: head and both eyes, no neck; the round trip ARKit -> Unity
        // (x, -y, -z, w) -> standard gives back the ARKit rotation.
        assert!(face.pose.get(HumanoidBone::Neck).is_none());
        let got = face.pose.get(HumanoidBone::Head).unwrap();
        assert!(got.angle_between(head) < 1e-4, "{got:?}");
        let forward = got * Vec3::Z;
        assert!(forward.x > 0.3, "turned toward the character's own left (+X): {forward:?}");
        assert!(face.pose.get(HumanoidBone::LeftEye).unwrap().angle_between(eyes) < 1e-4);
        assert!((face.pose.get(HumanoidBone::RightEye).unwrap() * Vec3::Z).y > 0.1, "eyes look up");

        // Diagnostics: everything matched, OK/T/Apply listed.
        let stats = &receiver.stats;
        assert_eq!(stats.blend_names.len(), 60);
        assert_eq!(stats.unknown().count(), 0);
        assert!(stats.recent_addresses.iter().any(|a| a == "/VMC/Ext/OK"));
        assert_eq!(receiver.loaded(), Some(true));
        assert_eq!(receiver.sender_time(), Some(12.5));
        assert_eq!(stats.applies, 2);
    }

    #[test]
    fn vmcfacial_ping_is_counted_not_listed() {
        use crate::osc::{encode_message, OscMessage};
        let mut receiver = VmcReceiver::new();
        let ping = encode_message(&OscMessage { address: VMCFACIAL_PING.into(), args: vec![] });
        receiver.feed_packet(&ping).unwrap();
        receiver.feed_packet(&ping).unwrap();
        assert_eq!(receiver.stats.pings, 2);
        assert!(receiver.stats.recent_addresses.is_empty());
        assert!(receiver.face_frame(0.0).expressions.is_empty());
    }
}
