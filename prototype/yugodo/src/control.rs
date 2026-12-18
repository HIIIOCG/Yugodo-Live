//! Messages between the HTTP thread and the window loop.
//!
//! The window loop owns the window and decides what is on screen. The HTTP
//! thread, and through it the AI tool, asks for changes by sending
//! [`Command`]s and reads back a [`WindowStatus`]. Nothing in here depends on a
//! windowing library, so the HTTP side builds and tests without one.

use crate::Res;
use crate::camera::{self, Preset, View};
use crate::light::Lighting;
use crate::perf::PerfStatus;
use crate::render::{Frame, GpuModel};
use crate::settings::{AiCard, Settings};
use glam::Vec3;
use serde::{Deserialize, Serialize};
use std::sync::mpsc::{Receiver, Sender, channel};
use std::sync::{Arc, Mutex, MutexGuard};

/// A model that is uploaded and ready to draw.
#[derive(Clone)]
pub struct ShownModel {
    /// Path relative to the models folder, for example `folder/file.vrm`.
    pub name: String,
    pub title: String,
    pub vrm_version: String,
    pub gpu_model: Arc<GpuModel>,
    /// Reading, decoding and uploading the file, in milliseconds.
    pub load_ms: f64,
    /// The file itself, for the rig and the expression map of the window.
    pub data: Arc<Vec<u8>>,
    /// Its objects, for the object list.
    pub outline: Arc<crate::model::Outline>,
}

/// Answer to a command that can be refused.
pub type Reply = Sender<Res<String>>;

/// `/api/window/texture-stream`: what to change, then what to do.
#[derive(Debug, Default, Clone, PartialEq)]
pub struct TextureStreamRequest {
    /// Measure automatically when the picture settles.
    pub auto: Option<bool>,
    pub budget_mb: Option<u64>,
    /// Back to every material's own size rule (props rebuilt).
    pub reset: bool,
    /// Measure now; `apply`: and make the maps it asks for.
    pub measure: bool,
    pub apply: bool,
}

pub enum Command {
    /// Put this model in the window. The view goes back to the default; the
    /// light stays as it is.
    Show(ShownModel),
    View(ViewPatch),
    /// A view change that is answered (a fixed camera, saved views): the
    /// answer is the view afterwards and the saved views, as JSON.
    ViewAsk(ViewRequest, Reply),
    Light(LightPatch),
    Vsync(bool),
    /// Render what the window is showing and send the image back.
    Capture(Sender<Res<Frame>>),
    /// The last frame's light before post-processing (`frame.pfm`).
    CaptureRaw(Sender<Res<(u32, u32, Vec<f32>)>>),
    /// Texture streaming of the generated material maps
    /// (`/api/window/texture-stream`, crate::texture_stream): its settings,
    /// a measurement now, and the report.
    TextureStream(TextureStreamRequest, Sender<Res<serde_json::Value>>),
    /// The picture output for streaming software (`/api/window/output`,
    /// crate::output): a JSON merge patch on its settings (`None`: only
    /// read), answered with its state.
    Output(Option<serde_json::Value>, Sender<Res<serde_json::Value>>),
    /// A JSON merge patch on the panel's settings (see [`Settings::patched`]).
    Settings(serde_json::Value, Reply),
    /// Add an AI card, or replace the one with the same id.
    Card(AiCard, Reply),
    RemoveCard(String, Reply),
    /// Add a feature pack, or replace the one with the same id.
    Feature(Box<crate::feature::Feature>, Reply),
    RemoveFeature(String, Reply),
    Undo(Reply),
    Redo(Reply),
    /// Performance overlay: 0 off, 1 brief, 2 detailed.
    Overlay(u8),
    /// Open the tutorial (src/tutorial.rs) at a step, optionally in a
    /// language (`zh-TW`/`en`; none: the install language), or close it
    /// (`None`).
    Tutorial(Option<(usize, Option<crate::i18n::Lang>)>),
    /// Test input, fed into the same handling as the real mouse and keyboard.
    Input(Vec<InputStep>),
    /// Set one parameter of one node: id, parameter, value.
    Node(String, String, serde_json::Value, Reply),
    /// Set several values of the tree as one step: `<node id>.<param>` and
    /// value, in order (src/tree.rs). Answers one line per value as stored.
    Set(Vec<(String, serde_json::Value)>, Reply),
    /// Switch to a workspace of the left menu, by name or folder.
    Workspace(String, Reply),
    /// The object list of character row N (JSON), or, with (key, shown),
    /// show or hide one object.
    Objects(usize, Option<(String, bool)>, Reply),
    /// Transparent mode on or off.
    Transparent(bool),
    /// Keep the window on top, or not.
    Pin(bool),
    /// Close the window: `true` without asking (unsaved changes are
    /// dropped), `false` as the close button does (asks when unsaved).
    Close(bool),
    /// The last panel disconnected and its reload grace period elapsed.
    LastPanelClosed,
    /// Rebuild from source and swap the window for the new build (as the
    /// reload button does).
    Reload,
    /// Copy a .vrm (full path) into the workspace and show it in a row.
    ImportModel(String, usize, Reply),
    /// Run or hold the character's animation (held: the last pose stays).
    Animate(bool),
    /// The scene card's bake buttons.
    Bake(crate::render::scene_pbr::scene_bake::BakeRequest),
    /// The last frames, one record each ([`FrameRecord`], JSON list).
    Frames(Reply),
    /// Everything the clipping measurements read, copied out of the window
    /// in one go: the characters' skeletons and the prop parts near them
    /// (`GET /api/window/clipping`, `/api/window/motion-check`;
    /// src/motion_check.rs). The measuring runs on the asking thread.
    MotionScene(Sender<Res<Box<crate::motion_check::Scene>>>),
    /// Everything the measurement table reads, copied out of the window in
    /// one go (`GET /api/window/measure`; src/measure.rs). Refused until the
    /// last change is on screen in full, unless the flag is set.
    Measure(bool, Sender<Res<Box<crate::measure::Scene>>>),
    /// What the pose search found, written into the feature packs as one
    /// undo step (`POST /api/window/motion-fit?apply=1`): poses, knob
    /// values and ranges, where routine stops are.
    /// With the flag, into the step before it when that is the same AI's
    /// (the pack it just sent): the pack and its fitted pose undo together.
    MotionEdits(Vec<crate::motion_check::MotionEdit>, bool, Reply),
    /// Put a crowd behind the characters (a stress test), or remove it
    /// (count 0).
    Crowd(CrowdRequest, Reply),
    /// Street traffic outside the room on or off (`POST /api/window/traffic`).
    Traffic(TrafficRequest, Reply),
    /// The pet cat on or off (`POST /api/window/pet`, src/pet.rs).
    Pet(PetRequest, Reply),
    /// Character row N's face card to the iPhone, finding the phone by
    /// itself, and connect (`POST /api/window/tracking/iphone/pair`); with
    /// `false` (`stop=1`), disconnect that row's face source.
    IphonePair(usize, bool, Reply),
    /// The mouse in the chat panel (`POST /panel/pointer`): one drag step,
    /// wheel turn or double click on the panel's picture, applied as the
    /// same mouse move would be in the window.
    Pointer(PanelPointer),
    /// Bring the window back from the tray, or show and focus it
    /// (`POST /panel/show`, the tray menu).
    ShowWindow,
    /// The tray menu's quit: as the close button (asks when there are
    /// unsaved changes, showing the window to ask).
    TrayQuit,
    /// A click on a suggestion card, or the Auto UI switch
    /// (`POST /api/window/suggestions/action`, `/panel/suggestions/action`;
    /// src/auto_ui.rs). Checked and carried out on the window thread.
    Suggestion(SuggestionRequest, Sender<SuggestionReply>),
    /// A command sent by a registered AI (`X-Agent`): the undo steps it
    /// makes, and its injected mouse, are attributed to that AI.
    As(crate::agents::Author, Box<Command>),
    /// Keep human panel gestures out of AI chat ownership while preserving history attribution.
    PanelGesture(Box<Command>),
}

