//! Every card of the panel described as a node with typed parameters.
//!
//! A node has an id (`display/quality`, `character/0/model`, `camera`,
//! `ai/rim-light`...), a kind, an optional owner (the cards of a character
//! row belong to `character/N`) and parameters with a name, a type, a range
//! and a default. The same description serves three purposes:
//!
//! * the control interface lists the nodes and sets one parameter at a time
//!   (`GET /api/window/nodes`, `POST /api/window/node`);
//! * the undo history records which node parameters a step changed;
//! * later, a character row becomes a small flow of such nodes (source →
//!   standard VRM data → processing → the character's bone and expression
//!   map → apply), and the ids and parameter descriptions carry over.
//!
//! The settings ([`Settings`]) stay the stored form; nodes are computed from
//! them and written back through [`set_param`].

use crate::Res;
use crate::animate;
use crate::camera::{MAX_DISTANCE, MAX_PITCH, MIN_DISTANCE};
use crate::settings::{AiParam, LightSettings, ParamKind, Settings, hex_color, parse_hex_color};
use serde::Serialize;
use serde_json::{Value, json};

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Node {
    pub id: String,
    /// What the node is: `language`, `quality`, `camera`, `face-source`...
    pub kind: &'static str,
    /// The node this one belongs to, such as `character/0`.
    pub owner: Option<String>,
    /// False for planned features (grey cards); they have no parameters yet.
    pub available: bool,
    pub params: Vec<Param>,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Param {
    pub key: String,
    #[serde(flatten)]
    pub kind: ParamKind,
    pub default: Value,
    pub value: Value,
}

/// A change of one parameter, as the undo history records it.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct ParamChange {
    pub node: String,
    pub param: String,
    pub before: Value,
    pub after: Value,
}

fn float(key: &str, min: f64, max: f64, step: f64, default: f64, value: f64) -> Param {
    Param {
        key: key.to_string(),
        kind: ParamKind::Float { min, max, step },
        // Rounded like the value, so an unchanged value equals its default.
        default: json!(round(default)),
        value: json!(round(value)),
    }
}

/// Values are rounded so that float noise does not show up as a change.
fn round(value: f64) -> f64 {
    (value * 10_000.0).round() / 10_000.0
}

fn boolean(key: &str, default: bool, value: bool) -> Param {
    Param {
        key: key.to_string(),
        kind: ParamKind::Bool,
        default: json!(default),
        value: json!(value),
    }
}

fn choice(key: &str, options: &[&str], default: &str, value: &str) -> Param {
    Param {
        key: key.to_string(),
        kind: ParamKind::Choice {
            options: options.iter().map(|o| o.to_string()).collect(),
        },
        default: json!(default),
        value: json!(value),
    }
}

fn planned(id: String, kind: &'static str, owner: Option<String>) -> Node {
    Node {
        id,
        kind,
        owner,
        available: false,
        params: Vec::new(),
    }
}

/// The post-processing parameters of one `fx` card as node parameters.
/// Choices are their labels; colours are `RRGGBB` of the linear values.
fn fx_params(settings: &Settings, card: &str) -> Vec<Param> {
    let post = settings.post();
    let plain = crate::render::window_fx();
    let params: Vec<&fx::settings::Param> = fx::settings::PARAMS
        .iter()
        .filter(|p| p.card == card && p.implemented && !crate::settings::is_shader_key(p.key))
        .collect();
    fx_node_params(
        &params,
        &|key| plain.get(key),
        &|key| plain.get_color(key),
        &|key| post.get(key),
        &|key| post.get_color(key),
    )
}

/// fx parameter descriptions as node parameters, with their defaults and
/// current values read through the given functions.
fn fx_node_params(
    params: &[&fx::settings::Param],
    default_number: &dyn Fn(&str) -> Option<f64>,
    default_color: &dyn Fn(&str) -> Option<[f32; 3]>,
    number: &dyn Fn(&str) -> Option<f64>,
    color: &dyn Fn(&str) -> Option<[f32; 3]>,
) -> Vec<Param> {
    params
        .iter()
        .filter(|p| p.implemented)
        .map(|p| {
            let hex = |c: Option<[f32; 3]>| {
                let c = c.unwrap_or([0.0; 3]);
                hex_color(c.map(|x| (x.clamp(0.0, 1.0) * 255.0).round() as u8))
            };
            let plain = default_number(p.key).unwrap_or(0.0);
            let now = number(p.key).unwrap_or(0.0);
            let (kind, default, value) = match p.kind {
                fx::settings::Kind::Toggle { .. } => (ParamKind::Bool, json!(plain > 0.5), json!(now > 0.5)),
                fx::settings::Kind::Float { min, max, step, .. } => {
                    (ParamKind::Float { min, max, step }, json!(round(plain)), json!(round(now)))
                }
                fx::settings::Kind::Int { min, max, .. } => {
                    (ParamKind::Int { min, max }, json!(plain as i64), json!(now as i64))
                }
                fx::settings::Kind::Choice { options, .. } => (
                    ParamKind::Choice {
                        options: options.iter().map(|o| o.to_string()).collect(),
                    },
                    json!(options.get(plain as usize).copied().unwrap_or("")),
                    json!(options.get(now as usize).copied().unwrap_or("")),
                ),
                fx::settings::Kind::Color { .. } => {
                    (ParamKind::Color, json!(hex(default_color(p.key))), json!(hex(color(p.key))))
                }
            };
            Param {
                key: p.key.to_string(),
                kind,
                default,
                value,
            }
        })
        .collect()
}

