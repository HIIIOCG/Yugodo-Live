//! RhyLive (free iPhone ARKit app) face frames to standard motion data.
//!
//! RhyLive streams OSC over UDP to the PC IP typed in the app. The port is
//! set in the app (RhyLive → Settings → Port) and has no documented default.
//! The one message relied on here is
//!
//! | Address | Arguments |
//! |---|---|
//! | `/Face` | 52 `f`: the ARKit blend shapes, 0..1 |
//!
//! Source of the format: a third-party receiver
//! (<https://github.com/Funnyguysmz/RE4R-RhyLive-Face>, `src/receiver.c`),
//! not an official document. The order of the 52 values is ARKit's
//! alphabetical order (`browDownLeft`, `browDownRight`, `browInnerUp`, ...,
//! `tongueOut`), which is what that receiver's name table starts with.
//!
//! Warudo also receives head rotation from RhyLive, but its OSC address is not
//! documented anywhere we found. Unknown addresses are therefore remembered
//! (see [`RhyLiveReceiver::unknown_addresses`]) so the card can show what a
//! real phone sends; nothing is guessed from them.

use std::collections::BTreeSet;

use crate::osc::{decode_packet, OscError};
use crate::{ArkitBlendShape, MotionFrame};

/// The address carrying the 52 blend shapes.
pub const FACE_ADDRESS: &str = "/Face";
/// Number of floats in a `/Face` message.
pub const BLENDSHAPE_COUNT: usize = 52;
/// Most distinct unknown addresses remembered.
const MAX_UNKNOWN: usize = 16;

/// The 52 ARKit shapes in the order RhyLive sends them (alphabetical).
pub fn blendshape_order() -> Vec<ArkitBlendShape> {
    let mut order = ArkitBlendShape::ALL.to_vec();
    order.sort_by_key(|shape| shape.name());
    order
}

/// Parses RhyLive datagrams. No socket in here: feed it bytes.
#[derive(Clone, Debug)]
pub struct RhyLiveReceiver {
    order: Vec<ArkitBlendShape>,
    /// Addresses seen that are not understood (at most 16, for diagnostics).
    pub unknown_addresses: BTreeSet<String>,
}

impl Default for RhyLiveReceiver {
    fn default() -> Self {
        Self::new()
    }
}

impl RhyLiveReceiver {
    pub fn new() -> Self {
        Self { order: blendshape_order(), unknown_addresses: BTreeSet::new() }
    }

    /// Decode one datagram. Returns the face frame of the last `/Face`
    /// message in it, `Ok(None)` when it had none, or the decode error.
    pub fn feed_packet(&mut self, data: &[u8], timestamp: f64) -> Result<Option<MotionFrame>, OscError> {
        let mut result = None;
        for message in decode_packet(data)? {
            if message.address != FACE_ADDRESS {
                if self.unknown_addresses.len() < MAX_UNKNOWN {
                    self.unknown_addresses.insert(message.address);
                }
                continue;
            }
            let values: Vec<f32> = message.args.iter().filter_map(|arg| arg.as_f32()).collect();
            if values.len() < BLENDSHAPE_COUNT {
                continue;
            }
            let mut frame = MotionFrame::new(timestamp);
            for (shape, value) in self.order.iter().zip(&values) {
                if value.is_finite() {
                    frame.expressions.set(*shape, value.clamp(0.0, 1.0));
                }
            }
            result = Some(frame);
        }
        Ok(result)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::osc::{encode_bundle, encode_message, OscArg, OscMessage};
    use crate::ExpressionKey;

    fn face(values: &[f32]) -> OscMessage {
        OscMessage { address: FACE_ADDRESS.into(), args: values.iter().map(|v| OscArg::Float(*v)).collect() }
    }

    fn weight(frame: &MotionFrame, shape: ArkitBlendShape) -> f32 {
        frame.expressions.get(&ExpressionKey::Arkit(shape)).unwrap_or(-1.0)
    }

    #[test]
    fn order_is_alphabetical_arkit() {
        let order = blendshape_order();
        assert_eq!(order.len(), BLENDSHAPE_COUNT);
        let first: Vec<&str> = order.iter().take(5).map(|s| s.name()).collect();
        assert_eq!(first, ["browDownLeft", "browDownRight", "browInnerUp", "browOuterUpLeft", "browOuterUpRight"]);
        assert_eq!(order[8].name(), "eyeBlinkLeft");
        assert_eq!(order[24].name(), "jawOpen");
        assert_eq!(order[51].name(), "tongueOut");
    }

    #[test]
    fn face_message_becomes_arkit_weights() {
        let order = blendshape_order();
        let mut values = vec![0.0; BLENDSHAPE_COUNT];
        let jaw = order.iter().position(|s| *s == ArkitBlendShape::JawOpen).unwrap();
        let blink = order.iter().position(|s| *s == ArkitBlendShape::EyeBlinkLeft).unwrap();
        values[jaw] = 0.7;
        values[blink] = 1.5; // out of range: clamped
        let mut receiver = RhyLiveReceiver::new();
        let frame = receiver.feed_packet(&encode_message(&face(&values)), 2.0).unwrap().unwrap();
        assert_eq!(frame.timestamp, 2.0);
        assert_eq!(frame.expressions.len(), BLENDSHAPE_COUNT);
        assert!((weight(&frame, ArkitBlendShape::JawOpen) - 0.7).abs() < 1e-6);
        assert_eq!(weight(&frame, ArkitBlendShape::EyeBlinkLeft), 1.0);
        assert!(frame.pose.is_empty());
    }

    #[test]
    fn bundle_keeps_the_last_face_and_records_unknown_addresses() {
        let mut first = vec![0.0; BLENDSHAPE_COUNT];
        first[24] = 0.2;
        let mut last = vec![0.0; BLENDSHAPE_COUNT];
        last[24] = 0.9;
        let other = OscMessage { address: "/Head".into(), args: vec![OscArg::Float(1.0)] };
        let packet = encode_bundle(&[face(&first), other, face(&last)]);
        let mut receiver = RhyLiveReceiver::new();
        let frame = receiver.feed_packet(&packet, 0.0).unwrap().unwrap();
        assert!((weight(&frame, ArkitBlendShape::JawOpen) - 0.9).abs() < 1e-6);
        assert!(receiver.unknown_addresses.contains("/Head"));
    }

    #[test]
    fn short_or_broken_packets_give_nothing() {
        let mut receiver = RhyLiveReceiver::new();
        assert_eq!(receiver.feed_packet(&encode_message(&face(&[0.5; 10])), 0.0), Ok(None));
        assert!(receiver.feed_packet(b"not osc", 0.0).is_err());
        assert!(receiver.feed_packet(&[], 0.0).is_err());
    }
}