impl Command {
    /// A short name of what the command does, for the AI's badge when it
    /// makes no undo step.
    pub fn kind(&self) -> &'static str {
        match self {
            Command::Show(_) => "model",
            Command::View(_) | Command::ViewAsk(..) => "view",
            Command::Light(_) => "light",
            Command::Vsync(_) => "vsync",
            Command::Capture(_) => "frame.png",
            Command::CaptureRaw(_) => "frame.pfm",
            Command::TextureStream(..) => "texture-stream",
            Command::Output(..) => "output",
            Command::Settings(..) => "settings",
            Command::Card(..) => "card",
            Command::RemoveCard(..) => "card/remove",
            Command::Feature(..) => "feature",
            Command::RemoveFeature(..) => "feature/remove",
            Command::Undo(_) => "undo",
            Command::Redo(_) => "redo",
            Command::Overlay(_) => "overlay",
            Command::Tutorial(_) => "tutorial",
            Command::Input(_) => "input",
            Command::Node(..) => "node",
            Command::Set(..) => "set",
            Command::Workspace(..) => "workspace",
            Command::Objects(..) => "objects",
            Command::Transparent(_) => "transparent",
            Command::Pin(_) => "pin",
            Command::Close(_) => "close",
            Command::LastPanelClosed => "panel/detached",
            Command::Reload => "reload",
            Command::ImportModel(..) => "model/import",
            Command::Animate(_) => "animation",
            Command::Bake(_) => "bake",
            Command::Frames(_) => "frames",
            Command::MotionScene(_) => "motion-check",
            Command::Measure(..) => "measure",
            Command::MotionEdits(..) => "motion-fit",
            Command::Crowd(..) => "crowd",
            Command::Traffic(..) => "traffic",
            Command::Pet(..) => "pet",
            Command::IphonePair(..) => "tracking/iphone/pair",
            Command::Pointer(_) => "pointer",
            Command::ShowWindow => "show",
            Command::TrayQuit => "quit",
            Command::Suggestion(..) => "suggestion",
            Command::As(_, inner) | Command::PanelGesture(inner) => inner.kind(),
        }
    }
}

/// What can be asked of the suggestion bubbles. There is nothing else: no
/// command text, no path, no file name goes through here.
#[derive(Debug, Clone, PartialEq)]
pub enum SuggestionRequest {
    /// An explicit local UI gesture. The caller cannot choose a URL.
    ReturnToChat,
    Visit { round: String, revision: u64 },
    AcknowledgeWelcome { from_panel: bool },
    Chat { text: String },
    ReplaceBubbles { revision: u64, options: Vec<crate::auto_ui::AiOption> },
    /// Do what the card offers. `revision` is the list the click was made
    /// in (an older one is refused). `choice`, for a card that asks the
    /// user to pick: a name from the window's own lists (a character, a
    /// scene) or one of the card's fixed values; anything else is refused.
    /// `from_panel`: clicked in the chat panel, so a card whose setup is in
    /// the window brings the window forward.
    Run { id: String, revision: u64, choice: Option<String>, from_panel: bool },
    /// Close the card (remembered).
    Dismiss { id: String, revision: u64 },
    /// Show the closed and finished cards again.
    Reset,
    /// The Auto UI switch.
    Enable(bool),
    /// Go into a round of the window's bubbles (`revision` as for `Run`).
    Enter { round: String, revision: u64 },
    /// One round back in the window's bubbles.
    Back,
    /// Fold the bubbles into their button (`true`) or unfold them: the
    /// window's, or the chat panel's own (`from_panel`). Remembered.
    Collapse { collapsed: bool, from_panel: bool },
}

/// The window's answer: an HTTP status and a JSON body that always holds
/// the suggestions as they are afterwards (`suggestions`).
#[derive(Debug, Clone)]
pub struct SuggestionReply {
    pub status: u16,
    pub body: serde_json::Value,
}

/// `POST /api/window/crowd`: how many, which model (none: character 1's),
/// spring bones on or off, and how far behind the characters the crowd
/// starts (nobody, walkers included, comes closer than that).
#[derive(Debug, Clone, Default)]
pub struct CrowdRequest {
    pub count: u32,
    pub model: Option<String>,
    pub springs: bool,
    pub near: f32,
    /// `layout=city`: the street outside the room's back windows, each
    /// person doing their own thing (see `src/crowd.rs`), instead of the
    /// stress-test grid behind the characters.
    pub city: bool,
    /// `models=a.vrm,b.vrm&weights=3,1,n2`: a mixed crowd, each model with
    /// its share (a weight, or `n2` exactly two people). `models=auto`
    /// takes every bundled model (not `models/private/`), mascots
    /// (`cool-banana`) as two people only. Empty: `model` alone.
    pub models: Vec<(String, crate::render::crowd::Share)>,
    /// `models=auto`.
    pub auto_models: bool,
    /// `style=1`: the crowd (and riders uploaded afterwards) joins the
    /// shader style's character mask, so every person gets row 1's
    /// outlines, halos and drop shadow. Off by default: background people
    /// are plain MToon and stay out of the style's passes.
    pub style: bool,
}

/// `POST /api/window/traffic`: on or off, how busy (1: about 61 vehicles),
/// whether riders and drivers are drawn, and which VRM the riders are
/// (none: the crowd's model, else character 1's; simple figures if neither).
#[derive(Debug, Clone, Default)]
pub struct TrafficRequest {
    pub on: bool,
    pub density: f32,
    pub riders: bool,
    pub model: Option<String>,
}

/// `POST /api/window/pet`: the pet on or off, its kind (only `cat`), and
/// the seed of everything it decides.
#[derive(Debug, Clone, Default)]
pub struct PetRequest {
    pub on: bool,
    pub kind: String,
    pub seed: u64,
}

/// One frame of the window, for `GET /api/window/frames`: to see what
/// happens frame by frame during a drag (hitches, jumps).
#[derive(Debug, Clone, Copy, Serialize)]
pub struct FrameRecord {
    /// Milliseconds since the window opened, and since the frame before.
    pub t_ms: f64,
    pub dt_ms: f64,
    /// The window's inner area on the desktop (physical): x, y, width, height.
    pub window: [i32; 4],
    /// Transparent mode: the characters' centre on the desktop (physical).
    pub centre: Option<[f64; 2]>,
    pub yaw: f32,
    pub pitch: f32,
    /// A mouse button is held over the 3D view, or the window is being moved.
    pub dragging: bool,
    /// Transparent mode changed the window's size at the start of this frame.
    pub resized: bool,
}

