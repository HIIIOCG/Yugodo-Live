//! Expression names (VRM presets and the 52 ARKit blend shapes) and weights.

use std::collections::BTreeMap;

named_enum! {
    /// VRM 1.0 preset expression.
    pub enum VrmExpression {
        Happy => "happy",
        Angry => "angry",
        Sad => "sad",
        Relaxed => "relaxed",
        Surprised => "surprised",
        Aa => "aa",
        Ih => "ih",
        Ou => "ou",
        Ee => "ee",
        Oh => "oh",
        Blink => "blink",
        BlinkLeft => "blinkLeft",
        BlinkRight => "blinkRight",
        LookUp => "lookUp",
        LookDown => "lookDown",
        LookLeft => "lookLeft",
        LookRight => "lookRight",
        Neutral => "neutral",
    }
}

impl VrmExpression {
    /// Case-insensitive lookup accepting both VRM 1.0 names and the VRM 0.x
    /// preset names VMC senders use (`Joy`, `Sorrow`, `Fun`, `A`, `Blink_L`...).
    pub fn from_name_loose(text: &str) -> Option<Self> {
        use VrmExpression::*;
        let text = text.trim();
        let vrm0 = [
            ("joy", Happy),
            ("sorrow", Sad),
            ("fun", Relaxed),
            ("a", Aa),
            ("i", Ih),
            ("u", Ou),
            ("e", Ee),
            ("o", Oh),
            ("blink_l", BlinkLeft),
            ("blink_r", BlinkRight),
        ];
        if let Some((_, preset)) = vrm0.iter().find(|(name, _)| name.eq_ignore_ascii_case(text)) {
            return Some(*preset);
        }
        Self::ALL.iter().copied().find(|preset| preset.name().eq_ignore_ascii_case(text))
    }

    /// The same expression seen in a mirror.
    pub fn mirrored(self) -> Self {
        use VrmExpression::*;
        match self {
            BlinkLeft => BlinkRight,
            BlinkRight => BlinkLeft,
            LookLeft => LookRight,
            LookRight => LookLeft,
            other => other,
        }
    }
}

named_enum! {
    /// Apple ARKit face blend shape (the 52 "perfect sync" names).
    ///
    /// `Left` / `Right` are the tracked person's own left and right, as in ARKit.
    pub enum ArkitBlendShape {
        EyeBlinkLeft => "eyeBlinkLeft",
        EyeLookDownLeft => "eyeLookDownLeft",
        EyeLookInLeft => "eyeLookInLeft",
        EyeLookOutLeft => "eyeLookOutLeft",
        EyeLookUpLeft => "eyeLookUpLeft",
        EyeSquintLeft => "eyeSquintLeft",
        EyeWideLeft => "eyeWideLeft",
        EyeBlinkRight => "eyeBlinkRight",
        EyeLookDownRight => "eyeLookDownRight",
        EyeLookInRight => "eyeLookInRight",
        EyeLookOutRight => "eyeLookOutRight",
        EyeLookUpRight => "eyeLookUpRight",
        EyeSquintRight => "eyeSquintRight",
        EyeWideRight => "eyeWideRight",
        JawForward => "jawForward",
        JawLeft => "jawLeft",
        JawRight => "jawRight",
        JawOpen => "jawOpen",
        MouthClose => "mouthClose",
        MouthFunnel => "mouthFunnel",
        MouthPucker => "mouthPucker",
        MouthLeft => "mouthLeft",
        MouthRight => "mouthRight",
        MouthSmileLeft => "mouthSmileLeft",
        MouthSmileRight => "mouthSmileRight",
        MouthFrownLeft => "mouthFrownLeft",
        MouthFrownRight => "mouthFrownRight",
        MouthDimpleLeft => "mouthDimpleLeft",
        MouthDimpleRight => "mouthDimpleRight",
        MouthStretchLeft => "mouthStretchLeft",
        MouthStretchRight => "mouthStretchRight",
        MouthRollLower => "mouthRollLower",
        MouthRollUpper => "mouthRollUpper",
        MouthShrugLower => "mouthShrugLower",
        MouthShrugUpper => "mouthShrugUpper",
        MouthPressLeft => "mouthPressLeft",
        MouthPressRight => "mouthPressRight",
        MouthLowerDownLeft => "mouthLowerDownLeft",
        MouthLowerDownRight => "mouthLowerDownRight",
        MouthUpperUpLeft => "mouthUpperUpLeft",
        MouthUpperUpRight => "mouthUpperUpRight",
        BrowDownLeft => "browDownLeft",
        BrowDownRight => "browDownRight",
        BrowInnerUp => "browInnerUp",
        BrowOuterUpLeft => "browOuterUpLeft",
        BrowOuterUpRight => "browOuterUpRight",
        CheekPuff => "cheekPuff",
        CheekSquintLeft => "cheekSquintLeft",
        CheekSquintRight => "cheekSquintRight",
        NoseSneerLeft => "noseSneerLeft",
        NoseSneerRight => "noseSneerRight",
        TongueOut => "tongueOut",
    }
}