/// A node value for an fx parameter as the fx settings store it: choices
/// by label to their index, colours `RRGGBB` to linear 0..1, switches 0/1.
fn fx_stored_value(key: &str, value: &Value) -> Res<Value> {
    let param = fx::settings::param(key).ok_or("unknown post-processing parameter")?;
    Ok(match (param.kind, value) {
        (fx::settings::Kind::Choice { options, .. }, Value::String(label)) => {
            let index = options.iter().position(|o| o == label).ok_or("unknown option")?;
            json!(index as f64)
        }
        (fx::settings::Kind::Color { .. }, Value::String(hex)) => {
            let rgb = parse_hex_color(hex).ok_or("bad colour")?;
            json!(rgb.map(|c| c as f64 / 255.0))
        }
        (_, Value::Bool(on)) => json!(if *on { 1.0 } else { 0.0 }),
        (_, v) => json!(v.as_f64().ok_or("not a number")?),
    })
}

/// Character `index`'s shader node: `shader` (none or a shader id),
/// `preset` (a built-in preset id or a saved preset's name) and the chosen
/// shader's parameters.
fn shader_node(settings: &Settings, index: usize) -> Node {
    let shader = settings.character_shader(index);
    let mut options = vec!["none".to_string()];
    options.extend(fx::settings::SHADERS.iter().map(|d| d.id.to_string()));
    let mut params = vec![
        Param {
            key: "shader".into(),
            kind: ParamKind::Choice { options },
            default: json!("none"),
            value: json!(shader.shader().unwrap_or("none")),
        },
        Param {
            key: "preset".into(),
            kind: ParamKind::Text,
            default: json!(""),
            value: json!(shader.preset),
        },
    ];
    if let Some(d) = shader.descriptor() {
        let base = fx::shaders::CharacterShader::new(d.id);
        let list: Vec<&fx::settings::Param> = d.params.iter().collect();
        params.extend(fx_node_params(
            &list,
            &|key| base.get(key),
            &|key| base.get_color(key),
            &|key| shader.get(key),
            &|key| shader.get_color(key),
        ));
    }
    Node {
        id: format!("character/{index}/shader"),
        kind: "character-shader",
        owner: Some(format!("character/{index}")),
        available: true,
        params,
    }
}

/// Character `index`'s TOON node: its TOON layer (`toon.*`: how a toon
/// character takes the scene's light), the character's own whatever its
/// shader. Not used while the shader is "PBR 寫實" (the character is then
/// drawn by the BASE layer alone).
fn toon_node(settings: &Settings, index: usize) -> Node {
    let shader = settings.character_shader(index);
    let base = fx::toon::ToonLight::default();
    let list: Vec<&fx::settings::Param> = fx::toon::PARAMS.iter().collect();
    Node {
        id: format!("character/{index}/toon"),
        kind: "character-toon",
        owner: Some(format!("character/{index}")),
        available: true,
        params: fx_node_params(&list, &|key| base.get(key), &|_| None, &|key| shader.toon.get(key), &|_| None),
    }
}