/// A mouse button of injected input.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Button {
    #[default]
    Left,
    Right,
    Middle,
}

/// Test input as the control interface accepts it (`POST /api/window/input`).
/// Positions are physical pixels inside the window, as `viewport` reports.
/// `click`, `double_click` and `drag` are shorthands that expand into the
/// basic steps, one frame apart, so the UI sees them as it sees real input.
#[derive(Debug, Clone, PartialEq, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum InputEvent {
    Move {
        x: f64,
        y: f64,
    },
    Down {
        #[serde(default)]
        button: Button,
    },
    Up {
        #[serde(default)]
        button: Button,
    },
    Click {
        x: f64,
        y: f64,
        #[serde(default)]
        button: Button,
    },
    DoubleClick {
        x: f64,
        y: f64,
    },
    Drag {
        from: [f64; 2],
        to: [f64; 2],
        #[serde(default)]
        button: Button,
        /// Moves between press and release (default 8).
        #[serde(default)]
        steps: Option<u32>,
    },
    /// Wheel notches; positive is away from the user (closer).
    Wheel {
        notches: f32,
    },
    /// Precise scroll delta in physical pixels (such as a trackpad).
    ScrollPixels { x: f64, y: f64 },
    /// Hold or release modifier keys for the following steps.
    Modifiers {
        #[serde(default)]
        ctrl: bool,
        #[serde(default)]
        shift: bool,
        #[serde(default)]
        alt: bool,
    },
    /// One key press: `F3`, `Escape`, `ArrowLeft`, `Home`, `z`, `1`...
    /// `ctrl`, `shift` and `alt` are held for this key only.
    Key {
        key: String,
        #[serde(default)]
        ctrl: bool,
        #[serde(default)]
        shift: bool,
        #[serde(default)]
        alt: bool,
    },
    /// Press a key and keep it down (for shortcuts that act while held);
    /// `ctrl` and `shift` are held with it.
    KeyDown {
        key: String,
        #[serde(default)]
        ctrl: bool,
        #[serde(default)]
        shift: bool,
        #[serde(default)]
        alt: bool,
    },
    /// Release a key pressed with `key_down`.
    KeyUp { key: String },
    /// The window loses the keyboard focus (as when another window is
    /// clicked); keys held are dropped.
    Blur,
    /// Let the window draw a frame before the next step.
    Frame,
    /// Whether the following test input may really move the window (a
    /// transparent window dragged with the middle button). Off by default:
    /// test input only reports the move (`window_drag`), so a test never
    /// moves a window someone is using. For test windows of one's own.
    WindowMoves { allow: bool },
}

/// What the chat panel's mouse does to the view, as the window's own
/// mouse does it (src/orbit.rs): left drag turns, right / middle / Shift +
/// left drag slides, Ctrl + left drag moves the light, the wheel zooms, a
/// double click goes back to the default view.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum PanelPointer {
    /// Drag in the panel's CSS pixels (right and down positive).
    Rotate { dx: f32, dy: f32 },
    /// Drag in pixels of a picture `height` pixels tall (the panel's
    /// picture), so the point under the pointer stays under it.
    Pan { dx: f32, dy: f32, height: f32 },
    Light { dx: f32, dy: f32 },
    /// Wheel notches, positive away from the user (closer).
    Zoom { notches: f32 },
    Reset,
}

/// Largest move one `/panel/pointer` request may carry (pixels or notches).
pub const MAX_POINTER_STEP: f32 = 4000.0;

impl PanelPointer {
    /// From the query of `POST /panel/pointer`: `kind` (rotate, pan,
    /// light, zoom, reset) with `dx`, `dy`, `h` or `notches`.
    pub fn parse(get: impl Fn(&str) -> Option<String>) -> Res<PanelPointer> {
        let number = |key: &str| -> Res<f32> {
            let text = get(key).ok_or_else(|| format!("missing parameter: {key}"))?;
            let value: f32 = text.trim().parse().map_err(|_| format!("{key} must be a number"))?;
            if !value.is_finite() || value.abs() > MAX_POINTER_STEP {
                return Err(format!("{key} must be a number between -{MAX_POINTER_STEP} and {MAX_POINTER_STEP}"));
            }
            Ok(value)
        };
        let kind = get("kind").ok_or_else(|| "missing parameter: kind".to_string())?;
        Ok(match kind.as_str() {
            "rotate" => PanelPointer::Rotate { dx: number("dx")?, dy: number("dy")? },
            "light" => PanelPointer::Light { dx: number("dx")?, dy: number("dy")? },
            "pan" => {
                let height = number("h")?;
                if height < 16.0 {
                    return Err("h (the picture's height) must be at least 16".to_string());
                }
                PanelPointer::Pan { dx: number("dx")?, dy: number("dy")?, height }
            }
            "zoom" => PanelPointer::Zoom { notches: number("notches")?.clamp(-50.0, 50.0) },
            "reset" => PanelPointer::Reset,
            other => return Err(format!("kind must be rotate, pan, light, zoom or reset (got \"{other}\")")),
        })
    }
}

/// The basic steps the window carries out.
#[derive(Debug, Clone, PartialEq)]
pub enum InputStep {
    Move(f64, f64),
    Button(Button, bool),
    Wheel(f32),
    ScrollPixels(f64, f64),
    Modifiers { ctrl: bool, shift: bool, alt: bool },
    Key { key: String, ctrl: bool, shift: bool, alt: bool },
    /// One key going down or up (modifiers as held at the time).
    KeyState { key: String, pressed: bool },
    Blur,
    Frame,
    WindowMoves(bool),
}

/// Most steps one request may queue.
pub const MAX_INPUT_STEPS: usize = 2000;

