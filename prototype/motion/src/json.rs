//! Small JSON reader for glTF / VRM metadata, plus the GLB container.
//!
//! Only reading is needed. Objects keep their key order; duplicate keys keep
//! the first occurrence on lookup. Input is untrusted: nesting depth and the
//! GLB chunk sizes are checked, and nothing panics on bad input.

use std::fmt;

/// Deepest array/object nesting accepted.
const MAX_DEPTH: usize = 128;

/// A parsed JSON value.
#[derive(Clone, Debug, PartialEq)]
pub enum Json {
    Null,
    Bool(bool),
    Number(f64),
    String(String),
    Array(Vec<Json>),
    Object(Vec<(String, Json)>),
}

impl Json {
    /// Member of an object; `None` for other kinds or a missing key.
    pub fn get(&self, key: &str) -> Option<&Json> {
        match self {
            Json::Object(members) => members.iter().find(|(k, _)| k == key).map(|(_, v)| v),
            _ => None,
        }
    }

    /// Follow a path of object keys.
    pub fn path(&self, keys: &[&str]) -> Option<&Json> {
        keys.iter().try_fold(self, |value, key| value.get(key))
    }

    pub fn as_str(&self) -> Option<&str> {
        match self {
            Json::String(s) => Some(s),
            _ => None,
        }
    }

    pub fn as_f64(&self) -> Option<f64> {
        match self {
            Json::Number(n) => Some(*n),
            _ => None,
        }
    }

    /// Finite number as `f32`.
    pub fn as_f32(&self) -> Option<f32> {
        self.as_f64().map(|n| n as f32).filter(|n| n.is_finite())
    }

    /// Non-negative whole number that fits `usize`.
    pub fn as_index(&self) -> Option<usize> {
        let n = self.as_f64()?;
        (n >= 0.0 && n.fract() == 0.0 && n <= u32::MAX as f64).then_some(n as usize)
    }

    pub fn as_bool(&self) -> Option<bool> {
        match self {
            Json::Bool(b) => Some(*b),
            _ => None,
        }
    }

    pub fn as_array(&self) -> Option<&[Json]> {
        match self {
            Json::Array(items) => Some(items),
            _ => None,
        }
    }

    pub fn as_object(&self) -> Option<&[(String, Json)]> {
        match self {
            Json::Object(members) => Some(members),
            _ => None,
        }
    }
}

/// Why JSON or GLB input was refused.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum JsonError {
    /// Byte offset and a short description.
    Syntax(usize, &'static str),
    TooDeep,
    NotGlb(&'static str),
}

impl fmt::Display for JsonError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Syntax(at, what) => write!(f, "JSON syntax error at byte {at}: {what}"),
            Self::TooDeep => write!(f, "JSON is nested too deeply"),
            Self::NotGlb(what) => write!(f, "not a valid GLB file: {what}"),
        }
    }
}

impl std::error::Error for JsonError {}

/// Parse a complete JSON document (a UTF-8 BOM is allowed).
pub fn parse(text: &str) -> Result<Json, JsonError> {
    let bytes = text.strip_prefix('\u{feff}').unwrap_or(text).as_bytes();
    let mut parser = Parser { bytes, pos: 0 };
    parser.skip_space();
    let value = parser.value(0)?;
    parser.skip_space();
    if parser.pos != bytes.len() {
        return Err(parser.error("trailing characters"));
    }
    Ok(value)
}

struct Parser<'a> {
    bytes: &'a [u8],
    pos: usize,
}