impl ArkitBlendShape {
    /// Lookup that accepts the spellings sources actually send:
    /// iFacialMocap `eyeBlink_L`, Live Link Face `EyeBlinkLeft`, VMC perfect
    /// sync `EyeBlinkLeft` or `eyeBlinkLeft`. Case-insensitive.
    pub fn from_name_loose(text: &str) -> Option<Self> {
        let text = text.trim();
        let expanded = if let Some(stem) = text.strip_suffix("_L") {
            format!("{stem}Left")
        } else if let Some(stem) = text.strip_suffix("_R") {
            format!("{stem}Right")
        } else {
            text.to_string()
        };
        Self::ALL.iter().copied().find(|shape| shape.name().eq_ignore_ascii_case(&expanded))
    }

    /// The same shape seen in a mirror (`...Left` and `...Right` swap; this
    /// also swaps `jawLeft`/`jawRight` and `mouthLeft`/`mouthRight`).
    pub fn mirrored(self) -> Self {
        let name = self.name();
        let other = if let Some(stem) = name.strip_suffix("Left") {
            format!("{stem}Right")
        } else if let Some(stem) = name.strip_suffix("Right") {
            format!("{stem}Left")
        } else {
            return self;
        };
        Self::from_name(&other).unwrap_or(self)
    }
}

/// Key of one expression weight.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum ExpressionKey {
    Vrm(VrmExpression),
    Arkit(ArkitBlendShape),
    /// A name that is neither a VRM preset nor an ARKit shape (a model's own
    /// custom expression). Kept as sent.
    Custom(String),
}

impl ExpressionKey {
    /// Classify a name: VRM preset first, then ARKit, otherwise custom.
    pub fn from_name_loose(text: &str) -> Self {
        if let Some(preset) = VrmExpression::from_name_loose(text) {
            Self::Vrm(preset)
        } else if let Some(shape) = ArkitBlendShape::from_name_loose(text) {
            Self::Arkit(shape)
        } else {
            Self::Custom(text.trim().to_string())
        }
    }

    pub fn name(&self) -> &str {
        match self {
            Self::Vrm(preset) => preset.name(),
            Self::Arkit(shape) => shape.name(),
            Self::Custom(name) => name,
        }
    }

    /// Mirrored key; custom names are left alone.
    pub fn mirrored(&self) -> Self {
        match self {
            Self::Vrm(preset) => Self::Vrm(preset.mirrored()),
            Self::Arkit(shape) => Self::Arkit(shape.mirrored()),
            Self::Custom(name) => Self::Custom(name.clone()),
        }
    }
}

impl From<VrmExpression> for ExpressionKey {
    fn from(preset: VrmExpression) -> Self {
        Self::Vrm(preset)
    }
}

impl From<ArkitBlendShape> for ExpressionKey {
    fn from(shape: ArkitBlendShape) -> Self {
        Self::Arkit(shape)
    }
}

/// Expression weights, each 0..=1.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Expressions {
    weights: BTreeMap<ExpressionKey, f32>,
}

impl Expressions {
    pub fn new() -> Self {
        Self::default()
    }

    /// Store a weight clamped to 0..=1. Non-finite values are refused and
    /// `false` is returned.
    pub fn set(&mut self, key: impl Into<ExpressionKey>, weight: f32) -> bool {
        if !weight.is_finite() {
            return false;
        }
        self.weights.insert(key.into(), weight.clamp(0.0, 1.0));
        true
    }

