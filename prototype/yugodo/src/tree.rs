//! The node tree as an AI reads it: one path per adjustable value, a keyword
//! search and several values set as one step.
//!
//! Every parameter of every node ([`crate::nodes`]) has the path
//! `<node id>.<param key>`: `display/quality.wb_temperature`,
//! `light.elevation`, `character/0/model.x`. [`find`] answers a search with
//! the few lines that match (path, value, range, what a higher value does)
//! instead of the whole tree, which is 18 KB of JSON, and [`set`] changes
//! several paths at once.
//!
//! What turning a parameter up does is in [`HINTS`]. A direction is written
//! there only after it was measured in a window
//! (tools/yugodo-tests/param_directions.py; the numbers are in
//! docs/research/2026-12-08_param-effects.md): names mislead (a higher
//! white-balance temperature makes this picture warmer, not bluer), and a
//! wrong hint costs more than none.

use crate::Res;
use crate::nodes::{self, Node, Param};
use crate::settings::{ParamKind, Placement, Settings};
use serde_json::Value;

/// What a parameter does and the everyday words for it.
pub struct Hint {
    /// `<node id>.<param key>`; `N` stands for any character row
    /// (`character/N/model.x`).
    pub path: &'static str,
    /// What the value belongs to, in the words a request names it by
    /// ([`LIGHT`], [`CAMERA`], [`CHARACTER`]); empty for the picture as a
    /// whole. A request that names it ("鏡頭往左") puts these parameters
    /// before the ones that only share the other words (a character also
    /// moves left).
    pub subject: &'static [&'static str],
    /// What it does, and for a number or a switch which way: "higher = ...".
    pub does: &'static str,
    /// Words a request uses for it, lowercase, English and Chinese. A
    /// search matches them inside the query too, so a whole sentence
    /// ("燈光暖一點") finds the parameter. One English word also stands for
    /// its longer forms ("bright" for "brighter", "brightness").
    pub words: &'static [&'static str],
}

/// The picture as a whole has no name a request uses.
const PICTURE: &[&str] = &[];
const LIGHT: &[&str] = &["light", "sun", "lamp", "燈", "打光", "光線", "光源", "陽光"];
const CAMERA: &[&str] = &["camera", "shot", "framing", "鏡頭", "相機", "視角", "構圖"];
const CHARACTER: &[&str] = &["character", "avatar", "figure", "她", "角色", "人物"];