/// The nodes of a set of settings, in panel order.
pub fn nodes(settings: &Settings) -> Vec<Node> {
    let defaults = Settings::default();
    let mut nodes = vec![
        Node {
            id: "display/language".into(),
            kind: "language",
            owner: None,
            available: true,
            params: vec![choice(
                "language",
                &["en", "zh-TW"],
                &defaults.language,
                &settings.language,
            )],
        },
        Node {
            id: "display/quality".into(),
            kind: "quality",
            owner: None,
            available: true,
            params: vec![
                boolean("msaa", defaults.display.msaa, settings.display.msaa),
                Param {
                    key: "msaa_samples".into(),
                    kind: ParamKind::Int { min: 1, max: 16 },
                    default: json!(defaults.display.msaa_samples),
                    value: json!(settings.display.msaa_samples),
                },
                Param {
                    key: "background".into(),
                    kind: ParamKind::Color,
                    default: json!(hex_color(defaults.display.background)),
                    value: json!(hex_color(settings.display.background)),
                },
                // Behind the characters without a scene file: the studio
                // stage (gradient, grid floor, shadows) or the colour alone.
                choice(
                    "backdrop",
                    &[crate::settings::BACKDROP_STUDIO, crate::settings::BACKDROP_FLAT],
                    &defaults.display.backdrop,
                    &settings.display.backdrop,
                ),
                boolean("vsync", defaults.display.vsync, settings.display.vsync),
                // Render debug view (clay, light channels, IDs; see debug_view.rs).
                choice(
                    "debug_view",
                    &crate::debug_view::VIEWS,
                    crate::debug_view::id(defaults.display.debug_view),
                    crate::debug_view::id(settings.display.debug_view),
                ),
            ]
            .into_iter()
            .chain(fx_params(settings, "畫質"))
            .collect(),
        },
    ];
    for (index, character) in settings.characters.iter().enumerate() {
        let owner = Some(format!("character/{index}"));
        nodes.push(Node {
            id: format!("character/{index}/model"),
            kind: "character-model",
            owner: owner.clone(),
            available: true,
            params: vec![
                Param {
                    key: "model".into(),
                    kind: ParamKind::Text,
                    default: Value::Null,
                    value: json!(character.model),
                },
                boolean("visible", true, character.visible),
                // Where it stands (scene-relative); `auto` true when it is
                // arranged automatically. Setting a value places it by hand.
                boolean("auto", true, character.placement.is_none()),
                float("x", -500.0, 500.0, 0.0, 0.0, character.placement.map_or(0.0, |p| p.x as f64)),
                float("z", -500.0, 500.0, 0.0, 0.0, character.placement.map_or(0.0, |p| p.z as f64)),
                float("height", -500.0, 500.0, 0.0, 0.0, character.placement.map_or(0.0, |p| p.height as f64)),
                float("yaw", -180.0, 180.0, 0.0, 0.0, character.placement.map_or(0.0, |p| p.yaw as f64)),
            ],
        });
        nodes.push(toon_node(settings, index));
        nodes.push(shader_node(settings, index));
        for (suffix, kind) in [
            ("face", "face-source"),
            ("body", "body-source"),
            ("expressions", "expression-keys"),
            ("idle", "idle-motion"),
        ] {
            let id = format!("character/{index}/{suffix}");
            // This row's own workflow nodes (`idle`, `idle-1`, ...).
            let idle_source = animate::node_id(animate::IDLE_SOURCE, index);
            let pose_apply = animate::node_id(animate::POSE_APPLY, index);
            let expression_source = animate::node_id(animate::EXPRESSION_SOURCE, index);
            let expression_apply = animate::node_id(animate::EXPRESSION_APPLY, index);
            match (suffix, settings.flow.as_ref()) {
                ("idle", Some(flow)) if animate::has_node(flow, &idle_source) => {
                    let get = |node: &str, param: &str| animate::flow_param(flow, node, param).cloned();
                    nodes.push(Node {
                        id,
                        kind,
                        owner: owner.clone(),
                        available: true,
                        params: vec![
                            boolean("enabled", true, get(&pose_apply, "enabled").and_then(|v| v.as_bool()).unwrap_or(true)),
                            float("speed", 0.0, 4.0, 0.0, 1.0, get(&idle_source, "speed").and_then(|v| v.as_f64()).unwrap_or(1.0)),
                            boolean("loop", true, get(&idle_source, "loop").and_then(|v| v.as_bool()).unwrap_or(true)),
                        ],
                    });
                }
                ("expressions", Some(flow)) if animate::has_node(flow, &expression_source) => {
                    let get = |node: &str, param: &str| animate::flow_param(flow, node, param).cloned();
                    let current = get(&expression_source, "expression")
                        .and_then(|v| v.as_str().map(str::to_string))
                        .unwrap_or_else(|| "neutral".to_string());
                    nodes.push(Node {
                        id,
                        kind,
                        owner: owner.clone(),
                        available: true,
                        params: vec![
                            boolean("enabled", true, get(&expression_apply, "enabled").and_then(|v| v.as_bool()).unwrap_or(true)),
                            choice("expression", &animate::PRESET_EXPRESSIONS, "neutral", &current),
                            float("weight", 0.0, 1.0, 0.0, 1.0, get(&expression_source, "weight").and_then(|v| v.as_f64()).unwrap_or(1.0)),
                            boolean("life", true, get(&expression_source, "life").and_then(|v| v.as_bool()).unwrap_or(true)),
                        ],
                    });
                }
                ("face" | "body", Some(flow)) if animate::has_node(flow, &animate::node_id(animate::LIVE_SOURCE, index)) => {
                    // Settings of this row's `source.live` node. Which camera,
                    // file or phone is used is not a setting (it is chosen and
                    // started in the card each time).
                    let live = animate::node_id(animate::LIVE_SOURCE, index);
                    let get = |param: &str| animate::flow_param(flow, &live, param).cloned();
                    let num = |param: &str, default: f64| get(param).and_then(|v| v.as_f64()).unwrap_or(default);
                    let flag = |param: &str, default: bool| get(param).and_then(|v| v.as_bool()).unwrap_or(default);
                    use crate::tracking::param as p;
                    let params = if suffix == "body" {
                        vec![
                            float("weight", 0.0, 1.0, 0.0, 1.0, num(p::BODY_WEIGHT, 1.0)),
                            boolean("upper_body", true, flag(p::UPPER_BODY, true)),
                            boolean("mirror", false, flag(p::BODY_MIRROR, false)),
                            float("smooth", 0.0, 1.0, 0.0, 0.5, num(p::SMOOTH, 0.5)),
                        ]
                    } else {
                        vec![
                            float("weight", 0.0, 1.0, 0.0, 1.0, num(p::FACE_WEIGHT, 1.0)),
                            boolean("mirror", false, flag(p::FACE_MIRROR, false)),
                        ]
                    };
                    nodes.push(Node { id, kind, owner: owner.clone(), available: true, params });
                }
                _ => nodes.push(planned(id, kind, owner.clone())),
            }
        }
    }
    // Expression shortcuts: the workflow's Key Bind nodes.
    if let Some(flow) = settings.flow.as_ref() {
        for shortcut in animate::shortcuts(flow) {
            let mode = if animate::SHORTCUT_MODES.contains(&shortcut.mode.as_str()) {
                shortcut.mode.clone()
            } else {
                "hold".to_string()
            };
            nodes.push(Node {
                id: format!("shortcuts/{}", shortcut.id),
                kind: "shortcut",
                owner: None,
                available: true,
                params: vec![
                    Param {
                        key: "key".into(),
                        kind: ParamKind::Text,
                        default: json!(""),
                        value: json!(shortcut.key),
                    },
                    boolean("ctrl", false, shortcut.ctrl),
                    boolean("shift", false, shortcut.shift),
                    boolean("alt", false, shortcut.alt),
                    choice("mode", &animate::SHORTCUT_MODES, "hold", &mode),
                    choice("expression", &animate::PRESET_EXPRESSIONS, "happy", &shortcut.expression),
                ],
            });
        }
    }
    let scene = &settings.scene;
    let limit = crate::settings::SCENE_MAX_OFFSET as f64;
    let (low, high) = crate::settings::SCENE_SCALE;
    let (low, high) = (low as f64, high as f64);
    nodes.push(Node {
        id: "scene".into(),
        kind: "scene",
        owner: None,
        available: true,
        params: vec![
            Param {
                key: "file".into(),
                kind: ParamKind::Text,
                default: Value::Null,
                value: json!(scene.file),
            },
            boolean("visible", true, scene.visible),
            float("x", -limit, limit, 0.0, 0.0, scene.position[0] as f64),
            float("y", -limit, limit, 0.0, 0.0, scene.position[1] as f64),
            float("z", -limit, limit, 0.0, 0.0, scene.position[2] as f64),
            float("yaw", -180.0, 180.0, 0.0, 0.0, scene.yaw as f64),
            float("scale", low, high, 0.0, 1.0, scene.scale as f64),
            float(
                "exposure",
                crate::settings::SCENE_EXPOSURE.0 as f64,
                crate::settings::SCENE_EXPOSURE.1 as f64,
                0.0,
                0.0,
                scene.exposure as f64,
            ),
            boolean("sky", true, scene.sky),
            float(
                "ambient",
                crate::settings::SCENE_AMBIENT.0 as f64,
                crate::settings::SCENE_AMBIENT.1 as f64,
                0.0,
                0.3,
                scene.ambient as f64,
            ),
            boolean("cutaway", true, scene.cutaway),
        ],
    });
    let camera = &settings.camera;
    let d = &defaults.camera;
    nodes.push(Node {
        id: "camera".into(),
        kind: "camera",
        owner: None,
        available: true,
        params: vec![
            choice("preset", &["body", "face"], &d.preset, &camera.preset),
            float("yaw", 0.0, 360.0, 0.0, d.yaw as f64, camera.yaw as f64),
            float(
                "pitch",
                -MAX_PITCH as f64,
                MAX_PITCH as f64,
                0.0,
                d.pitch as f64,
                camera.pitch as f64,
            ),
            float(
                "distance",
                MIN_DISTANCE as f64,
                MAX_DISTANCE as f64,
                0.0,
                d.distance as f64,
                camera.distance as f64,
            ),
            float("pan_x", -10.0, 10.0, 0.0, d.pan[0] as f64, camera.pan[0] as f64),
            float("pan_y", -10.0, 10.0, 0.0, d.pan[1] as f64, camera.pan[1] as f64),
            float("pan_z", -10.0, 10.0, 0.0, d.pan[2] as f64, camera.pan[2] as f64),
            boolean("mouse", true, camera.mouse),
        ],
    });
    let light = settings.light.lighting();
    let default_light = defaults.light.lighting();
    nodes.push(Node {
        id: "light".into(),
        kind: "light",
        owner: None,
        available: true,
        params: vec![
            float(
                "azimuth",
                -180.0,
                180.0,
                0.0,
                round(default_light.azimuth_degrees() as f64),
                light.azimuth_degrees() as f64,
            ),
            float(
                "elevation",
                -89.0,
                89.0,
                0.0,
                round(default_light.elevation_degrees() as f64),
                light.elevation_degrees() as f64,
            ),
        ],
    });
    // Inverse kinematics on top of the motion: `ik.foot_grounding`.
    nodes.push(Node {
        id: "ik".into(),
        kind: "ik",
        owner: None,
        available: true,
        params: vec![boolean("foot_grounding", defaults.ik.foot_grounding, settings.ik.foot_grounding)],
    });
    for card in &settings.ai_cards {
        let mut params = vec![boolean("enabled", true, card.enabled)];
        params.extend(card.params.iter().map(|p| Param {
            key: p.key.clone(),
            kind: p.kind.clone(),
            default: p.default.clone().unwrap_or(Value::Null),
            value: p.value.clone(),
        }));
        nodes.push(Node {
            id: format!("ai/{}", card.id),
            kind: "ai",
            owner: None,
            available: true,
            params,
        });
    }
    nodes
}