/// Turn the shorthands into basic steps.
pub fn expand_input(events: &[InputEvent]) -> Res<Vec<InputStep>> {
    use InputStep as S;
    let mut steps = Vec::new();
    for event in events {
        match event {
            InputEvent::Move { x, y } => steps.push(S::Move(*x, *y)),
            InputEvent::Down { button } => steps.push(S::Button(*button, true)),
            InputEvent::Up { button } => steps.push(S::Button(*button, false)),
            InputEvent::Click { x, y, button } => steps.extend([
                S::Move(*x, *y),
                S::Frame,
                S::Button(*button, true),
                S::Frame,
                S::Button(*button, false),
                S::Frame,
            ]),
            InputEvent::DoubleClick { x, y } => steps.extend([
                S::Move(*x, *y),
                S::Frame,
                S::Button(Button::Left, true),
                S::Button(Button::Left, false),
                S::Frame,
                S::Button(Button::Left, true),
                S::Button(Button::Left, false),
                S::Frame,
            ]),
            InputEvent::Drag {
                from,
                to,
                button,
                steps: count,
            } => {
                let count = count.unwrap_or(8).clamp(1, 200);
                steps.extend([
                    S::Move(from[0], from[1]),
                    S::Frame,
                    S::Button(*button, true),
                    S::Frame,
                ]);
                for i in 1..=count {
                    let t = i as f64 / count as f64;
                    steps.push(S::Move(
                        from[0] + (to[0] - from[0]) * t,
                        from[1] + (to[1] - from[1]) * t,
                    ));
                    steps.push(S::Frame);
                }
                steps.extend([S::Button(*button, false), S::Frame]);
            }
            InputEvent::Wheel { notches } => steps.push(S::Wheel(*notches)),
            InputEvent::ScrollPixels { x, y } => steps.push(S::ScrollPixels(*x, *y)),
            InputEvent::WindowMoves { allow } => steps.push(S::WindowMoves(*allow)),
            InputEvent::Modifiers { ctrl, shift, alt } => steps.push(S::Modifiers {
                ctrl: *ctrl,
                shift: *shift,
                alt: *alt,
            }),
            InputEvent::Key { key, ctrl, shift, alt } => {
                if key.is_empty() || key.chars().count() > 16 {
                    return Err(format!("unknown key \"{key}\""));
                }
                steps.push(S::Key {
                    key: key.clone(),
                    ctrl: *ctrl,
                    shift: *shift,
                    alt: *alt,
                });
                steps.push(S::Frame);
            }
            InputEvent::KeyDown { key, ctrl, shift, alt } => {
                if key.is_empty() || key.chars().count() > 16 {
                    return Err(format!("unknown key \"{key}\""));
                }
                steps.push(S::Modifiers { ctrl: *ctrl, shift: *shift, alt: *alt });
                steps.push(S::KeyState { key: key.clone(), pressed: true });
                steps.push(S::Frame);
            }
            InputEvent::KeyUp { key } => {
                if key.is_empty() || key.chars().count() > 16 {
                    return Err(format!("unknown key \"{key}\""));
                }
                steps.push(S::KeyState { key: key.clone(), pressed: false });
                steps.push(S::Modifiers { ctrl: false, shift: false, alt: false });
                steps.push(S::Frame);
            }
            InputEvent::Blur => {
                steps.push(S::Blur);
                steps.push(S::Frame);
            }
            InputEvent::Frame => steps.push(S::Frame),
        }
        let finite = steps.iter().all(|step| match step {
            S::Move(x, y) | S::ScrollPixels(x, y) => x.is_finite() && y.is_finite(),
            S::Wheel(n) => n.is_finite(),
            _ => true,
        });
        if !finite {
            return Err("positions and wheel steps must be numbers".to_string());
        }
        if steps.len() > MAX_INPUT_STEPS {
            return Err(format!("at most {MAX_INPUT_STEPS} input steps per request"));
        }
    }
    Ok(steps)
}

/// A partial change to the view: only the fields that are given change.
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct ViewPatch {
    /// Go back to the default view (keeping the preset) before applying the
    /// other fields.
    pub reset: bool,
    pub preset: Option<Preset>,
    pub yaw: Option<f32>,
    pub pitch: Option<f32>,
    pub distance: Option<f32>,
    /// World-space offset of the point the camera looks at: x, y, z in metres.
    pub pan: [Option<f32>; 3],
    /// `Some(true)`: a camera anchored in the world that does not follow the
    /// characters, at `eye` / `target` or, without them, where the camera is
    /// now. `Some(false)`: back to following.
    pub fixed: Option<bool>,
    /// Where the fixed camera is and what it looks at, world metres. Giving
    /// either makes the view fixed.
    pub eye: Option<[f32; 3]>,
    pub target: Option<[f32; 3]>,
    /// Vertical field of view of the fixed camera, degrees.
    pub fov: Option<f32>,
}

/// What `POST /api/window/view` can ask beyond a [`ViewPatch`]. Done in
/// this order: the patch, `recall`, `save`, `forget`.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct ViewRequest {
    pub patch: ViewPatch,
    /// Make this saved view the camera.
    pub recall: Option<String>,
    /// Keep the camera as it then is under this name.
    pub save: Option<String>,
    /// Remove this saved view.
    pub forget: Option<String>,
    /// With `save`: `Some(true)` gives the saved view a shot rig holding
    /// the current `display/quality` overrides and the sun, `Some(false)`
    /// takes its rig away. None leaves the rig of a view of that name.
    pub rig: Option<bool>,
    /// With `save`: the whole shot rig, set explicitly (wins over `rig`).
    pub rig_set: Option<crate::settings::ShotRig>,
    /// With `save`: the rig's shot lights (the rest of the rig as `rig`
    /// says, or as it was).
    pub lights: Option<Vec<crate::settings::ShotLight>>,
}

impl ViewPatch {
    pub fn is_empty(&self) -> bool {
        *self == ViewPatch::default()
    }

    /// Apply to a view, keeping every value inside the range the camera accepts.
    pub fn apply(&self, view: &mut View) {
        self.apply_from(view, None);
    }

    /// [`ViewPatch::apply`], knowing where the camera is now (`current`), so
    /// `fixed` without `eye` and `target` can freeze it there.
    pub fn apply_from(&self, view: &mut View, current: Option<camera::Fixed>) {
        // Where a fixed camera starts from when the patch names only part
        // of it: the fixed camera in use, or the picture on screen.
        let base = view.preset.fixed().or(current);
        if self.reset {
            *view = View::start(if view.preset.fixed().is_some() { Preset::Body } else { view.preset });
        }
        if let Some(preset) = self.preset {
            view.preset = preset;
        }
        if let Some(yaw) = self.yaw.filter(|v| v.is_finite()) {
            view.yaw_degrees = yaw.rem_euclid(360.0);
        }
        if let Some(pitch) = self.pitch.filter(|v| v.is_finite()) {
            view.pitch_degrees = pitch.clamp(-camera::MAX_PITCH, camera::MAX_PITCH);
        }
        if let Some(distance) = self.distance.filter(|v| v.is_finite()) {
            view.distance = distance.clamp(camera::MIN_DISTANCE, camera::MAX_DISTANCE);
        }
        let mut pan = view.pan.to_array();
        for (current, new) in pan.iter_mut().zip(self.pan) {
            if let Some(value) = new.filter(|v| v.is_finite()) {
                *current = value;
            }
        }
        view.pan = Vec3::from_array(pan);

        let wanted = self.fixed == Some(true) || self.eye.is_some() || self.target.is_some();
        let was_fixed = base.filter(|_| view.preset.fixed().is_some());
        if self.fixed == Some(false) {
            if view.preset.fixed().is_some() {
                view.preset = Preset::Body;
            }
        } else if wanted || (self.fov.is_some() && was_fixed.is_some()) {
            let eye = self.eye.map(Vec3::from_array).or(base.map(|b| b.eye));
            let target = self.target.map(Vec3::from_array).or(base.map(|b| b.target));
            let fov = self.fov.or(base.map(|b| b.fov_degrees)).unwrap_or(camera::FIXED_FOV_DEGREES);
            // Numbers that cannot be a camera leave the view as it is.
            if let (Some(eye), Some(target)) = (eye, target)
                && let Some(fixed) = camera::Fixed::new(eye, target, fov)
            {
                view.preset = Preset::Fixed(fixed);
            }
        }
    }
}

