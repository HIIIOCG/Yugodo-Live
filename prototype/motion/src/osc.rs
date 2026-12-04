//! OSC 1.0 packets (messages and bundles) as bytes.
//!
//! Decoding is a pure function of the datagram's bytes, so it is tested with
//! hand-written packets and never needs a socket. The small encoder exists
//! for tests and for a future VMC sender.

use std::fmt;

/// Deepest bundle nesting accepted.
const MAX_DEPTH: usize = 8;

/// One OSC argument.
#[derive(Clone, Debug, PartialEq)]
pub enum OscArg {
    Int(i32),
    Float(f32),
    String(String),
    Blob(Vec<u8>),
    Long(i64),
    Double(f64),
    TimeTag(u64),
    Char(char),
    Color(u32),
    Midi([u8; 4]),
    True,
    False,
    Nil,
    Infinitum,
    Array(Vec<OscArg>),
}

impl OscArg {
    /// The value as `f32` when it is a float or double.
    pub fn as_f32(&self) -> Option<f32> {
        match self {
            Self::Float(v) => Some(*v),
            Self::Double(v) => Some(*v as f32),
            _ => None,
        }
    }

    pub fn as_str(&self) -> Option<&str> {
        match self {
            Self::String(s) => Some(s),
            _ => None,
        }
    }

    pub fn as_i32(&self) -> Option<i32> {
        match self {
            Self::Int(v) => Some(*v),
            _ => None,
        }
    }
}

/// One OSC message.
#[derive(Clone, Debug, PartialEq)]
pub struct OscMessage {
    pub address: String,
    pub args: Vec<OscArg>,
}

/// Why a datagram could not be decoded.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum OscError {
    Empty,
    Truncated(&'static str),
    MissingTerminator,
    InvalidUtf8,
    BadAddress,
    BadTypeTags,
    UnsupportedTag(char),
    UnbalancedArray,
    BadBundleElement,
    TooDeep,
}

impl fmt::Display for OscError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Empty => write!(f, "OSC packet is empty"),
            Self::Truncated(what) => write!(f, "OSC {what} runs past the end of the packet"),
            Self::MissingTerminator => write!(f, "OSC string has no null terminator"),
            Self::InvalidUtf8 => write!(f, "OSC string is not valid UTF-8"),
            Self::BadAddress => write!(f, "OSC address must start with '/'"),
            Self::BadTypeTags => write!(f, "OSC type tags must start with ','"),
            Self::UnsupportedTag(tag) => write!(f, "unsupported OSC type tag {tag:?}"),
            Self::UnbalancedArray => write!(f, "OSC array brackets do not match"),
            Self::BadBundleElement => write!(f, "OSC bundle element has an invalid size"),
            Self::TooDeep => write!(f, "OSC bundles are nested too deeply"),
        }
    }
}

impl std::error::Error for OscError {}

const BUNDLE_TAG: &[u8; 8] = b"#bundle\0";

/// Decode one UDP datagram into its messages (bundles are flattened, in order).
pub fn decode_packet(data: &[u8]) -> Result<Vec<OscMessage>, OscError> {
    let mut out = Vec::new();
    decode_into(data, 0, &mut out)?;
    Ok(out)
}

fn decode_into(data: &[u8], depth: usize, out: &mut Vec<OscMessage>) -> Result<(), OscError> {
    if depth > MAX_DEPTH {
        return Err(OscError::TooDeep);
    }
    if data.is_empty() {
        return Err(OscError::Empty);
    }
    if !data.starts_with(BUNDLE_TAG) {
        out.push(decode_message(data)?);
        return Ok(());
    }
    if data.len() < 16 {
        return Err(OscError::Truncated("bundle time tag"));
    }
    let mut offset = 16;
    while offset < data.len() {
        let size = read_i32(data, &mut offset, "bundle element size")?;
        let size = usize::try_from(size).map_err(|_| OscError::BadBundleElement)?;
        if size == 0 || !size.is_multiple_of(4) {
            return Err(OscError::BadBundleElement);
        }
        let end = offset.checked_add(size).ok_or(OscError::BadBundleElement)?;
        let element = data.get(offset..end).ok_or(OscError::Truncated("bundle element"))?;
        decode_into(element, depth + 1, out)?;
        offset = end;
    }
    Ok(())
}