/// The parameters people ask for by effect. Every direction here was
/// measured (docs/research/2026-12-08_param-effects.md has the numbers, row
/// by row); where the measurements show nothing the line says so instead.
pub const HINTS: &[Hint] = &[
    // ---- the picture as a whole. Brightness and warmth are what people
    // mean by "the light", so they answer to that name too.
    Hint {
        path: "display/quality.exposure_ev",
        subject: LIGHT,
        does: "brightness of the whole picture in stops while only characters are on stage; higher = brighter (1 is a clear step). With furniture or a scene exposure_compensation does it instead: set both, or use the light's brightness, which sets both",
        words: &["bright", "dark", "dim", "exposure", "亮", "暗", "曝光"],
    },
    Hint {
        path: "display/quality.wb_temperature",
        subject: LIGHT,
        does: "colour temperature of the whole picture; higher = warmer, lower = cooler (9000 is clearly warm, 4500 clearly cool)",
        words: &["warm", "cool", "cold", "white balance", "temperature", "kelvin", "暖", "冷", "色溫", "白平衡", "偏黃", "偏藍"],
    },
    Hint {
        path: "display/quality.wb_tint",
        subject: PICTURE,
        does: "green to magenta tint of the whole picture; higher = more magenta, lower = more green (0.5 is a clear step)",
        words: &["tint", "green", "magenta", "偏綠", "偏紅", "色偏"],
    },
    Hint {
        path: "display/quality.exposure_compensation",
        subject: LIGHT,
        does: "brightness of the whole picture in stops while furniture or a scene is on stage; higher = brighter. Nothing to see with characters alone (exposure_ev does it then): set both, or use the light's brightness",
        words: &["bright", "dark", "dim", "exposure", "亮", "暗", "曝光"],
    },
    Hint {
        path: "display/quality.contrast",
        subject: PICTURE,
        does: "1 = as it is; higher = more contrast, lower = flatter (1.3 and 0.7 are clear steps)",
        words: &["contrast", "punchy", "flat", "對比"],
    },
    Hint {
        path: "display/quality.saturation",
        subject: PICTURE,
        does: "1 = as it is; higher = more colourful, lower = greyer, 0 = black and white (1.2 is a clear step)",
        words: &["saturat", "vivid", "colourful", "colorful", "grey", "gray", "black and white", "monochrome", "飽和", "鮮豔", "鮮艷", "彩度", "黑白"],
    },
    Hint {
        path: "display/quality.vibrance",
        subject: PICTURE,
        does: "0 = as it is; higher = more colourful, lower = less (0.5 is a clear step)",
        words: &["vibrance", "vivid", "鮮豔", "鮮艷"],
    },
    Hint {
        path: "display/quality.vignette",
        subject: PICTURE,
        does: "0 = none; higher = darker corners (0.2 is subtle, 0.5 clearly darker)",
        words: &["vignette", "corner", "暗角"],
    },
    Hint {
        path: "display/quality.sharpen",
        subject: PICTURE,
        does: "higher = crisper edges; a change too fine for the measurements, look at a close screenshot",
        words: &["sharp", "crisp", "blurry", "銳利", "銳化", "清晰", "模糊"],
    },
    Hint {
        path: "display/quality.bloom",
        subject: PICTURE,
        does: "true = areas brighter than bloom_threshold glow. A character alone has none at the usual threshold 1: lower bloom_threshold to 0.2–0.5 as well",
        words: &["bloom", "glow", "dreamy", "光暈", "柔光", "夢幻", "發光"],
    },
    Hint {
        path: "display/quality.bloom_intensity",
        subject: PICTURE,
        does: "strength of the glow (needs bloom = true)",
        words: &["bloom", "glow", "光暈", "柔光"],
    },
    Hint {
        path: "display/quality.bloom_threshold",
        subject: PICTURE,
        does: "how bright an area must be to glow; lower = more of the picture glows (0.2–0.5 makes a character glow, needs bloom = true)",
        words: &["bloom", "glow", "光暈", "柔光"],
    },
    Hint {
        path: "display/quality.tonemap",
        subject: PICTURE,
        does: "the curve from light to screen colours; ACES = darker, warmer and less colourful than Neutral",
        words: &["tonemap", "tone mapping", "filmic", "aces", "agx", "色調映射", "電影感"],
    },
    Hint {
        path: "display/quality.sky",
        subject: PICTURE,
        does: "the sky drawn behind furniture; false = the flat background colour shows there instead",
        words: &["sky", "backdrop", "background", "天空", "背景"],
    },
    Hint {
        path: "display/quality.background",
        subject: PICTURE,
        does: "colour behind the character, RRGGBB. With furniture on stage a sky covers it: set display/quality.sky = false as well",
        words: &["background", "backdrop", "bg", "背景", "底色"],
    },
    // ---- the light (yugodo_light / POST /api/window/light set the same values)
    Hint {
        path: "light.azimuth",
        subject: LIGHT,
        does: "where the key light comes from, degrees around the stage; 0 = from the front, 90 = from the left of a character that faces the camera (the right side of the picture), -90 = from its right, 180 = from behind (back-lit)",
        words: &["direction", "left", "right", "behind", "backlit", "side", "方向", "左", "右", "後面", "背光", "逆光", "側光"],
    },
    Hint {
        path: "light.elevation",
        subject: LIGHT,
        does: "height of the key light in degrees above the horizon; higher = from further above",
        words: &["height", "above", "overhead", "higher", "lower", "高度", "上面", "頂光", "高一點", "低一點", "從上"],
    },
    // ---- the camera (yugodo_camera / POST /api/window/view set the same values)
    Hint {
        path: "camera.yaw",
        subject: CAMERA,
        does: "the camera's place around the character, degrees; 0 = in front, 90 = at the character's left (sees its left side), 270 = at its right, 180 = behind (sees its back)",
        words: &["angle", "orbit", "side", "profile", "behind", "left", "right", "角度", "側面", "側臉", "背面", "背後", "背影", "左", "右", "繞"],
    },
    Hint {
        path: "camera.pitch",
        subject: CAMERA,
        does: "degrees; higher = the camera is higher and looks down, negative = lower and looks up",
        words: &["angle", "above", "below", "higher", "lower", "角度", "俯", "仰", "高一點", "低一點", "從上", "從下"],
    },
    Hint {
        path: "camera.distance",
        subject: CAMERA,
        does: "times the framing distance; 1 = as framed, 0.5 = half as far (closer), 2 = twice as far",
        words: &["zoom", "closer", "further", "farther", "distance", "bigger", "smaller", "拉近", "拉遠", "距離", "放大", "縮小", "近", "遠"],
    },
    Hint {
        path: "camera.preset",
        subject: CAMERA,
        does: "body = the whole figure, face = head and chest (the picture ends at about the waist)",
        words: &["close-up", "closeup", "full body", "portrait", "特寫", "全身", "半身"],
    },
    Hint {
        path: "camera.pan_x",
        subject: CAMERA,
        does: "slides the camera sideways, metres; higher = the character sits further left in the picture seen from the front, lower = further right (0.3 is a visible step)",
        words: &["pan", "shift", "slide", "left", "right", "平移", "左", "右"],
    },
    Hint {
        path: "camera.pan_y",
        subject: CAMERA,
        does: "slides the camera up, metres; higher = the character sits lower in the picture, lower = higher up (0.3 is a visible step)",
        words: &["pan", "shift", "slide", "平移", "往上", "往下", "上移", "下移"],
    },
    Hint {
        path: "camera.pan_z",
        subject: CAMERA,
        does: "moves the camera back, metres; higher = further from the character",
        words: &["pan", "shift", "slide", "平移"],
    },
    // ---- a character
    Hint {
        path: "character/N/model.x",
        subject: CHARACTER,
        does: "where the character stands, metres; higher = toward its own left (+X). The camera follows a character, so one alone keeps its place in the picture: camera.pan_x shifts it there",
        words: &["move", "position", "place", "stand", "step", "left", "right", "移", "位置", "站", "左", "右"],
    },
    Hint {
        path: "character/N/model.z",
        subject: CHARACTER,
        does: "where the character stands, metres; higher = forward, toward the default camera (+Z). The camera follows a character, so one alone keeps its size in the picture: camera.distance changes that",
        words: &["move", "position", "place", "stand", "step", "forward", "back", "移", "位置", "站", "往前", "往後", "前面", "後面", "前進", "後退"],
    },
    Hint {
        path: "character/N/model.height",
        subject: CHARACTER,
        does: "how high the character stands above the floor, metres",
        words: &["move", "position", "raise", "lower", "float", "移", "位置", "高度", "浮", "升", "降"],
    },
    Hint {
        path: "character/N/model.yaw",
        subject: CHARACTER,
        does: "which way the character faces, degrees; 0 = toward the default camera, 90 = turned to its own left (a camera in front sees its right side), -90 = to its own right, 180 = its back to the camera",
        words: &["turn", "rotate", "face", "facing", "around", "轉身", "轉過", "轉向", "轉到", "轉一", "左轉", "右轉", "旋轉", "面向", "朝向", "側身", "背對"],
    },
    Hint {
        path: "character/N/model.visible",
        subject: CHARACTER,
        does: "false = the character is hidden",
        words: &["hide", "show", "visible", "invisible", "隱藏", "顯示", "藏", "消失"],
    },
    Hint {
        path: "character/N/expressions.expression",
        subject: CHARACTER,
        does: "the face it holds: happy = a big laugh with closed eyes, relaxed = a gentle smile, angry, sad, surprised, neutral = none (a character draws its own: a close screenshot shows it)",
        words: &["expression", "face", "smile", "happy", "laugh", "angry", "sad", "surprised", "表情", "笑", "開心", "生氣", "難過", "驚訝"],
    },
    Hint {
        path: "character/N/expressions.weight",
        subject: CHARACTER,
        does: "how strongly the face is held, 0–1",
        words: &["expression", "smile", "表情", "笑"],
    },
    Hint {
        path: "character/N/expressions.life",
        subject: CHARACTER,
        does: "true = it blinks by itself every few seconds and the face drifts a little; false = the face holds still",
        words: &["blink", "眨眼", "眨"],
    },
    Hint {
        path: "character/N/idle.speed",
        subject: CHARACTER,
        does: "speed of the idle motion; 1 = normal, 0 = frozen in its pose (it still blinks: expressions.life = false stops that)",
        words: &["motion", "idle", "speed", "slow", "fast", "animation", "freeze", "still", "動作", "速度", "慢", "快", "待機", "不要動", "靜止", "停"],
    },
    Hint {
        path: "character/N/idle.enabled",
        subject: CHARACTER,
        does: "false = no idle motion: the character stands in a T-pose, arms straight out. To hold it still set idle.speed = 0 instead",
        words: &["motion", "idle", "animation", "t-pose", "動作", "待機"],
    },
    Hint {
        path: "character/N/toon.toon.light_exposure",
        subject: CHARACTER,
        does: "brightness of the character alone in stops; higher = brighter character, the background stays (1 is a clear step)",
        words: &["bright", "dark", "dim", "exposure", "亮", "暗", "曝光"],
    },
    // ---- a loaded scene file (these do nothing while `scene.file` is empty)
    Hint {
        path: "scene.exposure",
        subject: PICTURE,
        does: "brightness of the loaded scene file only, in stops; nothing to see when no scene file is loaded",
        words: &["scene", "room", "場景", "房間"],
    },
    Hint {
        path: "scene.ambient",
        subject: PICTURE,
        does: "fill light inside the loaded scene file; nothing to see when no scene file is loaded",
        words: &["scene", "room", "ambient", "場景", "房間", "環境光"],
    },
];