/// A change to the light: only the angles that are given change.
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct LightPatch {
    /// Go back to the default light before applying the angles.
    pub reset: bool,
    /// Degrees around the vertical axis; 0 is in front of the model, 90 at
    /// its left (the right of the picture in the front view), 180 behind it.
    pub azimuth: Option<f32>,
    /// Degrees above the horizon; negative is from below.
    pub elevation: Option<f32>,
}

impl LightPatch {
    pub fn is_empty(&self) -> bool {
        *self == LightPatch::default()
    }

    /// Apply to a light. Values that are not numbers are ignored; the
    /// elevation is limited by [`Lighting::from_angles`].
    pub fn apply(&self, light: &mut Lighting) {
        if self.reset {
            *light = Lighting::studio();
        }
        let azimuth = self.azimuth.filter(|v| v.is_finite());
        let elevation = self.elevation.filter(|v| v.is_finite());
        if azimuth.is_none() && elevation.is_none() {
            return;
        }
        *light = Lighting::from_angles(
            azimuth.unwrap_or(light.azimuth_degrees()),
            elevation.unwrap_or(light.elevation_degrees()),
        );
    }
}

#[derive(Debug, Clone, Serialize, PartialEq)]
pub struct LightStatus {
    /// Degrees, -180 to 180. See [`LightPatch::azimuth`].
    pub azimuth: f32,
    /// Degrees, -89 to 89.
    pub elevation: f32,
    /// Unit vector from the model towards the light, world space.
    pub direction: [f32; 3],
}

impl From<&Lighting> for LightStatus {
    fn from(light: &Lighting) -> Self {
        let round = |value: f32| (value * 100.0).round() / 100.0;
        LightStatus {
            azimuth: round(light.azimuth_degrees()),
            elevation: round(light.elevation_degrees()),
            direction: light.direction().to_array().map(|v| (v * 10_000.0).round() / 10_000.0),
        }
    }
}

#[derive(Debug, Clone, Serialize, PartialEq)]
pub struct ViewStatus {
    /// `body`, `face` or `fixed`.
    pub preset: &'static str,
    pub yaw: f32,
    pub pitch: f32,
    pub distance: f32,
    pub pan: [f32; 3],
    /// The camera is anchored in the world and does not follow the
    /// characters. Then `eye`, `target` and `fov` are exactly what was set,
    /// and sending them back (`fixed=1&eye=&target=&fov=`) gives the same
    /// camera bit for bit.
    pub fixed: bool,
    /// Where the camera is and what it looks at (world metres), and its
    /// vertical field of view (degrees). For a following view: where it is
    /// right now. None before the first frame.
    pub eye: Option<[f32; 3]>,
    pub target: Option<[f32; 3]>,
    pub fov: Option<f32>,
}

impl ViewStatus {
    /// With where the camera is now (a following view; a fixed one already
    /// says so itself).
    pub fn at(mut self, current: Option<camera::Fixed>) -> ViewStatus {
        if !self.fixed && let Some(now) = current {
            self.eye = Some(now.eye.to_array());
            self.target = Some(now.target.to_array());
            self.fov = Some(now.fov_degrees);
        }
        self
    }
}

impl From<&View> for ViewStatus {
    fn from(view: &View) -> Self {
        ViewStatus {
            preset: view.preset.name(),
            yaw: view.yaw_degrees,
            pitch: view.pitch_degrees,
            distance: view.distance,
            pan: view.pan.to_array(),
            fixed: view.preset.fixed().is_some(),
            eye: view.preset.fixed().map(|f| f.eye.to_array()),
            target: view.preset.fixed().map(|f| f.target.to_array()),
            fov: view.preset.fixed().map(|f| f.fov_degrees),
        }
    }
}

/// What the window reports about itself. Written by the window loop a few
/// times per second and right after anything changes.
#[derive(Debug, Clone, Serialize)]
pub struct WindowStatus {
    pub open: bool,
    /// Process id, so a test can find this window among several.
    pub pid: u32,
    pub model: Option<String>,
    pub title: Option<String>,
    pub vrm_version: Option<String>,
    /// Every character row: its model and where it stands.
    pub characters: Vec<CharacterStatus>,
    /// The scene loaded, if any.
    pub scene: Option<SceneStatus>,
    /// Scene files the scene card can choose from.
    pub scenes: Vec<String>,
    /// Size of the drawing area in physical pixels.
    pub width: u32,
    pub height: u32,
    pub scale_factor: f64,
    pub fullscreen: bool,
    /// False while the window is minimised or completely covered; no frames
    /// are drawn then.
    pub visible: bool,
    /// Started for an AI (`--hidden`): the window is out of sight, kept
    /// drawing for the chat panel, with an icon in the notification area
    /// (system tray). False once it is shown.
    pub hidden: bool,
    pub vsync: bool,
    pub surface_format: String,
    pub adapter: String,
    /// Frames shown per second, averaged over the last half second.
    pub fps: f64,
    /// Average time from one frame to the next, in milliseconds.
    pub frame_ms: f64,
    /// Average time spent getting the next surface texture. With vertical
    /// sync, this or `present_ms` includes the wait for the display.
    pub acquire_ms: f64,
    /// Average time this program spent preparing and submitting one frame,
    /// not counting the wait for the display.
    pub cpu_ms: f64,
    /// Average time spent handing a frame to the display.
    pub present_ms: f64,
    pub frames: u64,
    pub view: ViewStatus,
    /// Saved views by name (`camera.views` of the settings):
    /// `POST /api/window/view?recall=<name>` goes to one.
    pub views: std::collections::BTreeMap<String, crate::settings::Bookmark>,
    /// The saved view whose shot rig (light for that view) is on, if any.
    pub shot: Option<String>,
    pub light: LightStatus,
    /// Why the most recent frame was not drawn, if it was not.
    pub skipped: Option<String>,
    pub last_error: Option<String>,
    /// Where the 3D view is inside the window: x, y, width, height in
    /// physical pixels. `frame.png` is this area.
    pub viewport: [u32; 4],
    /// Name of the workspace loaded or last saved; none before one is chosen.
    pub workspace: Option<String>,
    /// Its folder.
    pub workspace_path: Option<String>,
    pub ui: UiStatus,
    /// Steps that can be undone and redone.
    pub undo: usize,
    pub redo: usize,
    pub perf: PerfStatus,
    /// Live tracking sources (`body`/`face` by character index, with VMC
    /// diagnostics); `src/tracking.rs` `Status`.
    pub tracking: serde_json::Value,
    /// Feature packs on screen: each prop group's place and turn, each
    /// posed row (see `src/feature.rs`).
    pub features: serde_json::Value,
    /// The reload button: source changed, newer build, building, last error.
    pub reload: serde_json::Value,
    /// The stress-test crowd (`POST /api/window/crowd`): count, model,
    /// spring bones, threads and the time posing it takes; null without one.
    pub crowd: serde_json::Value,
    /// Street traffic (`POST /api/window/traffic`): vehicles, signal state,
    /// update time; null when off.
    pub traffic: serde_json::Value,
    /// The pet (`POST /api/window/pet`): what it does, where; null when off.
    pub pet: serde_json::Value,
}