impl Parser<'_> {
    fn error(&self, what: &'static str) -> JsonError {
        JsonError::Syntax(self.pos, what)
    }

    fn peek(&self) -> Option<u8> {
        self.bytes.get(self.pos).copied()
    }

    fn skip_space(&mut self) {
        while matches!(self.peek(), Some(b' ' | b'\t' | b'\n' | b'\r')) {
            self.pos += 1;
        }
    }

    fn expect_word(&mut self, word: &'static str, value: Json) -> Result<Json, JsonError> {
        if self.bytes[self.pos..].starts_with(word.as_bytes()) {
            self.pos += word.len();
            Ok(value)
        } else {
            Err(self.error("unknown literal"))
        }
    }

    fn value(&mut self, depth: usize) -> Result<Json, JsonError> {
        if depth > MAX_DEPTH {
            return Err(JsonError::TooDeep);
        }
        match self.peek() {
            None => Err(self.error("unexpected end")),
            Some(b'{') => self.object(depth),
            Some(b'[') => self.array(depth),
            Some(b'"') => self.string().map(Json::String),
            Some(b't') => self.expect_word("true", Json::Bool(true)),
            Some(b'f') => self.expect_word("false", Json::Bool(false)),
            Some(b'n') => self.expect_word("null", Json::Null),
            Some(b'-' | b'0'..=b'9') => self.number(),
            Some(_) => Err(self.error("unexpected character")),
        }
    }

    fn object(&mut self, depth: usize) -> Result<Json, JsonError> {
        self.pos += 1;
        let mut members = Vec::new();
        self.skip_space();
        if self.peek() == Some(b'}') {
            self.pos += 1;
            return Ok(Json::Object(members));
        }
        loop {
            self.skip_space();
            if self.peek() != Some(b'"') {
                return Err(self.error("expected a key"));
            }
            let key = self.string()?;
            self.skip_space();
            if self.peek() != Some(b':') {
                return Err(self.error("expected ':'"));
            }
            self.pos += 1;
            self.skip_space();
            let value = self.value(depth + 1)?;
            members.push((key, value));
            self.skip_space();
            match self.peek() {
                Some(b',') => self.pos += 1,
                Some(b'}') => {
                    self.pos += 1;
                    return Ok(Json::Object(members));
                }
                _ => return Err(self.error("expected ',' or '}'")),
            }
        }
    }

    fn array(&mut self, depth: usize) -> Result<Json, JsonError> {
        self.pos += 1;
        let mut items = Vec::new();
        self.skip_space();
        if self.peek() == Some(b']') {
            self.pos += 1;
            return Ok(Json::Array(items));
        }
        loop {
            self.skip_space();
            items.push(self.value(depth + 1)?);
            self.skip_space();
            match self.peek() {
                Some(b',') => self.pos += 1,
                Some(b']') => {
                    self.pos += 1;
                    return Ok(Json::Array(items));
                }
                _ => return Err(self.error("expected ',' or ']'")),
            }
        }
    }

    fn hex4(&mut self) -> Result<u32, JsonError> {
        let digits = self.bytes.get(self.pos..self.pos + 4).ok_or_else(|| self.error("short \\u escape"))?;
        let text = std::str::from_utf8(digits).map_err(|_| self.error("bad \\u escape"))?;
        let value = u32::from_str_radix(text, 16).map_err(|_| self.error("bad \\u escape"))?;
        self.pos += 4;
        Ok(value)
    }

    fn string(&mut self) -> Result<String, JsonError> {
        self.pos += 1; // opening quote
        let mut out = String::new();
        loop {
            let start = self.pos;
            while let Some(b) = self.peek() {
                if b == b'"' || b == b'\\' || b < 0x20 {
                    break;
                }
                self.pos += 1;
            }
            // The input came from a &str, and we only stop on ASCII bytes, so
            // this slice is valid UTF-8.
            out.push_str(std::str::from_utf8(&self.bytes[start..self.pos]).map_err(|_| self.error("bad UTF-8"))?);
            match self.peek() {
                None => return Err(self.error("unterminated string")),
                Some(b'"') => {
                    self.pos += 1;
                    return Ok(out);
                }
                Some(b'\\') => {
                    self.pos += 1;
                    let escape = self.peek().ok_or_else(|| self.error("unterminated escape"))?;
                    self.pos += 1;
                    match escape {
                        b'"' => out.push('"'),
                        b'\\' => out.push('\\'),
                        b'/' => out.push('/'),
                        b'b' => out.push('\u{8}'),
                        b'f' => out.push('\u{c}'),
                        b'n' => out.push('\n'),
                        b'r' => out.push('\r'),
                        b't' => out.push('\t'),
                        b'u' => {
                            let first = self.hex4()?;
                            let code = if (0xD800..0xDC00).contains(&first) {
                                // High surrogate: a low surrogate must follow.
                                if !self.bytes[self.pos..].starts_with(b"\\u") {
                                    return Err(self.error("lone surrogate"));
                                }
                                self.pos += 2;
                                let second = self.hex4()?;
                                if !(0xDC00..0xE000).contains(&second) {
                                    return Err(self.error("lone surrogate"));
                                }
                                0x10000 + ((first - 0xD800) << 10) + (second - 0xDC00)
                            } else {
                                first
                            };
                            out.push(char::from_u32(code).ok_or_else(|| self.error("invalid code point"))?);
                        }
                        _ => return Err(self.error("unknown escape")),
                    }
                }
                Some(_) => return Err(self.error("control character in string")),
            }
        }
    }

    fn number(&mut self) -> Result<Json, JsonError> {
        let start = self.pos;
        if self.peek() == Some(b'-') {
            self.pos += 1;
        }
        let digits = |p: &mut Self| {
            let begin = p.pos;
            while matches!(p.peek(), Some(b'0'..=b'9')) {
                p.pos += 1;
            }
            p.pos - begin
        };
        if digits(self) == 0 {
            return Err(self.error("expected digits"));
        }
        if self.peek() == Some(b'.') {
            self.pos += 1;
            if digits(self) == 0 {
                return Err(self.error("expected digits after '.'"));
            }
        }
        if matches!(self.peek(), Some(b'e' | b'E')) {
            self.pos += 1;
            if matches!(self.peek(), Some(b'+' | b'-')) {
                self.pos += 1;
            }
            if digits(self) == 0 {
                return Err(self.error("expected exponent digits"));
            }
        }
        let text = std::str::from_utf8(&self.bytes[start..self.pos]).map_err(|_| self.error("bad number"))?;
        text.parse::<f64>().map(Json::Number).map_err(|_| self.error("bad number"))
    }
}