/// Check a value against a parameter type and bring it into range. A value
/// of the wrong type is refused rather than guessed.
pub fn check_value(kind: &ParamKind, value: &Value) -> Res<Value> {
    let ok = match kind {
        ParamKind::Float { .. } => value.as_f64().is_some_and(f64::is_finite),
        ParamKind::Int { .. } => value.as_i64().is_some(),
        ParamKind::Bool => value.is_boolean(),
        ParamKind::Choice { options } => value
            .as_str()
            .is_some_and(|v| options.iter().any(|o| o == v)),
        ParamKind::Color => value.as_str().and_then(parse_hex_color).is_some(),
        ParamKind::Text => value.is_string() || value.is_null(),
    };
    if !ok {
        return Err(format!("value {value} does not fit this parameter"));
    }
    let mut param = AiParam {
        key: "v".into(),
        label: String::new(),
        kind: kind.clone(),
        value: value.clone(),
        default: None,
    };
    if !matches!(kind, ParamKind::Text) || !value.is_null() {
        param.normalise();
    }
    Ok(param.value)
}

/// Before one of a character's place values (`x`, `z`, `height`, `yaw`,
/// or `auto` set to false) is changed while it is arranged automatically:
/// give it a place by hand where it stands now (`current`, scene-relative,
/// from the window), so changing one value leaves the others where they
/// were instead of at 0. Other parameters are left alone.
pub fn start_from_current_place(
    settings: &mut Settings,
    id: &str,
    key: &str,
    value: &Value,
    current: impl Fn(usize) -> Option<crate::settings::Placement>,
) {
    let Some(index) = id
        .strip_prefix("character/")
        .and_then(|rest| rest.strip_suffix("/model"))
        .and_then(|i| i.parse::<usize>().ok())
    else {
        return;
    };
    let places = matches!(key, "x" | "z" | "height" | "yaw") || (key == "auto" && value.as_bool() == Some(false));
    if let Some(character) = settings.characters.get_mut(index)
        && places
        && character.placement.is_none()
        && let Some(now) = current(index)
    {
        character.placement = Some(now.clamped());
    }
}