/// The scene in the window.
#[derive(Debug, Clone, Default, Serialize, PartialEq)]
pub struct SceneStatus {
    /// File relative to the scenes folder.
    pub file: String,
    pub title: String,
    pub visible: bool,
    pub triangles: usize,
    pub draw_calls: usize,
    pub load_ms: f64,
    /// Baked lighting (the quality card's "烘焙" choices).
    pub bake: Option<crate::render::scene_pbr::scene_bake::BakeStatus>,
}

/// One character row in the window.
#[derive(Debug, Clone, Default, Serialize, PartialEq)]
pub struct CharacterStatus {
    /// The model the row asks for.
    pub model: Option<String>,
    /// Title of the model shown (none while it is not loaded).
    pub title: Option<String>,
    pub visible: bool,
    /// Whether it has a rig (idle motion, springs, expressions).
    pub moving: bool,
    /// Where it stands beside the others: world metres from its file position.
    pub offset: [f32; 3],
    /// How it got its place: "hand" (placed by hand), "row" (side by side,
    /// no scene), "hint" / "search" (found in the scene), "outside" (the
    /// scene has nowhere to stand: in front of it). None while not loaded.
    pub spot: Option<String>,
    /// Its feet on the ground (foot grounding, src/foot_ik.rs); none
    /// without a rig or without legs.
    pub feet: Option<FeetStatus>,
}

/// A character's feet as last posed.
#[derive(Debug, Clone, Default, Serialize, PartialEq)]
pub struct FeetStatus {
    /// How much of the foot grounding is applied: 0 off (switched off, or
    /// in a feature's pose) … 1 on.
    pub grounding: f64,
    /// How far the grounding lowers the pelvis, metres.
    pub pelvis_drop: f64,
    /// Lowest point of the left and of the right sole above the ground,
    /// metres (negative: under it); none for a leg the model lacks.
    pub soles: [Option<f64>; 2],
}

/// The state of the window's user interface.
#[derive(Debug, Clone, Default, Serialize, PartialEq)]
pub struct UiStatus {
    pub left_menu: bool,
    pub right_panel: bool,
    /// Width of the card panel in logical pixels (0 while closed).
    pub right_width: f32,
    /// The card that is open, if any.
    pub open_card: Option<String>,
    /// Categories that are folded away.
    pub folded: Vec<String>,
    /// Performance overlay: `off`, `brief` or `detailed`.
    pub overlay: &'static str,
    pub maximized: bool,
    /// Interface language: `en` or `zh-TW`.
    pub language: &'static str,
    /// The language Yugodo was installed in (`install_language` in
    /// preferences.json), when known.
    pub install_language: Option<&'static str>,
    /// The tutorial when open: its step (0-based), steps, and language.
    pub tutorial: Option<TutorialStatus>,
    /// The last time injected input asked the system to move or resize the
    /// window: `move`, or `resize-` plus a direction such as `south-east`.
    /// Injected input never really moves the window; this is what it would do.
    pub window_drag: Option<String>,
    /// How many times that happened, to tell repeats apart.
    pub window_drags: u64,
    /// Injected steps still waiting to be carried out.
    pub input_pending: usize,
    /// The workspace has changes that are not saved.
    pub unsaved: bool,
    /// The "save the changes?" question is open.
    pub close_prompt: bool,
    /// Transparent mode is on.
    pub transparent: bool,
    /// The window stays above the others.
    pub pinned: bool,
    /// Transparent mode: the window takes the mouse where the cursor is
    /// (over a character or the interface); otherwise clicks pass through.
    pub takes_mouse: bool,
    /// Transparent mode: the whole picture around the characters, in
    /// physical pixels, and where the window's 3D area starts in it
    /// (`[width, height, x, y]`). The window shows only part of it where the
    /// picture reaches past the desktop's edge.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub float_picture: Option<[u32; 4]>,
    pub floating_menu: bool,
    pub floating_panel: bool,
    /// The character's animation runs (false while held for a still picture).
    pub animating: bool,
}

/// One step of the undo history, for `GET /api/window/history`.
#[derive(Debug, Clone, Serialize, PartialEq)]
pub struct HistoryItem {
    pub label: String,
    pub source: &'static str,
    /// The AI that made the step, when it sent `X-Agent`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub author: Option<crate::agents::Author>,
    /// The node parameters the step changed.
    pub changes: Vec<crate::nodes::ParamChange>,
    /// False for steps that were undone (they can be redone).
    pub applied: bool,
}

impl Default for WindowStatus {
    fn default() -> Self {
        WindowStatus {
            open: false,
            pid: std::process::id(),
            model: None,
            title: None,
            characters: Vec::new(),
            scene: None,
            scenes: Vec::new(),
            vrm_version: None,
            width: 0,
            height: 0,
            scale_factor: 1.0,
            fullscreen: false,
            visible: false,
            hidden: false,
            vsync: true,
            surface_format: String::new(),
            adapter: String::new(),
            fps: 0.0,
            frame_ms: 0.0,
            acquire_ms: 0.0,
            cpu_ms: 0.0,
            present_ms: 0.0,
            frames: 0,
            view: ViewStatus::from(&View::studio()),
            views: Default::default(),
            shot: None,
            light: LightStatus::from(&Lighting::studio()),
            skipped: None,
            last_error: None,
            viewport: [0; 4],
            workspace: None,
            workspace_path: None,
            ui: UiStatus::default(),
            undo: 0,
            redo: 0,
            perf: PerfStatus::default(),
            tracking: serde_json::Value::Null,
            features: serde_json::Value::Null,
            reload: serde_json::Value::Null,
            crowd: serde_json::Value::Null,
            traffic: serde_json::Value::Null,
            pet: serde_json::Value::Null,
        }
    }
}

/// What the window publishes besides the status: its settings and history.
#[derive(Debug, Clone, Default)]
pub struct Published {
    pub settings: Settings,
    pub history: Vec<HistoryItem>,
}

fn lock(status: &Mutex<WindowStatus>) -> MutexGuard<'_, WindowStatus> {
    status
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
}

/// The HTTP thread's end: send commands, read the status.
#[derive(Clone)]
pub struct WindowLink {
    sender: Sender<Command>,
    wake: Arc<dyn Fn() + Send + Sync>,
    status: Arc<Mutex<WindowStatus>>,
    published: Arc<Mutex<Published>>,
    suggestions: Arc<Mutex<crate::auto_ui::Snapshot>>,
    pub(crate) chat: crate::bubble_chat::Shared,
    agents: crate::agents::Shared,
    pub(crate) panels: crate::panel_lifetime::Shared,
}

impl WindowLink {
    /// The suggestion cards as last published (src/auto_ui.rs).
    pub fn suggestions(&self) -> crate::auto_ui::Snapshot {
        self.suggestions
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .clone()
    }

    pub(crate) fn capture_row(&self, round: &str) -> Option<usize> {
        let snapshot = self.suggestions.lock().unwrap_or_else(|e| e.into_inner());
        snapshot.menu.round(round)?;
        snapshot.menu.capture_row
    }

    /// The AIs that joined (shared with the window loop).
    pub fn agents(&self) -> &crate::agents::Shared {
        &self.agents
    }