/// The hint of a path, with any character row.
pub fn hint(path: &str) -> Option<&'static Hint> {
    let general = general(path);
    HINTS.iter().find(|h| h.path == general)
}

/// `character/3/model.x` as `character/N/model.x`; other paths as they are.
fn general(path: &str) -> String {
    match path.strip_prefix("character/").and_then(|rest| rest.split_once('/')) {
        Some((row, rest)) if !row.is_empty() && row.bytes().all(|b| b.is_ascii_digit()) => format!("character/N/{rest}"),
        _ => path.to_string(),
    }
}

/// One parameter of the tree with what a search reads.
struct Entry<'a> {
    path: String,
    node: &'a Node,
    param: &'a Param,
    /// "White balance › Temperature": the card's heading and field, in English.
    name: String,
    unit: &'static str,
    /// A choice's options in English, in the order of the stored ones
    /// (the stored names where there is no English one).
    options: Vec<String>,
    hint: Option<&'static Hint>,
    /// Lowercase English words of the path and the name.
    words: Vec<String>,
    /// The Chinese heading and field (the window's own labels).
    zh: String,
}

/// Lowercase runs of ASCII letters and digits.
fn ascii_words(text: &str) -> Vec<String> {
    text.to_lowercase().split(|c: char| !c.is_ascii_alphanumeric()).filter(|w| !w.is_empty()).map(str::to_string).collect()
}

fn entries<'a>(settings: &Settings, nodes: &'a [Node]) -> Vec<Entry<'a>> {
    let mut out = Vec::new();
    for node in nodes.iter().filter(|n| n.available) {
        for param in &node.params {
            let path = format!("{}.{}", node.id, param.key);
            let hint = hint(&path);
            let (mut name, mut unit, mut zh) = (String::new(), "", String::new());
            let mut options: Vec<String> = match &param.kind {
                ParamKind::Choice { options } => options.clone(),
                _ => Vec::new(),
            };
            // A scene's own `sky` is not the picture card's `sky`.
            let card = matches!(node.kind, "quality" | "character-toon" | "character-shader");
            if let Some(p) = fx::settings::param(&param.key).filter(|_| card) {
                use crate::i18n::fx_en;
                name = format!("{} › {}", fx_en::group(p), fx_en::label(p));
                unit = fx_en::unit(p);
                zh = format!("{} {}", p.group, p.label);
                for (i, option) in options.iter_mut().enumerate() {
                    if let Some(en) = fx_en::option(p, i) {
                        *option = en.to_string();
                    }
                }
            }
            if let Some(card) = node.id.strip_prefix("ai/").and_then(|id| settings.ai_cards.iter().find(|c| c.id == id)) {
                let label = card.params.iter().find(|p| p.key == param.key).map_or("", |p| p.label.as_str());
                name = if label.is_empty() { card.title.clone() } else { format!("{} › {label}", card.title) };
                zh = name.clone();
            }
            let words = ascii_words(&format!("{path} {name}"));
            out.push(Entry { path, node, param, name, unit, options, hint, words, zh });
        }
    }
    out
}

/// A number without float noise or a trailing `.0`.
fn num(v: f64) -> String {
    let r = (v * 10_000.0).round() / 10_000.0;
    if r == r.trunc() { format!("{r:.0}") } else { format!("{r}") }
}