    pub fn get(&self, key: &ExpressionKey) -> Option<f32> {
        self.weights.get(key).copied()
    }

    pub fn remove(&mut self, key: &ExpressionKey) {
        self.weights.remove(key);
    }

    pub fn iter(&self) -> impl Iterator<Item = (&ExpressionKey, f32)> + '_ {
        self.weights.iter().map(|(key, weight)| (key, *weight))
    }

    pub fn len(&self) -> usize {
        self.weights.len()
    }

    pub fn is_empty(&self) -> bool {
        self.weights.is_empty()
    }

    /// Left and right swapped.
    pub fn mirrored(&self) -> Self {
        Self {
            weights: self.weights.iter().map(|(key, weight)| (key.mirrored(), *weight)).collect(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn there_are_52_arkit_shapes_and_18_vrm_presets() {
        assert_eq!(ArkitBlendShape::COUNT, 52);
        assert_eq!(VrmExpression::COUNT, 18);
    }

    #[test]
    fn arkit_spellings_from_every_source() {
        use ArkitBlendShape::*;
        assert_eq!(ArkitBlendShape::from_name_loose("eyeBlink_L"), Some(EyeBlinkLeft));
        assert_eq!(ArkitBlendShape::from_name_loose("mouthSmile_R"), Some(MouthSmileRight));
        assert_eq!(ArkitBlendShape::from_name_loose("EyeBlinkLeft"), Some(EyeBlinkLeft));
        assert_eq!(ArkitBlendShape::from_name_loose("jawOpen"), Some(JawOpen));
        assert_eq!(ArkitBlendShape::from_name_loose("browInnerUp"), Some(BrowInnerUp));
        assert_eq!(ArkitBlendShape::from_name_loose("HeadYaw"), None);
    }

    #[test]
    fn every_arkit_shape_mirrors_back() {
        for shape in ArkitBlendShape::ALL {
            assert_eq!(shape.mirrored().mirrored(), *shape);
        }
        assert_eq!(ArkitBlendShape::MouthLeft.mirrored(), ArkitBlendShape::MouthRight);
        assert_eq!(ArkitBlendShape::EyeLookInLeft.mirrored(), ArkitBlendShape::EyeLookInRight);
        assert_eq!(ArkitBlendShape::TongueOut.mirrored(), ArkitBlendShape::TongueOut);
    }

    #[test]
    fn vrm0_preset_names_become_vrm1() {
        use VrmExpression::*;
        let pairs = [
            ("Joy", Happy), ("Angry", Angry), ("Sorrow", Sad), ("Fun", Relaxed),
            ("A", Aa), ("I", Ih), ("U", Ou), ("E", Ee), ("O", Oh),
            ("Blink", Blink), ("Blink_L", BlinkLeft), ("Blink_R", BlinkRight),
            ("LookUp", LookUp), ("Neutral", Neutral), ("surprised", Surprised),
        ];
        for (name, preset) in pairs {
            assert_eq!(VrmExpression::from_name_loose(name), Some(preset), "{name}");
        }
    }

    #[test]
    fn keys_classify_and_weights_clamp() {
        assert_eq!(ExpressionKey::from_name_loose("Joy"), ExpressionKey::Vrm(VrmExpression::Happy));
        assert_eq!(
            ExpressionKey::from_name_loose("cheekPuff"),
            ExpressionKey::Arkit(ArkitBlendShape::CheekPuff)
        );
        assert_eq!(ExpressionKey::from_name_loose("MyWink"), ExpressionKey::Custom("MyWink".into()));

        let mut e = Expressions::new();
        assert!(e.set(VrmExpression::Aa, 1.5));
        assert!(e.set(ArkitBlendShape::EyeBlinkLeft, -0.2));
        assert!(!e.set(ArkitBlendShape::JawOpen, f32::NAN));
        assert_eq!(e.get(&VrmExpression::Aa.into()), Some(1.0));
        assert_eq!(e.get(&ArkitBlendShape::EyeBlinkLeft.into()), Some(0.0));
        assert_eq!(e.len(), 2);

        let m = e.mirrored();
        assert_eq!(m.get(&ArkitBlendShape::EyeBlinkRight.into()), Some(0.0));
        assert_eq!(m.get(&ArkitBlendShape::EyeBlinkLeft.into()), None);
    }
}