fn decode_message(data: &[u8]) -> Result<OscMessage, OscError> {
    let mut offset = 0;
    let address = read_string(data, &mut offset)?;
    if !address.starts_with('/') {
        return Err(OscError::BadAddress);
    }
    // A message with no type tag string at all is allowed by old senders.
    if offset >= data.len() {
        return Ok(OscMessage { address, args: Vec::new() });
    }
    let tags = read_string(data, &mut offset)?;
    let Some(tags) = tags.strip_prefix(',') else {
        return Err(OscError::BadTypeTags);
    };

    let mut stack: Vec<Vec<OscArg>> = vec![Vec::new()];
    for tag in tags.chars() {
        let arg = match tag {
            'i' => OscArg::Int(read_i32(data, &mut offset, "int32")?),
            'f' => OscArg::Float(f32::from_bits(read_u32(data, &mut offset, "float32")?)),
            's' | 'S' => OscArg::String(read_string(data, &mut offset)?),
            'b' => {
                let size = read_i32(data, &mut offset, "blob size")?;
                let size = usize::try_from(size).map_err(|_| OscError::Truncated("blob"))?;
                let bytes = take(data, &mut offset, size, "blob")?.to_vec();
                offset = align(offset);
                if offset > data.len() {
                    return Err(OscError::Truncated("blob padding"));
                }
                OscArg::Blob(bytes)
            }
            'h' => OscArg::Long(read_u64(data, &mut offset, "int64")? as i64),
            'd' => OscArg::Double(f64::from_bits(read_u64(data, &mut offset, "float64")?)),
            't' => OscArg::TimeTag(read_u64(data, &mut offset, "time tag")?),
            'c' => {
                let code = read_u32(data, &mut offset, "char")?;
                OscArg::Char(char::from_u32(code).unwrap_or(char::REPLACEMENT_CHARACTER))
            }
            'r' => OscArg::Color(read_u32(data, &mut offset, "color")?),
            'm' => {
                let bytes = take(data, &mut offset, 4, "MIDI")?;
                OscArg::Midi([bytes[0], bytes[1], bytes[2], bytes[3]])
            }
            'T' => OscArg::True,
            'F' => OscArg::False,
            'N' => OscArg::Nil,
            'I' => OscArg::Infinitum,
            '[' => {
                stack.push(Vec::new());
                continue;
            }
            ']' => {
                if stack.len() < 2 {
                    return Err(OscError::UnbalancedArray);
                }
                let items = stack.pop().unwrap_or_default();
                OscArg::Array(items)
            }
            other => return Err(OscError::UnsupportedTag(other)),
        };
        if let Some(top) = stack.last_mut() {
            top.push(arg);
        }
    }
    if stack.len() != 1 {
        return Err(OscError::UnbalancedArray);
    }
    let args = stack.pop().unwrap_or_default();
    Ok(OscMessage { address, args })
}

fn align(offset: usize) -> usize {
    (offset + 3) & !3
}

fn take<'a>(data: &'a [u8], offset: &mut usize, size: usize, what: &'static str) -> Result<&'a [u8], OscError> {
    let end = offset.checked_add(size).ok_or(OscError::Truncated(what))?;
    let bytes = data.get(*offset..end).ok_or(OscError::Truncated(what))?;
    *offset = end;
    Ok(bytes)
}

fn read_u32(data: &[u8], offset: &mut usize, what: &'static str) -> Result<u32, OscError> {
    let bytes = take(data, offset, 4, what)?;
    Ok(u32::from_be_bytes([bytes[0], bytes[1], bytes[2], bytes[3]]))
}

fn read_i32(data: &[u8], offset: &mut usize, what: &'static str) -> Result<i32, OscError> {
    read_u32(data, offset, what).map(|v| v as i32)
}

fn read_u64(data: &[u8], offset: &mut usize, what: &'static str) -> Result<u64, OscError> {
    let bytes = take(data, offset, 8, what)?;
    let mut array = [0u8; 8];
    array.copy_from_slice(bytes);
    Ok(u64::from_be_bytes(array))
}

fn read_string(data: &[u8], offset: &mut usize) -> Result<String, OscError> {
    let rest = data.get(*offset..).ok_or(OscError::Truncated("string"))?;
    if rest.is_empty() {
        return Err(OscError::Truncated("string"));
    }
    let length = rest.iter().position(|b| *b == 0).ok_or(OscError::MissingTerminator)?;
    let text = std::str::from_utf8(&rest[..length]).map_err(|_| OscError::InvalidUtf8)?;
    let next = align(*offset + length + 1);
    if next > data.len() {
        return Err(OscError::Truncated("string padding"));
    }
    *offset = next;
    Ok(text.to_string())
}

// ---- encoding -------------------------------------------------------------