fn show(v: &Value) -> String {
    match v {
        Value::Number(n) => n.as_f64().map_or_else(|| n.to_string(), num),
        Value::String(s) => s.clone(),
        Value::Null => "none".to_string(),
        other => other.to_string(),
    }
}

/// A value as a line shows it: a choice by its English name.
fn shown(e: &Entry, value: &Value) -> String {
    if let (ParamKind::Choice { options }, Some(v)) = (&e.param.kind, value.as_str())
        && let Some(i) = options.iter().position(|o| o == v)
    {
        return e.options[i].clone();
    }
    show(value)
}

/// A unit after a number: a word after a space (`K`, `EV`), a sign right
/// behind it (`°`, `%`).
fn with_unit(unit: &str) -> String {
    let unit = unit.trim();
    match unit.chars().next() {
        None => String::new(),
        Some(c) if c.is_alphanumeric() => format!(" {unit}"),
        Some(_) => unit.to_string(),
    }
}

/// What a parameter takes, in a few words.
fn takes(e: &Entry) -> String {
    let unit = with_unit(e.unit);
    match &e.param.kind {
        ParamKind::Float { min, max, .. } => format!("{}–{}{unit}", num(*min), num(*max)),
        ParamKind::Int { min, max } => format!("{min}–{max}{unit}, whole"),
        ParamKind::Bool => "true|false".to_string(),
        ParamKind::Choice { .. } => e.options.join(" | "),
        ParamKind::Color => "colour RRGGBB".to_string(),
        ParamKind::Text => "text".to_string(),
    }
}

/// `display/quality.wb_temperature = 6500 (2500–12000 K) White balance ›
/// Temperature: higher = warmer`.
fn line(e: &Entry) -> String {
    let mut s = format!("{} = {} ({})", e.path, shown(e, &e.param.value), takes(e));
    if !e.name.is_empty() {
        s += &format!(" {}", e.name);
    }
    if let Some(h) = e.hint {
        s += &format!(": {}", h.does);
    }
    s
}

/// Words that say nothing about which parameter is meant.
const FILLER: &[&str] = &[
    "a", "an", "the", "to", "of", "it", "is", "in", "on", "at", "and", "or", "for", "with", "me", "my", "her", "his", "him", "she", "he", "you", "i", "this", "that",
    "make", "set", "get", "please", "more", "less", "bit", "little", "very", "too", "much", "lot", "so", "as", "than", "be", "can", "look", "looks", "want", "up", "down",
];

/// A query as a search reads it.
struct Query {
    /// The whole of it, lowercase.
    text: String,
    /// Its runs of ASCII letters, digits and `_ . / -`, as typed (a key or
    /// a path is one of these).
    names: Vec<String>,
    /// Its English words, fillers left out.
    words: Vec<String>,
    /// Pairs of neighbouring Chinese characters.
    pairs: Vec<String>,
}

impl Query {
    fn of(query: &str) -> Query {
        let text = query.trim().to_lowercase();
        let names: Vec<String> = text.split(|c: char| !(c.is_ascii_alphanumeric() || matches!(c, '_' | '.' | '/' | '-'))).filter(|t| !t.is_empty()).map(str::to_string).collect();
        let words = ascii_words(&text).into_iter().filter(|w| !FILLER.contains(&w.as_str())).collect();
        let mut pairs: Vec<String> = Vec::new();
        for run in text.split(|c: char| c.is_ascii() || matches!(c, '，' | '、' | '；' | '。' | '？' | '！' | '「' | '」' | '（' | '）')) {
            let chars: Vec<char> = run.chars().collect();
            for pair in chars.windows(2) {
                let pair: String = pair.iter().collect();
                if !pairs.contains(&pair) {
                    pairs.push(pair);
                }
            }
        }
        Query { text, names, words, pairs }
    }

    /// Whether an everyday word is in the query: Chinese, or several
    /// words, anywhere in it; one English word as a word of its own or
    /// the start of one ("bright" in "brighter", "brightness"), so "dim"
    /// is not found in "dimension".
    fn says(&self, word: &str) -> bool {
        if !word.is_ascii() || word.contains(' ') {
            return self.text.contains(word);
        }
        self.words.iter().any(|t| t.strip_prefix(word).is_some_and(|rest| rest.len() <= 4 && (rest.is_empty() || word.len() >= 3)))
    }
}

/// How well an entry answers a query; 0 = not at all. A key or a path
/// typed out counts most; then the everyday words of its hint, a word
/// counting less the more hints share it ("left" is in several, "warm" in
/// one), and more when the query also names what the value belongs to (the
/// light, the camera, a character); then words of its path and name; then
/// Chinese character pairs of its label.
fn score(e: &Entry, q: &Query) -> f32 {
    let (key, path) = (e.param.key.to_lowercase(), e.path.to_lowercase());
    let mut s = 0.0;
    if q.names.iter().any(|n| *n == key || *n == path) {
        s += 12.0;
    }
    for w in &q.words {
        if e.words.iter().any(|x| x == w) {
            s += 2.0;
        } else if w.len() >= 3 && e.words.iter().any(|x| x.starts_with(w.as_str())) {
            s += 1.0;
        }
    }
    s += q.pairs.iter().filter(|p| e.zh.contains(p.as_str())).count().min(3) as f32 * 2.0;
    if let Some(h) = e.hint {
        // Its everyday words the query says, heaviest first. Of two that
        // overlap in the query ("往前" and "前面" in "往前面") the heavier
        // one counts.
        let mut said: Vec<(f32, usize, usize)> = h
            .words
            .iter()
            .filter(|w| q.says(w))
            .map(|w| {
                let shared = HINTS.iter().filter(|other| other.words.contains(w)).count().max(1);
                let at = q.text.find(w).unwrap_or(usize::MAX - w.len());
                (6.0 / shared as f32, at, at + w.len())
            })
            .collect();
        said.sort_by(|a, b| b.0.total_cmp(&a.0));
        let mut kept: Vec<(usize, usize)> = Vec::new();
        let mut effect = 0.0;
        for (weight, from, to) in said {
            if kept.iter().all(|(a, b)| to <= *a || from >= *b) {
                effect += weight;
                kept.push((from, to));
            }
        }
        s += effect;
        // Named with an effect ("燈" + "左") it is this value that is meant;
        // named alone ("燈") it is one of the values of that thing, ahead of
        // a label that only happens to share a word.
        if h.subject.iter().any(|w| q.says(w)) {
            s += if effect > 0.0 { 4.0 } else { 2.0 };
        }
        if s > 0.0 {
            s += 1.0;
        }
    }
    s
}