    /// Queue a command and wake the window loop, which may be idle while the
    /// window is hidden.
    pub fn send(&self, command: Command) -> Res<()> {
        self.sender
            .send(command)
            .map_err(|_| "the window is closed".to_string())?;
        (self.wake)();
        Ok(())
    }

    pub fn status(&self) -> WindowStatus {
        lock(&self.status).clone()
    }

    pub fn published(&self) -> Published {
        self.published
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .clone()
    }
}

/// The window loop's end.
pub struct WindowEnd {
    pub commands: Receiver<Command>,
    status: Arc<Mutex<WindowStatus>>,
    published: Arc<Mutex<Published>>,
    suggestions: Arc<Mutex<crate::auto_ui::Snapshot>>,
    pub(crate) chat: crate::bubble_chat::Shared,
    pub agents: crate::agents::Shared,
    pub(crate) panels: crate::panel_lifetime::Shared,
}

impl WindowEnd {
    pub fn publish_suggestions(&self, snapshot: crate::auto_ui::Snapshot) {
        *self
            .suggestions
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner()) = snapshot;
    }

    pub fn publish(&self, status: WindowStatus) {
        *lock(&self.status) = status;
    }

    pub fn publish_settings(&self, published: Published) {
        *self
            .published
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner()) = published;
    }
}