/// Settings with one parameter changed. Unknown nodes or parameters, planned
/// nodes and values of the wrong type are refused.
pub fn set_param(settings: &Settings, id: &str, key: &str, value: &Value) -> Res<Settings> {
    let node = nodes(settings)
        .into_iter()
        .find(|node| node.id == id)
        .ok_or_else(|| format!("no node {id}"))?;
    if !node.available {
        return Err(format!("{id} is planned and has no parameters yet"));
    }
    let param = node
        .params
        .iter()
        .find(|p| p.key == key)
        .ok_or_else(|| format!("{id} has no parameter {key}"))?;
    let value = check_value(&param.kind, value)?;
    let mut out = settings.clone();
    let f = || value.as_f64().unwrap_or_default() as f32;
    match (node.kind, key) {
        ("language", _) => out.language = value.as_str().unwrap_or("en").to_string(),
        ("quality", "msaa") => out.display.msaa = value.as_bool().unwrap_or(true),
        ("quality", "msaa_samples") => out.display.msaa_samples = value.as_i64().unwrap_or(4) as u32,
        ("quality", "background") => {
            out.display.background = value
                .as_str()
                .and_then(parse_hex_color)
                .unwrap_or(crate::settings::STUDIO_BACKGROUND)
        }
        ("quality", "backdrop") => out.display.backdrop = value.as_str().unwrap_or(crate::settings::BACKDROP_STUDIO).to_string(),
        ("quality", "vsync") => out.display.vsync = value.as_bool().unwrap_or(true),
        ("quality", "debug_view") => {
            out.display.debug_view = value.as_str().and_then(crate::debug_view::index).unwrap_or(0)
        }
        ("quality", _) => {
            let stored = fx_stored_value(key, &value)?;
            out.set_post(key, stored);
        }
        ("character-shader", _) => {
            let index: usize = id
                .split('/')
                .nth(1)
                .and_then(|i| i.parse().ok())
                .ok_or("bad character id")?;
            let mut shader = out.character_shader(index);
            match key {
                "shader" => shader.choose(value.as_str().filter(|v| *v != "none")),
                "preset" => {
                    let name = value.as_str().unwrap_or_default();
                    let user = out
                        .user_presets()
                        .into_iter()
                        .find(|p| p.name == name && Some(p.shader.as_str()) == shader.shader());
                    let applied = match user {
                        Some(user) => shader.apply_user_preset(&user),
                        None => shader.apply_preset(name),
                    };
                    if !applied {
                        return Err(format!("no preset {name} for this shader"));
                    }
                }
                _ => match fx_stored_value(key, &value)? {
                    Value::Array(rgb) => {
                        let c = |i: usize| rgb[i].as_f64().unwrap_or(0.0) as f32;
                        shader.set_color(key, [c(0), c(1), c(2)]);
                    }
                    other => {
                        shader.set(key, other.as_f64().unwrap_or(0.0));
                    }
                },
            }
            out.set_character_shader(index, &shader);
        }
        ("character-toon", _) => {
            let index: usize = id
                .split('/')
                .nth(1)
                .and_then(|i| i.parse().ok())
                .ok_or("bad character id")?;
            let mut shader = out.character_shader(index);
            let stored = fx_stored_value(key, &value)?;
            shader.set(key, stored.as_f64().unwrap_or(0.0));
            out.set_character_shader(index, &shader);
        }
        ("character-model", _) => {
            let index: usize = id
                .split('/')
                .nth(1)
                .and_then(|i| i.parse().ok())
                .ok_or("bad character id")?;
            let character = &mut out.characters[index];
            match key {
                "model" => character.model = value.as_str().map(str::to_string),
                "auto" => {
                    if value.as_bool().unwrap_or(true) {
                        character.placement = None;
                    } else if character.placement.is_none() {
                        character.placement = Some(Default::default());
                    }
                }
                "x" | "z" | "height" | "yaw" => {
                    let p = character.placement.get_or_insert_with(Default::default);
                    let v = f();
                    match key {
                        "x" => p.x = v,
                        "z" => p.z = v,
                        "height" => p.height = v,
                        _ => p.yaw = v,
                    }
                    *p = p.clamped();
                }
                _ => character.visible = value.as_bool().unwrap_or(true),
            }
        }
        ("scene", "file") => {
            let file = value.as_str().filter(|f| !f.is_empty()).map(str::to_string);
            if let Some(file) = &file {
                crate::scenery::validate_scene_name(file)?;
            }
            out.scene.file = file;
        }
        ("scene", "visible") => out.scene.visible = value.as_bool().unwrap_or(true),
        ("scene", "x") => out.scene.position[0] = f(),
        ("scene", "y") => out.scene.position[1] = f(),
        ("scene", "z") => out.scene.position[2] = f(),
        ("scene", "yaw") => out.scene.yaw = f(),
        ("scene", "scale") => out.scene.scale = f(),
        ("scene", "exposure") => out.scene.exposure = f(),
        ("scene", "sky") => out.scene.sky = value.as_bool().unwrap_or(true),
        ("scene", "ambient") => out.scene.ambient = f(),
        ("scene", "cutaway") => out.scene.cutaway = value.as_bool().unwrap_or(true),
        ("shortcut", _) => {
            let node = id.strip_prefix("shortcuts/").ok_or("bad shortcut id")?;
            if key == "key" {
                let code = value.as_str().unwrap_or("");
                let plain = code.chars().all(|c| c.is_ascii_alphanumeric());
                if code.len() > 24 || !plain {
                    return Err("a key is a W3C code such as F5, KeyA or Digit1".to_string());
                }
            }
            let flow = out.flow.as_mut().ok_or("the workspace has no workflow")?;
            if !animate::set_shortcut_param(flow, node, key, value.clone()) {
                return Err(format!("the workflow has no node {node}"));
            }
        }
        ("idle-motion" | "expression-keys", _) => {
            let index: usize = id
                .split('/')
                .nth(1)
                .and_then(|i| i.parse().ok())
                .ok_or("bad character id")?;
            let (base, param) = match (node.kind, key) {
                ("idle-motion", "enabled") => (animate::POSE_APPLY, "enabled"),
                ("idle-motion", other) => (animate::IDLE_SOURCE, other),
                ("expression-keys", "enabled") => (animate::EXPRESSION_APPLY, "enabled"),
                (_, other) => (animate::EXPRESSION_SOURCE, other),
            };
            let node = animate::node_id(base, index);
            let flow = out.flow.as_mut().ok_or("the workspace has no workflow")?;
            if !animate::set_flow_param(flow, &node, param, value.clone()) {
                return Err(format!("the workflow has no node {node}"));
            }
        }
        ("face-source" | "body-source", _) => {
            let index: usize = id
                .split('/')
                .nth(1)
                .and_then(|i| i.parse().ok())
                .ok_or("bad character id")?;
            use crate::tracking::param as p;
            let param = match (node.kind, key) {
                ("body-source", "weight") => p::BODY_WEIGHT,
                ("body-source", "upper_body") => p::UPPER_BODY,
                ("body-source", "mirror") => p::BODY_MIRROR,
                ("body-source", "smooth") => p::SMOOTH,
                ("face-source", "weight") => p::FACE_WEIGHT,
                ("face-source", "mirror") => p::FACE_MIRROR,
                _ => return Err(format!("{id} has no parameter {key}")),
            };
            let node = animate::node_id(animate::LIVE_SOURCE, index);
            let flow = out.flow.as_mut().ok_or("the workspace has no workflow")?;
            if !animate::set_flow_param(flow, &node, param, value.clone()) {
                return Err(format!("the workflow has no node {node}"));
            }
        }
        ("camera", "preset") => out.camera.preset = value.as_str().unwrap_or("body").to_string(),
        ("camera", "yaw") => out.camera.yaw = f(),
        ("camera", "pitch") => out.camera.pitch = f(),
        ("camera", "distance") => out.camera.distance = f(),
        ("camera", "pan_x") => out.camera.pan[0] = f(),
        ("camera", "pan_y") => out.camera.pan[1] = f(),
        ("camera", "pan_z") => out.camera.pan[2] = f(),
        ("camera", "mouse") => out.camera.mouse = value.as_bool().unwrap_or(true),
        ("ik", "foot_grounding") => out.ik.foot_grounding = value.as_bool().unwrap_or(true),
        ("light", _) => {
            let light = settings.light.lighting();
            let (mut azimuth, mut elevation) = (light.azimuth_degrees(), light.elevation_degrees());
            if key == "azimuth" {
                azimuth = f();
            } else {
                elevation = f();
            }
            out.light = LightSettings::from_angles(azimuth, elevation);
        }
        ("ai", _) => {
            let card_id = id.strip_prefix("ai/").unwrap_or(id);
            let card = out
                .ai_cards
                .iter_mut()
                .find(|c| c.id == card_id)
                .ok_or("no such card")?;
            if key == "enabled" {
                card.enabled = value.as_bool().unwrap_or(true);
            } else if let Some(p) = card.params.iter_mut().find(|p| p.key == key) {
                p.value = value;
            }
        }
        _ => return Err(format!("{id} {key} cannot be set")),
    }
    out.normalise()?;
    Ok(out)
}