/// The most lines a search answers with.
pub const FIND_MOST: usize = 30;
/// How many it answers with when not told.
pub const FIND_USUAL: usize = 8;

/// The parameters a query is about, best first: one line each with the
/// path, the value now, what it takes and what it does. An empty query
/// lists the tree's nodes instead.
pub fn find(settings: &Settings, query: &str, limit: usize) -> Vec<String> {
    let nodes = nodes::nodes(settings);
    let all = entries(settings, &nodes);
    let q = Query::of(query);
    if q.text.is_empty() || q.text == "*" {
        return overview(&all, &nodes);
    }
    let mut found: Vec<(f32, usize)> = all.iter().enumerate().map(|(i, e)| (score(e, &q), i)).filter(|(s, _)| *s > 0.0).collect();
    found.sort_by(|a, b| b.0.total_cmp(&a.0).then(a.1.cmp(&b.1)));
    if found.is_empty() {
        return vec![format!(
            "nothing matches {:?}. Search one plain word (warm, bright, background, shadow, glow, move, turn, smile, speed) or leave the query empty to list the tree",
            q.text
        )];
    }
    let limit = limit.clamp(1, FIND_MOST);
    let mut out: Vec<String> = found.iter().take(limit).map(|(_, i)| line(&all[*i])).collect();
    if found.len() > limit {
        out.push(format!("and {} more: search a narrower word, or limit={}", found.len() - limit, FIND_MOST.min(found.len())));
    }
    out
}

/// The tree at a glance: every node with its values as they are now; a
/// node with many lists its headings instead (a search shows those).
fn overview(all: &[Entry], nodes: &[Node]) -> Vec<String> {
    let mut out = vec![format!("values now, each one <node>.<param>; a search (q=<word>) gives ranges and which way is which, POST /api/window/set changes them")];
    let mut shortcuts = 0;
    for node in nodes.iter().filter(|n| n.available && !n.params.is_empty()) {
        if node.id.starts_with("shortcuts/") {
            shortcuts += 1;
            continue;
        }
        if node.params.len() <= OVERVIEW_VALUES {
            let values: Vec<String> = all.iter().filter(|e| e.node.id == node.id).map(|e| format!("{} = {}", e.param.key, shown(e, &e.param.value))).collect();
            out.push(format!("{}: {}", node.id, values.join(", ")));
            continue;
        }
        let mut groups: Vec<&'static str> = Vec::new();
        for p in &node.params {
            if let Some(g) = fx::settings::param(&p.key).map(crate::i18n::fx_en::group) {
                if !groups.contains(&g) {
                    groups.push(g);
                }
            }
        }
        out.push(format!("{} ({} values): {}", node.id, node.params.len(), groups.join(", ")));
    }
    if shortcuts > 0 {
        out.push(format!("shortcuts/shortcut-1 … ({shortcuts} expression hotkeys): key, ctrl, shift, alt, mode, expression"));
    }
    out
}

/// A node with at most this many values shows them all in the overview.
const OVERVIEW_VALUES: usize = 12;

/// The node and parameter of a path. The node id is the longest one the
/// path starts with (a parameter key may itself have a dot: `toon.light_rim`).
pub fn resolve(settings: &Settings, path: &str) -> Res<(String, String)> {
    let path = path.trim();
    let nodes = nodes::nodes(settings);
    let hit = nodes
        .iter()
        .filter(|n| n.available)
        .filter_map(|n| path.strip_prefix(n.id.as_str())?.strip_prefix('.').map(|key| (n, key)))
        .filter(|(n, key)| n.params.iter().any(|p| p.key == *key))
        .max_by_key(|(n, _)| n.id.len());
    if let Some((node, key)) = hit {
        return Ok((node.id.clone(), key.to_string()));
    }
    // What it was probably after: the last word of the path, searched.
    let word = path.rsplit(['.', '/']).next().unwrap_or(path).replace('_', " ");
    let close: Vec<String> = find(settings, &format!("{word} {path}"), 3).into_iter().filter(|l| !l.starts_with("nothing matches") && !l.starts_with("and ")).collect();
    Err(if close.is_empty() {
        format!("no value {path:?}; GET /api/window/find?q=<word> searches the tree")
    } else {
        format!("no value {path:?}. Closest: {}", close.join(" | "))
    })
}