fn push_string(out: &mut Vec<u8>, text: &str) {
    out.extend_from_slice(text.as_bytes());
    out.push(0);
    while !out.len().is_multiple_of(4) {
        out.push(0);
    }
}

fn push_arg_tags(tags: &mut String, arg: &OscArg) {
    match arg {
        OscArg::Int(_) => tags.push('i'),
        OscArg::Float(_) => tags.push('f'),
        OscArg::String(_) => tags.push('s'),
        OscArg::Blob(_) => tags.push('b'),
        OscArg::Long(_) => tags.push('h'),
        OscArg::Double(_) => tags.push('d'),
        OscArg::TimeTag(_) => tags.push('t'),
        OscArg::Char(_) => tags.push('c'),
        OscArg::Color(_) => tags.push('r'),
        OscArg::Midi(_) => tags.push('m'),
        OscArg::True => tags.push('T'),
        OscArg::False => tags.push('F'),
        OscArg::Nil => tags.push('N'),
        OscArg::Infinitum => tags.push('I'),
        OscArg::Array(items) => {
            tags.push('[');
            for item in items {
                push_arg_tags(tags, item);
            }
            tags.push(']');
        }
    }
}

fn push_arg_data(out: &mut Vec<u8>, arg: &OscArg) {
    match arg {
        OscArg::Int(v) => out.extend_from_slice(&v.to_be_bytes()),
        OscArg::Float(v) => out.extend_from_slice(&v.to_bits().to_be_bytes()),
        OscArg::String(s) => push_string(out, s),
        OscArg::Blob(bytes) => {
            out.extend_from_slice(&(bytes.len() as i32).to_be_bytes());
            out.extend_from_slice(bytes);
            while !out.len().is_multiple_of(4) {
                out.push(0);
            }
        }
        OscArg::Long(v) => out.extend_from_slice(&v.to_be_bytes()),
        OscArg::Double(v) => out.extend_from_slice(&v.to_bits().to_be_bytes()),
        OscArg::TimeTag(v) => out.extend_from_slice(&v.to_be_bytes()),
        OscArg::Char(c) => out.extend_from_slice(&(*c as u32).to_be_bytes()),
        OscArg::Color(v) => out.extend_from_slice(&v.to_be_bytes()),
        OscArg::Midi(bytes) => out.extend_from_slice(bytes),
        OscArg::True | OscArg::False | OscArg::Nil | OscArg::Infinitum => {}
        OscArg::Array(items) => items.iter().for_each(|item| push_arg_data(out, item)),
    }
}

/// Encode one message.
pub fn encode_message(message: &OscMessage) -> Vec<u8> {
    let mut out = Vec::new();
    push_string(&mut out, &message.address);
    let mut tags = String::from(",");
    message.args.iter().for_each(|arg| push_arg_tags(&mut tags, arg));
    push_string(&mut out, &tags);
    message.args.iter().for_each(|arg| push_arg_data(&mut out, arg));
    out
}