/// The JSON chunk of a GLB (binary glTF / `.vrm`) file, as text.
pub fn glb_json(bytes: &[u8]) -> Result<&str, JsonError> {
    let word = |at: usize| -> Option<u32> {
        bytes.get(at..at + 4).map(|b| u32::from_le_bytes([b[0], b[1], b[2], b[3]]))
    };
    if bytes.get(0..4) != Some(b"glTF".as_slice()) {
        return Err(JsonError::NotGlb("missing 'glTF' magic"));
    }
    if word(4) != Some(2) {
        return Err(JsonError::NotGlb("only glTF 2.0 is supported"));
    }
    let length = word(12).ok_or(JsonError::NotGlb("truncated chunk header"))? as usize;
    if word(16) != Some(0x4E4F_534A) {
        return Err(JsonError::NotGlb("first chunk is not JSON"));
    }
    let chunk = bytes.get(20..20usize.saturating_add(length)).ok_or(JsonError::NotGlb("JSON chunk runs past the end"))?;
    let text = std::str::from_utf8(chunk).map_err(|_| JsonError::NotGlb("JSON chunk is not UTF-8"))?;
    // The chunk is padded with spaces; some exporters pad with NULs instead.
    Ok(text.trim_end_matches(['\0', ' ']))
}

/// Parse a `.vrm` / `.glb` file, or plain glTF JSON text.
pub fn parse_gltf(bytes: &[u8]) -> Result<Json, JsonError> {
    if bytes.starts_with(b"glTF") {
        parse(glb_json(bytes)?)
    } else {
        let text = std::str::from_utf8(bytes).map_err(|_| JsonError::Syntax(0, "not UTF-8"))?;
        parse(text)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_values() {
        let json = parse(r#" { "a": [1, -2.5e2, true, false, null], "b": {"c": "x\"y\\z\u00e9\ud83d\ude00\n"}, "a": 9 } "#)
            .unwrap();
        let a = json.get("a").unwrap().as_array().unwrap();
        assert_eq!(a[0].as_index(), Some(1));
        assert_eq!(a[1].as_f64(), Some(-250.0));
        assert_eq!(a[2].as_bool(), Some(true));
        assert_eq!(a[4], Json::Null);
        assert_eq!(json.path(&["b", "c"]).unwrap().as_str(), Some("x\"y\\zé😀\n"));
        assert_eq!(parse("\u{feff}\"名前\"").unwrap().as_str(), Some("名前"));
        assert_eq!(parse("[]").unwrap(), Json::Array(vec![]));
        assert_eq!(parse("{}").unwrap(), Json::Object(vec![]));
    }

    #[test]
    fn index_rules() {
        assert_eq!(parse("3").unwrap().as_index(), Some(3));
        assert_eq!(parse("3.5").unwrap().as_index(), None);
        assert_eq!(parse("-1").unwrap().as_index(), None);
        assert_eq!(parse("1e300").unwrap().as_index(), None);
        assert_eq!(parse("1e300").unwrap().as_f32(), None);
    }

    #[test]
    fn rejects_bad_json() {
        for text in [
            "", "{", "[1,]", "{\"a\" 1}", "{a:1}", "tru", "01x", "1.", "-", "\"abc", "\"\\q\"",
            "\"\\ud800\"", "\"\\u12\"", "[1] 2", "\"a\u{1}b\"", "{\"a\":1,}",
        ] {
            assert!(parse(text).is_err(), "{text:?}");
        }
        let deep = "[".repeat(MAX_DEPTH + 2) + &"]".repeat(MAX_DEPTH + 2);
        assert_eq!(parse(&deep), Err(JsonError::TooDeep));
    }

    fn glb(json: &str, pad: u8) -> Vec<u8> {
        let mut chunk = json.as_bytes().to_vec();
        while !chunk.len().is_multiple_of(4) {
            chunk.push(pad);
        }
        let mut out = b"glTF".to_vec();
        out.extend_from_slice(&2u32.to_le_bytes());
        out.extend_from_slice(&((20 + chunk.len()) as u32).to_le_bytes());
        out.extend_from_slice(&(chunk.len() as u32).to_le_bytes());
        out.extend_from_slice(&0x4E4F_534Au32.to_le_bytes());
        out.extend_from_slice(&chunk);
        out
    }

    #[test]
    fn reads_glb_json_chunk() {
        for pad in [b' ', 0] {
            let bytes = glb("{\"asset\":{\"version\":\"2.0\"}}", pad);
            let json = parse_gltf(&bytes).unwrap();
            assert_eq!(json.path(&["asset", "version"]).unwrap().as_str(), Some("2.0"));
        }
        assert!(parse_gltf(b"{\"asset\":{}}").is_ok());

        let good = glb("{}", b' ');
        assert!(glb_json(b"glTX").is_err());
        let mut v1 = good.clone();
        v1[4] = 1;
        assert!(glb_json(&v1).is_err());
        let mut not_json = good.clone();
        not_json[16] = b'B';
        assert!(glb_json(&not_json).is_err());
        let mut long = good.clone();
        long[12] = 200;
        assert!(glb_json(&long).is_err());
        for cut in 0..good.len() {
            let _ = parse_gltf(&good[..cut]);
        }
    }
}