/// A value as the parameter takes it when it came in another form that
/// means the same: a number or a switch written as text, a whole number
/// with `.0`, a colour with `#`, a choice by its English name, in other
/// capitals, or by a part of the name only one option has. Anything else
/// is left for the check to refuse.
fn lenient(e: &Entry, value: &Value) -> Value {
    match (&e.param.kind, value) {
        (ParamKind::Float { .. }, Value::String(s)) => s.trim().parse::<f64>().ok().filter(|v| v.is_finite()).map_or(value.clone(), |v| serde_json::json!(v)),
        (ParamKind::Int { .. }, Value::String(s)) => s.trim().parse::<f64>().ok().filter(|v| v.fract() == 0.0).map_or(value.clone(), |v| serde_json::json!(v as i64)),
        (ParamKind::Int { .. }, Value::Number(n)) => n.as_f64().filter(|v| v.fract() == 0.0).map_or(value.clone(), |v| serde_json::json!(v as i64)),
        (ParamKind::Bool, Value::String(s)) => match s.trim().to_lowercase().as_str() {
            "true" | "on" | "yes" | "1" => Value::Bool(true),
            "false" | "off" | "no" | "0" => Value::Bool(false),
            _ => value.clone(),
        },
        (ParamKind::Bool, Value::Number(n)) => match n.as_f64() {
            Some(v) if v == 1.0 => Value::Bool(true),
            Some(v) if v == 0.0 => Value::Bool(false),
            _ => value.clone(),
        },
        (ParamKind::Color, Value::String(s)) => Value::String(s.trim().trim_start_matches('#').to_uppercase()),
        (ParamKind::Choice { options }, Value::String(s)) => {
            let asked = s.trim().to_lowercase();
            let same = |list: &[String]| list.iter().position(|o| o.to_lowercase() == asked);
            let part = |list: &[String]| {
                let mut hits = list.iter().enumerate().filter(|(_, o)| !asked.is_empty() && o.to_lowercase().contains(&asked));
                hits.next().filter(|_| hits.next().is_none()).map(|(i, _)| i)
            };
            match same(options).or_else(|| same(&e.options)).or_else(|| part(&e.options)).or_else(|| part(options)) {
                Some(i) => Value::String(options[i].clone()),
                None => value.clone(),
            }
        }
        _ => value.clone(),
    }
}

/// Settings with every `path = value` applied in order, and one line per
/// value as it was stored (a number outside the range is brought into it,
/// and the line says so). When one is refused nothing changes: the error
/// names it and says what it takes.
pub fn set(settings: &Settings, pairs: &[(String, Value)], place: impl Fn(usize) -> Option<Placement>) -> Res<(Settings, Vec<String>)> {
    if pairs.is_empty() {
        return Err("nothing to set: the body is {\"<node>.<param>\": value, ...}".to_string());
    }
    let mut out = settings.clone();
    let mut lines = Vec::new();
    for (path, value) in pairs {
        let (id, key) = resolve(&out, path)?;
        let nodes = nodes::nodes(&out);
        let all = entries(&out, &nodes);
        let e = all.iter().find(|e| e.node.id == id && e.param.key == key).ok_or_else(|| format!("no value {path:?}"))?;
        let value = lenient(e, value);
        let mut next = out.clone();
        nodes::start_from_current_place(&mut next, &id, &key, &value, &place);
        next = nodes::set_param(&next, &id, &key, &value).map_err(|err| format!("{id}.{key}: {err}; it takes {}", takes(e)))?;
        let after = nodes::nodes(&next);
        let stored = entries(&next, &after).into_iter().find(|e| e.node.id == id && e.param.key == key).map(|e| (shown(&e, &e.param.value), e.param.value.as_f64()));
        let (text, number) = stored.unwrap_or_else(|| ("none".to_string(), None));
        // A whole turn apart is the same direction (a light at 180° reads
        // back as -180°), not a value brought into the range.
        let full_turn = matches!(&e.param.kind, ParamKind::Float { min, max, .. } if (max - min - 360.0).abs() < 1e-6);
        let moved = match (value.as_f64(), number) {
            (Some(asked), Some(got)) if (asked - got).abs() > 1e-3 => {
                let turns = ((asked - got) / 360.0).round();
                if full_turn && turns != 0.0 && (asked - got - turns * 360.0).abs() < 1e-3 {
                    format!(" (the same direction as {})", num(asked))
                } else {
                    format!(" (asked {}; it takes {})", num(asked), takes(e))
                }
            }
            _ => String::new(),
        };
        lines.push(format!("{id}.{key} = {text}{moved}"));
        out = next;
    }
    Ok((out, lines))
}

/// Where `POST /api/window/light` keeps the light's warmth and brightness.
pub const LIGHT_WARMTH: &str = "display/quality.wb_temperature";
/// Brightness is two values, set together: the manual exposure draws while
/// nothing on stage is metered (a character alone), the compensation while
/// the automatic exposure runs (a scene or furniture on stage). See
/// `fx::grade`: it uses one or the other, never both.
pub const LIGHT_BRIGHTNESS: [&str; 2] = ["display/quality.exposure_ev", "display/quality.exposure_compensation"];

/// A number's range and default, from the card's own definition.
fn fx_range(key: &str) -> Option<(f64, f64, f64)> {
    match fx::settings::param(key)?.kind {
        fx::settings::Kind::Float { min, max, default, .. } => Some((min, max, default)),
        _ => None,
    }
}

fn kelvin_range() -> (f64, f64, f64) {
    fx_range("wb_temperature").unwrap_or((2500.0, 12000.0, 6500.0))
}

/// The colour temperature the picture is graded to (K) for a warmth as
/// people say it: −1 = as cool as it goes, 0 = neutral, +1 = as warm as it
/// goes. A higher temperature shows a warmer picture
/// (docs/research/2026-12-08_param-effects.md).
pub fn warmth_kelvin(warmth: f64) -> f64 {
    let (min, max, neutral) = kelvin_range();
    let w = if warmth.is_finite() { warmth.clamp(-1.0, 1.0) } else { 0.0 };
    if w >= 0.0 { neutral + w * (max - neutral) } else { neutral + w * (neutral - min) }
}

/// The warmth of a colour temperature: [`warmth_kelvin`] the other way.
pub fn kelvin_warmth(kelvin: f64) -> f64 {
    let (min, max, neutral) = kelvin_range();
    let w = if kelvin >= neutral { (kelvin - neutral) / (max - neutral) } else { (kelvin - neutral) / (neutral - min) };
    w.clamp(-1.0, 1.0)
}