/// Encode messages as one bundle with the "immediately" time tag.
pub fn encode_bundle(messages: &[OscMessage]) -> Vec<u8> {
    let mut out = BUNDLE_TAG.to_vec();
    out.extend_from_slice(&1u64.to_be_bytes());
    for message in messages {
        let element = encode_message(message);
        out.extend_from_slice(&(element.len() as i32).to_be_bytes());
        out.extend_from_slice(&element);
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    /// `/VMC/Ext/Blend/Val ,sf "A" 0.5`, written out byte by byte.
    const BLEND_VAL: &[u8] = &[
        b'/', b'V', b'M', b'C', b'/', b'E', b'x', b't', b'/', b'B', b'l', b'e', b'n', b'd', b'/', b'V',
        b'a', b'l', 0, 0, // address, padded to 20
        b',', b's', b'f', 0, // type tags
        b'A', 0, 0, 0, // "A"
        0x3f, 0x00, 0x00, 0x00, // 0.5
    ];

    #[test]
    fn hand_written_message() {
        let messages = decode_packet(BLEND_VAL).unwrap();
        assert_eq!(
            messages,
            vec![OscMessage {
                address: "/VMC/Ext/Blend/Val".into(),
                args: vec![OscArg::String("A".into()), OscArg::Float(0.5)],
            }]
        );
        assert_eq!(encode_message(&messages[0]), BLEND_VAL);
    }

    #[test]
    fn hand_written_bundle_with_no_argument_message() {
        let mut packet = b"#bundle\0".to_vec();
        packet.extend_from_slice(&[0, 0, 0, 0, 0, 0, 0, 1]); // time tag "immediately"
        packet.extend_from_slice(&[0, 0, 0, 32]); // first element: 32 bytes
        packet.extend_from_slice(BLEND_VAL);
        let apply = b"/VMC/Ext/Blend/Apply\0\0\0\0,\0\0\0"; // 24 + 4 bytes
        packet.extend_from_slice(&[0, 0, 0, apply.len() as u8]);
        packet.extend_from_slice(apply);

        let messages = decode_packet(&packet).unwrap();
        assert_eq!(messages.len(), 2);
        assert_eq!(messages[1].address, "/VMC/Ext/Blend/Apply");
        assert!(messages[1].args.is_empty());
    }

    #[test]
    fn every_type_round_trips() {
        let message = OscMessage {
            address: "/all/types".into(),
            args: vec![
                OscArg::Int(-7),
                OscArg::Float(1.25),
                OscArg::String("名前".into()),
                OscArg::Blob(vec![1, 2, 3, 4, 5]),
                OscArg::Long(-1),
                OscArg::Double(2.5),
                OscArg::TimeTag(99),
                OscArg::Char('x'),
                OscArg::Color(0x11223344),
                OscArg::Midi([1, 2, 3, 4]),
                OscArg::True,
                OscArg::False,
                OscArg::Nil,
                OscArg::Infinitum,
                OscArg::Array(vec![OscArg::Int(1), OscArg::Array(vec![OscArg::Float(2.0)])]),
            ],
        };
        let bytes = encode_message(&message);
        assert_eq!(bytes.len() % 4, 0);
        assert_eq!(decode_packet(&bytes).unwrap(), vec![message.clone()]);

        let nested = encode_bundle(std::slice::from_ref(&message));
        let mut outer = BUNDLE_TAG.to_vec();
        outer.extend_from_slice(&1u64.to_be_bytes());
        outer.extend_from_slice(&(nested.len() as i32).to_be_bytes());
        outer.extend_from_slice(&nested);
        assert_eq!(decode_packet(&outer).unwrap(), vec![message]);
    }

    #[test]
    fn broken_packets_are_errors_not_panics() {
        let cases: &[(&[u8], OscError)] = &[
            (b"", OscError::Empty),
            (b"/abc", OscError::MissingTerminator),
            (b"abc\0", OscError::BadAddress),
            (b"/a\0\0x\0\0\0", OscError::BadTypeTags),
            (b"/a\0\0,i\0\0\0\0", OscError::Truncated("int32")),
            (b"/a\0\0,q\0\0", OscError::UnsupportedTag('q')),
            (b"/a\0\0,[\0\0", OscError::UnbalancedArray),
            (b"/a\0\0,]\0\0", OscError::UnbalancedArray),
            (b"#bundle\0\0\0", OscError::Truncated("bundle time tag")),
        ];
        for (bytes, error) in cases {
            assert_eq!(decode_packet(bytes).as_ref().err(), Some(error), "{bytes:?}");
        }

        // Element size larger than what is left.
        let mut packet = BUNDLE_TAG.to_vec();
        packet.extend_from_slice(&1u64.to_be_bytes());
        packet.extend_from_slice(&[0, 0, 1, 0]);
        packet.extend_from_slice(BLEND_VAL);
        assert_eq!(decode_packet(&packet), Err(OscError::Truncated("bundle element")));

        // Negative element size.
        let mut packet = BUNDLE_TAG.to_vec();
        packet.extend_from_slice(&1u64.to_be_bytes());
        packet.extend_from_slice(&(-4i32).to_be_bytes());
        assert_eq!(decode_packet(&packet), Err(OscError::BadBundleElement));

        // Bundles nested past the limit.
        let mut packet = encode_message(&OscMessage { address: "/x".into(), args: vec![] });
        for _ in 0..=MAX_DEPTH {
            let mut outer = BUNDLE_TAG.to_vec();
            outer.extend_from_slice(&1u64.to_be_bytes());
            outer.extend_from_slice(&(packet.len() as i32).to_be_bytes());
            outer.extend_from_slice(&packet);
            packet = outer;
        }
        assert_eq!(decode_packet(&packet), Err(OscError::TooDeep));

        // Every prefix of a valid packet fails cleanly.
        let full = encode_bundle(&[OscMessage {
            address: "/VMC/Ext/Bone/Pos".into(),
            args: vec![OscArg::String("Hips".into()), OscArg::Float(0.0), OscArg::Float(1.0)],
        }]);
        for cut in 0..full.len() {
            let _ = decode_packet(&full[..cut]);
        }
    }
}