/// The parameters that differ between two sets of settings. Nodes that
/// appear or disappear (a character or an AI card added or removed) are
/// reported with a `null` side.
pub fn diff(before: &Settings, after: &Settings) -> Vec<ParamChange> {
    let (a, b) = (nodes(before), nodes(after));
    let mut changes = Vec::new();
    let value_of = |list: &[Node], id: &str, key: &str| {
        list.iter()
            .find(|n| n.id == id)
            .and_then(|n| n.params.iter().find(|p| p.key == key))
            .map(|p| p.value.clone())
    };
    let mut seen = std::collections::BTreeSet::new();
    for node in a.iter().chain(&b) {
        for param in &node.params {
            if !seen.insert((node.id.clone(), param.key.clone())) {
                continue;
            }
            let old = value_of(&a, &node.id, &param.key);
            let new = value_of(&b, &node.id, &param.key);
            if old != new {
                changes.push(ParamChange {
                    node: node.id.clone(),
                    param: param.key.clone(),
                    before: old.unwrap_or(Value::Null),
                    after: new.unwrap_or(Value::Null),
                });
            }
        }
    }
    changes
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_card_is_a_node_and_character_cards_belong_to_their_row() {
        let mut settings = Settings::default();
        settings.characters.push(Default::default());
        let list = nodes(&settings);
        let ids: Vec<&str> = list.iter().map(|n| n.id.as_str()).collect();
        assert_eq!(ids[0], "display/language");
        assert!(ids.contains(&"character/1/face"));
        let face = list.iter().find(|n| n.id == "character/1/face").unwrap();
        assert_eq!(face.owner.as_deref(), Some("character/1"));
        assert!(!face.available);
        let camera = list.iter().find(|n| n.id == "camera").unwrap();
        let yaw = camera.params.iter().find(|p| p.key == "yaw").unwrap();
        assert_eq!(yaw.kind, ParamKind::Float { min: 0.0, max: 360.0, step: 0.0 });
        assert_eq!(yaw.default, json!(0.0));
        // The described defaults are the defaults.
        for node in nodes(&Settings::default()) {
            for param in node.params {
                if !param.default.is_null() && node.kind != "ai" {
                    assert_eq!(param.default, param.value, "{} {}", node.id, param.key);
                }
            }
        }
    }

    #[test]
    fn parameters_are_set_checked_and_diffed() {
        let settings = Settings::default();
        let after = set_param(&settings, "camera", "yaw", &json!(400.0)).unwrap();
        // Clamped to the range (360), which the camera stores as 0.
        assert_eq!(after.camera.yaw, 0.0);
        let after = set_param(&settings, "light", "azimuth", &json!(-90.0)).unwrap();
        let changes = diff(&settings, &after);
        assert_eq!(changes.len(), 1);
        assert_eq!(changes[0].node, "light");
        assert_eq!(changes[0].param, "azimuth");
        assert_eq!(changes[0].after, json!(-90.0));

        let after = set_param(&settings, "display/language", "language", &json!("en")).unwrap();
        assert_eq!(after.language, "en");
        assert!(set_param(&settings, "display/language", "language", &json!("fr")).is_err());
        assert!(set_param(&settings, "camera", "yaw", &json!("left")).is_err());
        // Foot grounding: on by default, one switch, a change like any other.
        let list = nodes(&settings);
        let ik = list.iter().find(|n| n.id == "ik").unwrap();
        assert_eq!(ik.params[0].key, "foot_grounding");
        assert_eq!((&ik.params[0].default, &ik.params[0].value), (&json!(true), &json!(true)));
        let off = set_param(&settings, "ik", "foot_grounding", &json!(false)).unwrap();
        assert!(!off.ik.foot_grounding);
        let changes = diff(&settings, &off);
        assert_eq!((changes[0].node.as_str(), changes[0].param.as_str()), ("ik", "foot_grounding"));
        assert!(set_param(&settings, "ik", "foot_grounding", &json!(1)).is_err());
        assert!(set_param(&settings, "camera", "zoom", &json!(1)).is_err());
        assert!(set_param(&settings, "character/0/face", "x", &json!(1)).is_err());
        assert!(set_param(&settings, "nowhere", "x", &json!(1)).is_err());
        // With a workflow, the idle and expression cards are nodes too, and
        // their parameters land in the workflow document.
        let mut with_flow = settings.clone();
        with_flow.flow = Some(animate::default_flow(Some(std::path::Path::new("idle.vrma"))));
        let changed = set_param(&with_flow, "character/0/expressions", "expression", &json!("happy")).unwrap();
        assert_eq!(
            animate::flow_param(changed.flow.as_ref().unwrap(), animate::EXPRESSION_SOURCE, "expression"),
            Some(&json!("happy"))
        );
        let step = diff(&with_flow, &changed);
        assert_eq!((step[0].node.as_str(), step[0].param.as_str()), ("character/0/expressions", "expression"));
        assert!(set_param(&with_flow, "character/0/idle", "speed", &json!(9)).is_ok_and(|s| {
            animate::flow_param(s.flow.as_ref().unwrap(), animate::IDLE_SOURCE, "speed") == Some(&json!(4.0))
        }));
        let hidden = set_param(&settings, "character/0/model", "visible", &json!(false)).unwrap();
        assert!(!hidden.characters[0].visible);
        assert_eq!(diff(&settings, &settings), vec![]);
    }

    #[test]
    fn each_character_has_a_shader_node() {
        let mut settings = Settings::default();
        settings.characters.push(Default::default());
        let list = nodes(&settings);
        assert!(!list.iter().any(|n| n.id == "display/shader"));
        let node = list.iter().find(|n| n.id == "character/1/shader").unwrap();
        assert_eq!(node.owner.as_deref(), Some("character/1"));
        assert_eq!(node.params.len(), 2, "no shader: only shader and preset");
        let pbr = set_param(&settings, "character/1/shader", "shader", &json!("pbr_realistic")).unwrap();
        assert_eq!(pbr.character_shader(1).shader(), Some("pbr_realistic"));
        assert!(pbr.character_shader(0).shader().is_none());
        let studio = set_param(&pbr, "character/1/shader", "preset", &json!("studio")).unwrap();
        assert_eq!(studio.character_shader(1).preset, "studio");
        assert_eq!(studio.characters[1].shader.as_ref().unwrap().overrides, Default::default());
        assert!(set_param(&pbr, "character/1/shader", "preset", &json!("nope")).is_err());
        let rim = set_param(&studio, "character/1/shader", "pbr_realistic.rim", &json!(1.25)).unwrap();
        let value = rim.character_shader(1).get("pbr_realistic.rim").unwrap();
        assert!((value - 1.25).abs() < 1e-6);
        let node = nodes(&rim).into_iter().find(|n| n.id == "character/1/shader").unwrap();
        assert!(node.params.iter().any(|p| p.key == "pbr_realistic.rim" && p.value == json!(1.25)));
        let off = set_param(&rim, "character/1/shader", "shader", &json!("none")).unwrap();
        assert!(off.characters[1].shader.is_none());
    }

    #[test]
    fn toon_node_is_each_characters_own() {
        let mut settings = Settings::default();
        settings.characters.push(Default::default());
        let list = nodes(&settings);
        let node = list.iter().find(|n| n.id == "character/1/toon").unwrap();
        assert_eq!(node.owner.as_deref(), Some("character/1"));
        assert_eq!(node.params.len(), fx::toon::PARAMS.len());
        assert!(node.params.iter().any(|p| p.key == "toon.light_env" && p.value == json!(1.0)));
        // No shader chosen: the TOON values still change, on that row only.
        let env = set_param(&settings, "character/1/toon", "toon.light_env", &json!(2.0)).unwrap();
        assert!(env.characters[1].shader.is_none());
        assert_eq!(env.character_shader(1).toon.environment, 2.0);
        assert_eq!(env.character_shader(0).toon.environment, 1.0);
        let key = set_param(&env, "character/1/toon", "toon.light_key", &json!("只用太陽")).unwrap();
        assert_eq!(key.character_shader(1).toon.key, 2);
        let off = set_param(&key, "character/1/toon", "toon.light_scene", &json!(false)).unwrap();
        assert!(!off.character_shader(1).toon.on);
        // A style on top, and off again, leaves them.
        let yugo = set_param(&off, "character/1/shader", "shader", &json!("yugo_style_post")).unwrap();
        assert_eq!(yugo.character_shader(1).toon, off.character_shader(1).toon);
        let node = nodes(&yugo).into_iter().find(|n| n.id == "character/1/shader").unwrap();
        assert!(node.params.iter().all(|p| !p.key.contains("light_env")), "the toon light is not a style parameter");
        let none = set_param(&yugo, "character/1/shader", "shader", &json!("none")).unwrap();
        assert_eq!(none.character_shader(1).toon, off.character_shader(1).toon);
        assert!(set_param(&settings, "character/1/toon", "yugo_style_post.tint_strength", &json!(1.0)).is_err());
    }

    #[test]
    fn one_place_value_keeps_the_others() {
        use crate::settings::Placement;
        let mut settings = Settings::default();
        settings.characters.push(Default::default());
        let now = Placement { x: 0.7, z: -0.2, height: 0.1, yaw: 15.0 };
        let current = |row: usize| (row == 1).then_some(now);
        // Each value alone: the other three stay where the character is.
        for (key, value) in [("x", 2.0), ("z", 3.0), ("height", 0.5), ("yaw", 40.0)] {
            let mut base = settings.clone();
            start_from_current_place(&mut base, "character/1/model", key, &json!(value), current);
            let after = set_param(&base, "character/1/model", key, &json!(value)).unwrap();
            let p = after.characters[1].placement.expect("placed by hand");
            let expected = match key {
                "x" => Placement { x: 2.0, ..now },
                "z" => Placement { z: 3.0, ..now },
                "height" => Placement { height: 0.5, ..now },
                _ => Placement { yaw: 40.0, ..now },
            };
            assert_eq!(p, expected, "{key}");
            assert!(after.characters[0].placement.is_none(), "other rows untouched");
        }
        // `auto` off keeps the current place too; `auto` on goes back.
        let mut base = settings.clone();
        start_from_current_place(&mut base, "character/1/model", "auto", &json!(false), current);
        let off = set_param(&base, "character/1/model", "auto", &json!(false)).unwrap();
        assert_eq!(off.characters[1].placement, Some(now));
        let mut base = off.clone();
        start_from_current_place(&mut base, "character/1/model", "auto", &json!(true), current);
        let on = set_param(&base, "character/1/model", "auto", &json!(true)).unwrap();
        assert!(on.characters[1].placement.is_none());
        // Already placed by hand: nothing is replaced.
        let mut placed = settings.clone();
        placed.characters[1].placement = Some(Placement { x: 5.0, ..Default::default() });
        let mut base = placed.clone();
        start_from_current_place(&mut base, "character/1/model", "yaw", &json!(10.0), current);
        assert_eq!(base, placed);
        // Other parameters and nodes: nothing changes.
        let mut base = settings.clone();
        start_from_current_place(&mut base, "character/1/model", "visible", &json!(false), current);
        start_from_current_place(&mut base, "camera", "yaw", &json!(10.0), current);
        assert_eq!(base, settings);
    }
}