/// The light's warmth (−1…+1) and brightness (stops) as the settings have
/// them; the brightness both ways when the two values differ (set by hand
/// on the card): manual, then compensation.
pub fn light_grade(settings: &Settings) -> (f64, f64, f64) {
    let post = settings.post();
    let get = |key: &str| post.get(key).unwrap_or_else(|| fx_range(key).map_or(0.0, |r| r.2));
    (kelvin_warmth(get("wb_temperature")), get("exposure_ev"), get("exposure_compensation"))
}

/// The default of a value in the tree.
pub fn default_of(settings: &Settings, path: &str) -> Res<Value> {
    let (id, key) = resolve(settings, path)?;
    nodes::nodes(&Settings::default())
        .into_iter()
        .chain(nodes::nodes(settings))
        .filter(|n| n.id == id)
        .find_map(|n| n.params.into_iter().find(|p| p.key == key).map(|p| p.default))
        .ok_or_else(|| format!("no value {path:?}"))
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn paths(lines: &[String]) -> Vec<&str> {
        lines.iter().map(|l| l.split(' ').next().unwrap_or("")).collect()
    }

    /// Settings as a window has them: with the workflow the idle motion and
    /// the expressions are nodes of.
    fn stage() -> Settings {
        let mut settings = Settings::default();
        settings.flow = Some(crate::animate::default_flow(Some(std::path::Path::new("idle.vrma"))));
        settings
    }

    #[test]
    fn every_hint_names_a_real_parameter() {
        let settings = stage();
        let nodes = nodes::nodes(&settings);
        let all: Vec<String> = nodes.iter().flat_map(|n| n.params.iter().map(move |p| general(&format!("{}.{}", n.id, p.key)))).collect();
        for (i, h) in HINTS.iter().enumerate() {
            assert!(all.iter().any(|p| p == h.path), "{} is not in the tree", h.path);
            assert!(HINTS[..i].iter().all(|other| other.path != h.path), "{} has two hints", h.path);
            assert!(h.words.iter().chain(h.subject).all(|w| *w == w.to_lowercase() && !w.is_empty()), "{}: words are lowercase", h.path);
            // A word is either what the value belongs to or what it does:
            // in both lists it would count twice.
            assert!(h.words.iter().all(|w| !h.subject.contains(w)), "{}: a word is in both lists", h.path);
        }
    }

    #[test]
    fn a_sentence_finds_the_parameter_it_is_about() {
        let settings = stage();
        let first = |q: &str| find(&settings, q, 3).first().cloned().unwrap_or_default();
        for (asked, path) in [
            ("燈光暖一點", "display/quality.wb_temperature = 6500 (2500–12000 K)"),
            ("make the light warmer", "display/quality.wb_temperature"),
            ("燈暗一點", "display/quality.exposure_ev"),
            ("make it brighter", "display/quality.exposure_ev"),
            ("提高亮度", "display/quality.exposure_ev"),
            ("背景換成藍色", "display/quality.background"),
            ("然後把背景轉成藍色", "display/quality.background"),
            ("讓她笑", "character/0/expressions.expression"),
            ("讓她亮一點", "character/0/toon.toon.light_exposure"),
            ("turn her around", "character/0/model.yaw"),
            ("請她轉身背對鏡頭", "character/0/model.yaw"),
            ("把她移到左邊", "character/0/model.x"),
            ("把燈移到左邊", "light.azimuth"),
            ("燈從上面打下來", "light.elevation"),
            ("鏡頭拉近一點", "camera.distance"),
            ("陰影柔和一點", "display/quality.shadow_softness"),
            ("bloom", "display/quality.bloom = false (true|false)"),
            ("動作慢一點", "character/0/idle.speed"),
            ("不要眨眼", "character/0/expressions.life"),
            ("stop her blinking", "character/0/expressions.life"),
        ] {
            assert!(first(asked).starts_with(path), "{asked}: {}", first(asked));
        }
        // What the thing is, alone, lists its values: the light's are its
        // brightness, its warmth and where it comes from.
        let light = find(&settings, "幫我調一下燈光", 5);
        assert_eq!(
            paths(&light)[..5],
            ["display/quality.exposure_ev", "display/quality.wb_temperature", "display/quality.exposure_compensation", "light.azimuth", "light.elevation"],
            "{light:?}"
        );
        // The camera to the left is the camera's own value, not the character's.
        let camera = find(&settings, "鏡頭移到左邊", 2);
        assert!(paths(&camera)[..2].iter().all(|p| p.starts_with("camera.")), "{camera:?}");
        // The direction is on the line, so nobody has to try both ways.
        assert!(first("warm").contains("higher = warmer"));
        // "dim" is its own word, not the start of "dimension".
        assert!(!first("dimension").starts_with("display/quality.exposure_ev"));
        // A scene's own switch does not borrow the picture card's label.
        let sky = find(&settings, "scene.sky", 1);
        assert!(sky[0].starts_with("scene.sky = true (true|false)") && !sky[0].contains("Sun and air"), "{sky:?}");
    }

    #[test]
    fn a_key_or_a_path_finds_itself_first() {
        let settings = Settings::default();
        assert_eq!(paths(&find(&settings, "vignette", 1))[0], "display/quality.vignette");
        assert_eq!(paths(&find(&settings, "light.elevation", 1))[0], "light.elevation");
        assert_eq!(paths(&find(&settings, "character/0/toon.toon.light_rim", 1))[0], "character/0/toon.toon.light_rim");
        assert!(find(&settings, "zzzz", 5)[0].starts_with("nothing matches"));
    }

    #[test]
    fn the_overview_is_short_and_a_search_is_shorter() {
        let settings = Settings::default();
        let top = find(&settings, "", 8);
        assert!(top.iter().any(|l| l.starts_with("camera: preset = body, yaw = 0, pitch = 8, distance = 0.97")), "{top:?}");
        assert!(top.iter().any(|l| l.starts_with("light: azimuth = ")), "{top:?}");
        assert!(top.iter().any(|l| l.starts_with("display/quality (") && l.contains("White balance")), "{top:?}");
        let whole = serde_json::to_string(&nodes::nodes(&settings)).unwrap().len();
        assert!(top.join("\n").len() * 8 < whole, "overview {} of {whole}", top.join("\n").len());
        let few = find(&settings, "shadow", 8);
        assert!(few.len() <= 9 && few.join("\n").len() < 1600, "{}", few.join("\n").len());
    }

    #[test]
    fn choices_read_and_take_their_english_names() {
        let settings = Settings::default();
        let line = find(&settings, "tonemap", 1)[0].clone();
        assert!(line.contains("None (Standard) | Neutral (PBR Neutral) | ACES | AgX"), "{line}");
        for (asked, stored) in [("ACES", "ACES"), ("aces", "ACES"), ("AgX", "AgX"), ("None (Standard)", "None (Standard)"), ("standard", "None (Standard)")] {
            let (after, lines) = set(&settings, &[("display/quality.tonemap".to_string(), json!(asked))], |_| None).unwrap();
            assert_eq!(lines[0], format!("display/quality.tonemap = {stored}"));
            assert_ne!(after, settings, "{asked}");
        }
        // A part several options share is not a choice.
        let err = set(&settings, &[("display/quality.tonemap".to_string(), json!("a"))], |_| None).unwrap_err();
        assert!(err.contains("display/quality.tonemap") && err.contains("ACES | AgX"), "{err}");
    }

    #[test]
    fn several_values_are_set_together_or_not_at_all() {
        let settings = Settings::default();
        let pairs = vec![
            ("display/quality.wb_temperature".to_string(), json!(7500)),
            ("light.elevation".to_string(), json!("45")),
            ("display/quality.bloom".to_string(), json!("on")),
            ("display/quality.background".to_string(), json!("#3060c0")),
            ("character/0/toon.toon.light_rim".to_string(), json!(1)),
        ];
        let (after, lines) = set(&settings, &pairs, |_| None).unwrap();
        assert_eq!(lines[0], "display/quality.wb_temperature = 7500");
        assert_eq!(lines[1], "light.elevation = 45");
        assert_eq!(lines[2], "display/quality.bloom = true");
        assert_eq!(lines[3], "display/quality.background = 3060C0");
        assert_eq!(after.post().get("wb_temperature"), Some(7500.0));
        assert!((after.light.lighting().elevation_degrees() - 45.0).abs() < 0.01);
        // Out of range: stored at the edge, and the line says what it takes.
        let (_, lines) = set(&settings, &[("display/quality.wb_temperature".to_string(), json!(20000))], |_| None).unwrap();
        assert_eq!(lines[0], "display/quality.wb_temperature = 12000 (asked 20000; it takes 2500–12000 K)");
        // One bad value: nothing changes and the answer says what was meant.
        let bad = vec![("light.elevation".to_string(), json!(30)), ("display/quality.warmth".to_string(), json!(1))];
        let err = set(&settings, &bad, |_| None).unwrap_err();
        assert!(err.contains("no value \"display/quality.warmth\"") && err.contains("display/quality.wb_temperature"), "{err}");
        let err = set(&settings, &[("light.elevation".to_string(), json!("high"))], |_| None).unwrap_err();
        assert!(err.contains("light.elevation") && err.contains("it takes -89–89"), "{err}");
        assert!(set(&settings, &[], |_| None).is_err());
        // A whole turn apart is the same direction, not a correction.
        let (_, lines) = set(&settings, &[("light.azimuth".to_string(), json!(540))], |_| None).unwrap();
        assert!(lines[0].starts_with("light.azimuth = ") && lines[0].ends_with("(the same direction as 540)"), "{}", lines[0]);
    }

    #[test]
    fn warmth_is_the_colour_temperature_both_ways() {
        assert_eq!((warmth_kelvin(0.0), warmth_kelvin(1.0), warmth_kelvin(-1.0)), (6500.0, 12000.0, 2500.0));
        assert_eq!(warmth_kelvin(9.0), 12000.0);
        for w in [-1.0, -0.4, 0.0, 0.3, 1.0] {
            assert!((kelvin_warmth(warmth_kelvin(w)) - w).abs() < 1e-9);
        }
        let settings = Settings::default();
        assert_eq!(light_grade(&settings), (0.0, 0.0, 0.0));
        let pairs: Vec<(String, Value)> = vec![(LIGHT_WARMTH.to_string(), json!(warmth_kelvin(0.5))), (LIGHT_BRIGHTNESS[0].to_string(), json!(-1)), (LIGHT_BRIGHTNESS[1].to_string(), json!(-1))];
        let (after, _) = set(&settings, &pairs, |_| None).unwrap();
        assert_eq!(light_grade(&after), (0.5, -1.0, -1.0));
        assert_eq!(default_of(&after, LIGHT_WARMTH).unwrap(), json!(6500.0));
    }

    #[test]
    fn a_character_keeps_its_place_when_one_value_of_it_is_set() {
        let settings = Settings::default();
        let here = Placement { x: 1.5, z: -0.5, height: 0.0, yaw: 30.0 };
        let (after, _) = set(&settings, &[("character/0/model.yaw".to_string(), json!(90))], |_| Some(here)).unwrap();
        let place = after.characters[0].placement.expect("placed by hand now");
        assert_eq!((place.x, place.z, place.yaw), (1.5, -0.5, 90.0));
    }
}