/// Create a connected pair. `wake` is called after every command is queued.
pub fn link(wake: impl Fn() + Send + Sync + 'static) -> (WindowLink, WindowEnd) {
    let (sender, commands) = channel();
    let status = Arc::new(Mutex::new(WindowStatus::default()));
    let published = Arc::new(Mutex::new(Published::default()));
    let chat = crate::bubble_chat::Shared::default();
    let suggestions = Arc::new(Mutex::new(crate::auto_ui::Snapshot::default()));
    let agents = crate::agents::shared();
    let panels = crate::panel_lifetime::Shared::default();
    (
        WindowLink {
            sender,
            wake: Arc::new(wake),
            status: status.clone(),
            published: published.clone(),
            suggestions: suggestions.clone(),
            chat: chat.clone(),
            agents: agents.clone(),
            panels: panels.clone(),
        },
        WindowEnd {
            commands,
            status,
            published,
            suggestions,
            chat,
            agents,
            panels,
        },
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicUsize, Ordering};

    #[test]
    fn a_patch_changes_only_what_it_names_and_clamps_the_rest() {
        let mut view = View {
            preset: Preset::Face,
            yaw_degrees: 10.0,
            pitch_degrees: 5.0,
            distance: 2.0,
            pan: Vec3::new(0.1, 0.2, 0.3),
        };
        let before = ViewStatus::from(&view);
        ViewPatch::default().apply(&mut view);
        assert_eq!(ViewStatus::from(&view), before);
        assert!(ViewPatch::default().is_empty());

        ViewPatch {
            yaw: Some(-90.0),
            pitch: Some(500.0),
            distance: Some(0.0),
            pan: [None, Some(-1.0), None],
            ..ViewPatch::default()
        }
        .apply(&mut view);
        assert_eq!(view.preset, Preset::Face);
        assert_eq!(view.yaw_degrees, 270.0);
        assert_eq!(view.pitch_degrees, camera::MAX_PITCH);
        assert_eq!(view.distance, camera::MIN_DISTANCE);
        assert_eq!(view.pan.to_array(), [0.1, -1.0, 0.3]);

        // Values that are not numbers are ignored rather than stored.
        ViewPatch {
            yaw: Some(f32::NAN),
            distance: Some(f32::INFINITY),
            pan: [Some(f32::NAN), None, None],
            ..ViewPatch::default()
        }
        .apply(&mut view);
        assert_eq!(view.yaw_degrees, 270.0);
        assert_eq!(view.distance, camera::MIN_DISTANCE);
        assert_eq!(view.pan.x, 0.1);

        // Reset keeps the preset and clears the rest, then applies the fields.
        ViewPatch {
            reset: true,
            yaw: Some(30.0),
            ..ViewPatch::default()
        }
        .apply(&mut view);
        assert_eq!(view.preset, Preset::Face);
        assert_eq!(view.yaw_degrees, 30.0);
        assert_eq!(view.pitch_degrees, 0.0);
        assert_eq!(view.distance, 1.0);
        assert_eq!(view.pan, Vec3::ZERO);
    }

    #[test]
    fn view_patches_fix_and_release_the_camera() {
        let (eye, target) = ([-1.37, 2.05, 9.81], [0.12, 1.0, 1.6]);
        let mut view = View { yaw_degrees: 350.0, pitch_degrees: 12.0, distance: 0.6, ..View::default() };
        // Eye and target: fixed there, with the default field of view. The
        // following view's own numbers stay for when it is released.
        ViewPatch { fixed: Some(true), eye: Some(eye), target: Some(target), ..ViewPatch::default() }.apply(&mut view);
        let fixed = view.preset.fixed().expect("fixed");
        assert_eq!((fixed.eye.to_array(), fixed.target.to_array(), fixed.fov_degrees), (eye, target, camera::FIXED_FOV_DEGREES));
        assert_eq!((view.yaw_degrees, view.distance), (350.0, 0.6));
        let status = ViewStatus::from(&view);
        assert_eq!((status.preset, status.fixed, status.eye, status.target, status.fov), ("fixed", true, Some(eye), Some(target), Some(30.0)));
        // What is reported, sent back, is the same camera bit for bit.
        let mut replay = View::default();
        ViewPatch { fixed: Some(true), eye: status.eye, target: status.target, fov: status.fov, ..ViewPatch::default() }.apply(&mut replay);
        assert_eq!(replay.preset, view.preset);
        // Only part of it: the rest stays.
        ViewPatch { fov: Some(45.0), ..ViewPatch::default() }.apply(&mut view);
        ViewPatch { target: Some([0.0, 1.0, 0.0]), ..ViewPatch::default() }.apply(&mut view);
        let fixed = view.preset.fixed().expect("fixed");
        assert_eq!((fixed.eye.to_array(), fixed.target.to_array(), fixed.fov_degrees), (eye, [0.0, 1.0, 0.0], 45.0));
        // Yaw and the like do not release it; a camera that cannot be is ignored.
        ViewPatch { yaw: Some(20.0), eye: Some([0.0, 1.0, 0.0]), ..ViewPatch::default() }.apply(&mut view);
        assert_eq!(view.preset.fixed(), Some(fixed));
        assert_eq!(view.yaw_degrees, 20.0);
        // Released: by fixed=0, by a preset, or by reset.
        for release in [
            ViewPatch { fixed: Some(false), ..ViewPatch::default() },
            ViewPatch { preset: Some(Preset::Body), ..ViewPatch::default() },
            ViewPatch { reset: true, ..ViewPatch::default() },
        ] {
            let mut released = view;
            release.apply(&mut released);
            assert_eq!(released.preset, Preset::Body, "{release:?}");
        }
        let mut face = view;
        ViewPatch { preset: Some(Preset::Face), ..ViewPatch::default() }.apply(&mut face);
        assert_eq!(face.preset, Preset::Face);

        // fixed=1 alone freezes the camera where it is now, when that is
        // known; a field of view alone does not fix a following view.
        let now = camera::Fixed::new(Vec3::new(1.0, 2.0, 8.0), Vec3::new(0.0, 1.0, 0.0), 30.0).unwrap();
        let mut following = View::default();
        ViewPatch { fixed: Some(true), ..ViewPatch::default() }.apply(&mut following);
        assert_eq!(following.preset, Preset::Body);
        ViewPatch { fov: Some(50.0), ..ViewPatch::default() }.apply_from(&mut following, Some(now));
        assert_eq!(following.preset, Preset::Body);
        ViewPatch { fixed: Some(true), ..ViewPatch::default() }.apply_from(&mut following, Some(now));
        assert_eq!(following.preset, Preset::Fixed(now));
        // The status of a following view says where the camera is.
        let status = ViewStatus::from(&View::default()).at(Some(now));
        assert_eq!((status.fixed, status.eye, status.fov), (false, Some([1.0, 2.0, 8.0]), Some(30.0)));
        assert_eq!(ViewStatus::from(&View::default()).eye, None);
    }

    #[test]
    fn a_light_patch_changes_only_what_it_names() {
        let mut light = Lighting::from_angles(30.0, 20.0);
        LightPatch::default().apply(&mut light);
        assert_eq!(light, Lighting::from_angles(30.0, 20.0));
        assert!(LightPatch::default().is_empty());

        LightPatch {
            azimuth: Some(-90.0),
            ..LightPatch::default()
        }
        .apply(&mut light);
        let status = LightStatus::from(&light);
        assert_eq!((status.azimuth, status.elevation), (-90.0, 20.0));

        LightPatch {
            elevation: Some(500.0),
            azimuth: Some(f32::NAN),
            ..LightPatch::default()
        }
        .apply(&mut light);
        let status = LightStatus::from(&light);
        assert_eq!((status.azimuth, status.elevation), (-90.0, 89.0));

        // Reset alone gives exactly the default light; with an angle, the
        // angle is applied on top of the default.
        LightPatch {
            reset: true,
            ..LightPatch::default()
        }
        .apply(&mut light);
        // Reset: the window's starting light (the studio stage).
        assert_eq!(light, Lighting::studio());
        LightPatch {
            reset: true,
            azimuth: Some(180.0),
            ..LightPatch::default()
        }
        .apply(&mut light);
        let status = LightStatus::from(&light);
        assert_eq!(status.azimuth.abs(), 180.0);
        assert_eq!(
            status.elevation,
            LightStatus::from(&Lighting::studio()).elevation
        );
    }

    #[test]
    fn input_shorthands_expand_into_frames() {
        let events: Vec<InputEvent> = serde_json::from_value(serde_json::json!([
            {"type": "click", "x": 10, "y": 20},
            {"type": "drag", "from": [0, 0], "to": [100, 50], "steps": 2, "button": "right"},
            {"type": "key", "key": "z", "ctrl": true},
            {"type": "wheel", "notches": -2}
        ]))
        .unwrap();
        let steps = expand_input(&events).unwrap();
        assert_eq!(steps[0], InputStep::Move(10.0, 20.0));
        assert!(steps.contains(&InputStep::Button(Button::Right, true)));
        assert!(steps.contains(&InputStep::Move(50.0, 25.0)));
        assert!(steps.contains(&InputStep::Move(100.0, 50.0)));
        assert!(steps.contains(&InputStep::Key {
            key: "z".into(),
            ctrl: true,
            shift: false,
            alt: false
        }));
        assert_eq!(steps.last(), Some(&InputStep::Wheel(-2.0)));
        let bad: Vec<InputEvent> =
            serde_json::from_value(serde_json::json!([{"type": "key", "key": ""}])).unwrap();
        assert!(expand_input(&bad).is_err());
        assert!(
            serde_json::from_value::<Vec<InputEvent>>(serde_json::json!([{"type": "teleport"}]))
                .is_err()
        );
    }

    #[test]
    fn commands_cross_the_link_and_wake_the_window() {
        let woken = Arc::new(AtomicUsize::new(0));
        let counter = woken.clone();
        let (link, end) = link(move || {
            counter.fetch_add(1, Ordering::SeqCst);
        });
        assert!(!link.status().open);

        link.send(Command::Vsync(false)).expect("send");
        link.clone()
            .send(Command::View(ViewPatch {
                reset: true,
                ..ViewPatch::default()
            }))
            .expect("send");
        assert_eq!(woken.load(Ordering::SeqCst), 2);
        assert!(matches!(end.commands.try_recv(), Ok(Command::Vsync(false))));
        assert!(matches!(end.commands.try_recv(), Ok(Command::View(patch)) if patch.reset));
        assert!(end.commands.try_recv().is_err());

        end.publish(WindowStatus {
            open: true,
            fps: 144.0,
            ..WindowStatus::default()
        });
        let status = link.status();
        assert!(status.open && status.fps == 144.0);

        // Once the window is gone, sending reports it instead of piling up.
        drop(end);
        assert!(link.send(Command::Vsync(true)).is_err());
    }
    #[test]
    fn panel_pointer_steps_are_checked() {
        let parse = |q: &[(&str, &str)]| {
            let q: Vec<(String, String)> = q.iter().map(|(k, v)| (k.to_string(), v.to_string())).collect();
            PanelPointer::parse(|key| q.iter().find(|(k, _)| k == key).map(|(_, v)| v.clone()))
        };
        assert_eq!(parse(&[("kind", "rotate"), ("dx", "10"), ("dy", "-2.5")]), Ok(PanelPointer::Rotate { dx: 10.0, dy: -2.5 }));
        assert_eq!(parse(&[("kind", "light"), ("dx", "1"), ("dy", "2")]), Ok(PanelPointer::Light { dx: 1.0, dy: 2.0 }));
        assert_eq!(parse(&[("kind", "pan"), ("dx", "1"), ("dy", "2"), ("h", "300")]), Ok(PanelPointer::Pan { dx: 1.0, dy: 2.0, height: 300.0 }));
        assert_eq!(parse(&[("kind", "zoom"), ("notches", "45")]), Ok(PanelPointer::Zoom { notches: 45.0 }));
        assert_eq!(parse(&[("kind", "reset")]), Ok(PanelPointer::Reset));
        for bad in [
            vec![],
            vec![("kind", "rotate"), ("dx", "1")],
            vec![("kind", "rotate"), ("dx", "inf"), ("dy", "0")],
            vec![("kind", "rotate"), ("dx", "5000"), ("dy", "0")],
            vec![("kind", "pan"), ("dx", "1"), ("dy", "1")],
            vec![("kind", "pan"), ("dx", "1"), ("dy", "1"), ("h", "2")],
            vec![("kind", "zoom"), ("notches", "x")],
            vec![("kind", "drag"), ("dx", "1"), ("dy", "1")],
        ] {
            assert!(parse(&bad).is_err(), "{bad:?}");
        }
    }
}

/// The tutorial in `ui` of the status.
#[derive(Debug, Clone, PartialEq, serde::Serialize)]
pub struct TutorialStatus {
    pub step: usize,
    pub steps: usize,
    pub language: &'static str,
    /// The step's goal was reached (it has one and the user did it).
    pub done: bool,
}
