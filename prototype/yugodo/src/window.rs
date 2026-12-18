//! The real-time window.
//!
//! One window without the system title bar. The program draws its own
//! interface ([`crate::ui`], egui): a top bar that moves the window, a left
//! menu, a card panel on the right and a performance overlay. The 3D scene is
//! drawn into the area between them, the viewport.
//!
//! Inside the viewport the mouse moves the view:
//!
//! * left drag: rotate
//! * right drag, middle drag or Shift + left drag: move the picture
//! * wheel: closer / further
//! * double click, `R` or Home: back to the default view
//! * Ctrl + left drag: move the light
//!
//! Keys (when no text field has the keyboard): `1` whole body, `2` face,
//! Left / Right previous / next model, `L` default light, `V` vertical sync,
//! F3 performance overlay, F11 full screen, Esc leaves full screen, Ctrl+Z /
//! Ctrl+Y undo / redo, Ctrl+C / Ctrl+V copy / paste a card, Ctrl+X cut an AI
//! card, Ctrl+B / Ctrl+J left menu / card panel. The full list is
//! [`crate::ui::SHORTCUTS`].
//!
//! Every change of a setting, from the panel, the mouse, the keyboard or the
//! control interface, goes into one undo history ([`History`]). Changes made
//! while a drag (or a burst of wheel steps, or typing) is in progress become
//! one step when it ends.
//!
//! The window loop runs on the main thread (required on macOS) and owns the
//! window. The HTTP interface runs on a second thread, shares the GPU and
//! talks to this loop through [`crate::control`], which is how an AI tool
//! changes what is shown and reads the picture back.
//!
//! Everything platform-specific is inside winit, wgpu, egui and rfd (the
//! folder dialog); the only lines written for one operating system turn the
//! Windows drop shadow of the undecorated window on or off.

use crate::Res;
use crate::animate::{self, AnimTimes, CharacterAnim, FlowHost};
use crate::camera::{Camera, Preset, Subject, View};
use crate::control::{
    self, CharacterStatus, Command, SceneStatus, HistoryItem, InputStep, LightStatus, Published, ShownModel, UiStatus,
    ViewStatus, WindowEnd, WindowLink, WindowStatus,
};
use crate::i18n::{Lang, Strings, fill};
use crate::light::Lighting;
use crate::orbit;
use crate::perf::{self, PerfStatus};
use crate::render::{
    self, Acquired, DrawReport, Frame, Gpu, Overlay, Presenter, SharedGpu, WindowScene, lock_gpu,
};
use crate::server;
use crate::catalog;
use crate::scenery;
use crate::settings::{self, CameraSettings, CardClip, History, LightSettings, Settings};
use crate::ui::{self, Action, Shell, UiInfo};
use glam::Vec3;
use std::collections::{HashSet, VecDeque};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use winit::application::ApplicationHandler;
use winit::dpi::{LogicalSize, PhysicalPosition};
use winit::event::{ElementState, MouseButton, MouseScrollDelta, WindowEvent};
use winit::event_loop::{ActiveEventLoop, EventLoop};
use winit::keyboard::{Key, KeyCode, ModifiersState, NamedKey, PhysicalKey};
use winit::window::{CursorIcon, Fullscreen, ResizeDirection, Window, WindowId};

pub struct Options {
    /// Canonical path of the models folder.
    pub models_dir: PathBuf,
    /// Model to open first, relative to the models folder. The first model in
    /// the folder when absent (unless the workspace names one).
    pub model: Option<String>,
    /// Initial size of the window, in logical pixels.
    pub width: u32,
    pub height: u32,
    pub vsync: bool,
    /// Workspace to load at start.
    pub workspace: Option<String>,
    /// Take the keyboard focus when the window opens. Off for test windows,
    /// so they never pull focus from what the user is doing.
    pub focus: bool,
    /// Start character 0's body tracking from this video file (a stand-in
    /// for a webcam, for tests and demos).
    pub track_video: Option<PathBuf>,
    /// Start character 0's face tracking from this iFacialMocap recording.
    pub track_face: Option<PathBuf>,
    /// Continue from the hand-over file of the window this one replaces
    /// (the reload button, see [`crate::reload`]).
    pub resume: Option<PathBuf>,
    /// Start out of sight with an icon in the notification area (Windows;
    /// `--hidden`, what yugodo-mcp starts): the chat panel shows the
    /// picture, the tray menu or the panel's button brings the window back.
    /// Other platforms ignore it and show the window.
    pub hidden: bool,
}

/// The character a window starts with when none is named (the one the
/// installer ships).
const DEFAULT_MODEL: &str = "vroid-hairsample-female/HairSample_Female.vrm";
/// Two left presses this close together are a double click.
const DOUBLE_CLICK: Duration = Duration::from_millis(400);
const DOUBLE_CLICK_PIXELS: f64 = 6.0;
/// The frame rate in the title and the status is averaged over this long.
const STATS_WINDOW: Duration = Duration::from_millis(500);
/// Pixels of a touchpad scroll that count as one wheel notch.
const PIXELS_PER_NOTCH: f64 = 60.0;
/// Wheel steps closer together than this are one undo step.
const WHEEL_MERGE: Duration = Duration::from_millis(500);
/// Width of the band along the window's edges that resizes it, logical pixels.
const EDGE: f64 = 5.0;
/// Per-user preferences (interface language, recent workspace folders),
/// next to `workspaces`.
const PREFERENCES: &str = "preferences.json";
/// Written by the installer next to `preferences.json`: the language it
/// installed in (`zh-TW` or `en`), which the tutorial starts in.
const INSTALL_LANGUAGE: &str = "install-language.txt";
/// Recent workspace folders remembered.
const RECENT: usize = 12;
/// How often the suggestion rules look at the window (src/auto_ui.rs).
const AUTO_UI_EVERY: Duration = Duration::from_millis(250);
/// Characters stand this many times the tallest one's height apart ...
const CHARACTER_SPACING: f32 = 0.45;
/// ... and at least this far (metres).
const MIN_CHARACTER_SPACING: f32 = 0.7;
/// Transparent mode sizes its window in steps of this many pixels.
const FLOAT_STEP: f64 = 64.0;
/// Space a character takes on the ground when places are searched in a
/// scene (radius, metres).
const CHARACTER_RADIUS: f32 = 0.25;
/// Room left between two neighbours' reach (metres).
const CHARACTER_GAP: f32 = 0.12;
/// The layout follows a change of reach larger than this (metres), so the
/// idle sway does not move the characters.
const REACH_SLACK: f32 = 0.08;

/// What is drawn: the scene (when shown), then the visible characters in
/// row order.
/// Render debug views (crate::debug_view): what the ID views show at the
/// pixel read back under the mouse (part target bytes). `others`: the
/// crowd, traffic and pet models with their names.
fn debug_pick_label(
    props: &[PropShown],
    cast: &[Option<Cast>],
    others: &[(&str, &render::GpuModel)],
    view: u32,
    bytes: [u8; 4],
) -> String {
    if bytes[3] < 250 {
        return "—".to_string();
    }
    if view == crate::debug_view::MATERIAL_ID {
        return crate::debug_view::material_label(u32::from(bytes[0]), u32::from(bytes[1]));
    }
    let uid = u32::from(bytes[0]) | u32::from(bytes[1]) << 8 | u32::from(bytes[2]) << 16;
    let found = |model: &render::GpuModel| model.debug_draw(uid).map(|(i, name)| format!("draw {i} · {name}"));
    for p in props {
        if let Some(draw) = found(&p.gpu_model) {
            return format!("feature {} · prop {} · {} · {draw}", p.feature, p.prop, p.group);
        }
    }
    for (row, c) in cast.iter().enumerate() {
        if let Some(draw) = c.as_ref().and_then(|c| found(&c.shown.gpu_model)) {
            return format!("character/{row} · {draw}");
        }
    }
    for (name, model) in others {
        if let Some(draw) = found(model) {
            return format!("{name} · {draw}");
        }
    }
    format!("id {uid}")
}

fn visible_models<'a>(
    stage: Option<&'a Stage>,
    props: &'a [PropShown],
    settings: &Settings,
    cast: &'a [Option<Cast>],
    floating: bool,
    crowd: Option<&'a render::crowd::Crowd>,
) -> Vec<&'a render::GpuModel> {
    // Transparent mode: no scene.
    let scene = stage
        .filter(|_| settings.scene.visible && !floating)
        .map(|stage| stage.gpu_model.as_ref());
    // Props: those standing with a shown character (transparent mode keeps
    // them: a chair under the character belongs to it), and world props
    // outside transparent mode.
    let props = props
        .iter()
        .filter(move |p| match p.row {
            Some(row) => shows_row(settings, row, floating),
            None => !floating,
        })
        .map(|p| &p.gpu_model);
    scene
        .into_iter()
        .chain(props)
        .chain(
            cast.iter()
                .enumerate()
                .filter(|(i, _)| shows_row(settings, *i, floating))
                .filter_map(|(_, c)| c.as_ref().map(|c| c.shown.gpu_model.as_ref())),
        )
        // The stress-test crowd stands behind them (not in transparent mode).
        .chain(crowd.filter(|_| !floating).into_iter().flat_map(|crowd| crowd.models()))
        .collect()
}

/// Whether character row `index` is drawn: switched on, and in transparent
/// mode also one of the rows that mode shows.
fn shows_row(settings: &Settings, index: usize, floating: bool) -> bool {
    settings.characters.get(index).is_some_and(|c| c.visible)
        && (!floating || settings.transparent_rows.contains(&index))
}

/// Alt + left drag moving one character on the ground.
struct CharDrag {
    row: usize,
    /// The camera when the drag started: the view stays put while dragging.
    camera: Camera,
    /// Where the button went down (physical, in the window).
    from: PhysicalPosition<f64>,
    /// The character's place when the drag started (world) and its
    /// scene-relative height and facing, kept.
    start: Vec3,
    placement: settings::Placement,
}

/// Transparent mode: the window shows only the characters, sized around
/// them, on a transparent background.
struct Floating {
    /// The normal window, to come back to: size (logical), where the 3D
    /// area's centre was inside it (logical), maximised or not, the view.
    normal_size: LogicalSize<f64>,
    normal_centre: (f64, f64),
    was_maximized: bool,
    normal_view: View,
    panels: (bool, bool),
    /// Size of the characters on screen: logical pixels per metre.
    points_per_metre: f64,
    /// Middle-button drag moving the window.
    move_from: Option<FloatMove>,
    /// Where the characters' centre is on the desktop (physical): the
    /// window is sized around it. Moves only when the window is dragged.
    centre: (f64, f64),
    /// The whole picture around the characters (physical; 0 before the
    /// first frame). The window shows all of it, or, where it would reach
    /// past the desktop's edge, only the part on the desktop.
    full: (f64, f64),
    /// Where the window was last put and the part of the picture it shows.
    shown: Option<FloatRect>,
}

/// A middle-button drag of the transparent window, in desktop pixels
/// (physical): the window's place follows the cursor's move since the
/// press, so a window held back at the desktop's edge does not run away.
#[derive(Debug, Clone, Copy)]
struct FloatMove {
    /// The cursor on the desktop when the button went down.
    cursor: (f64, f64),
    /// The characters' centre then.
    centre: (f64, f64),
    /// The window's inner top-left then (injected positions are taken as
    /// inside the window where it was at the press).
    inner: (f64, f64),
}

/// Where the transparent window goes and what part of its picture it shows.
#[derive(Debug, Clone, Copy, PartialEq)]
struct FloatRect {
    /// The window's inner top-left on the desktop and its 3D area's size
    /// (physical).
    x: i32,
    y: i32,
    width: u32,
    height: u32,
    /// Where that area starts in the whole picture.
    at: [u32; 2],
}

/// The transparent window's picture around the characters in metres
/// (across, up), seen along the camera's `right` and `up`: their box with a
/// margin. The size is the box's largest seen from any side and any height
/// (across: its diagonal on the ground; up: the diagonal of that and its
/// height), so turning the view round them never changes the window's
/// size (it did every few degrees, and each change cost a frame and moved
/// the window under the cursor).
fn picture_metres(subject: &crate::camera::Subject, right: Vec3, up: Vec3) -> (f64, f64) {
    let (mut lo, mut hi) = (glam::Vec2::splat(f32::INFINITY), glam::Vec2::splat(f32::NEG_INFINITY));
    for i in 0..8 {
        let corner = Vec3::new(
            if i & 1 == 0 { subject.min.x } else { subject.max.x },
            if i & 2 == 0 { subject.min.y } else { subject.max.y },
            if i & 4 == 0 { subject.min.z } else { subject.max.z },
        );
        let p = glam::Vec2::new(corner.dot(right), corner.dot(up));
        lo = lo.min(p);
        hi = hi.max(p);
    }
    let size = subject.max - subject.min;
    let across = glam::Vec2::new(size.x, size.z).length();
    // Up likewise from any height of the view (looking down or up).
    let tall = glam::Vec2::new(size.y, across).length();
    let extent = glam::Vec2::new(across.max(hi.x - lo.x), tall.max(hi.y - lo.y)).max(glam::Vec2::splat(0.05));
    if !extent.is_finite() {
        return (1.0, 1.0);
    }
    let margin = extent.max_element() * 0.08 + 0.03;
    ((extent.x + 2.0 * margin) as f64, (extent.y + 2.0 * margin) as f64)
}

/// Most of the work area the transparent window's picture takes when it
/// starts.
const FLOAT_START_FILL: f64 = 0.9;
/// Points per metre when the normal window gives nothing usable.
const FLOAT_DEFAULT_PPM: f64 = 300.0;

/// How big (logical points per metre) and where (physical, desktop) the
/// characters start in transparent mode, from the normal window's `ppm` and
/// `centre`, checked: a size that is not a number or out of range falls back
/// to the default; a picture (`picture`, metres) bigger than
/// [`FLOAT_START_FILL`] of the work area is made smaller to fit; the centre
/// moves so the whole picture is in the work area (the middle of it when the
/// centre is not a number). Without a work area only the numbers are checked.
fn float_start(
    ppm: Option<f64>,
    centre: (f64, f64),
    picture: (f64, f64),
    scale: f64,
    work: Option<[i32; 4]>,
) -> (f64, (f64, f64)) {
    // Not a number or not positive: the default; out of the wheel's range:
    // into it (and then made to fit below).
    let mut ppm = ppm.filter(|v| v.is_finite() && *v > 0.0).map_or(FLOAT_DEFAULT_PPM, |v| v.clamp(30.0, 3000.0));
    let sane = centre.0.is_finite() && centre.1.is_finite();
    let scale = if scale.is_finite() && scale > 0.0 { scale } else { 1.0 };
    let Some([l, t, r, b]) = work else {
        return (ppm, if sane { centre } else { (0.0, 0.0) });
    };
    let (l, t, r, b) = (l as f64, t as f64, r as f64, b as f64);
    let (mw, mh) = (picture.0.max(0.05), picture.1.max(0.05));
    let largest = (FLOAT_START_FILL * (r - l) / scale / mw).min(FLOAT_START_FILL * (b - t) / scale / mh);
    if largest.is_finite() && ppm > largest {
        ppm = largest.max(30.0);
    }
    let (pw, ph) = (mw * ppm * scale, mh * ppm * scale);
    let keep = |c: f64, lo: f64, hi: f64, size: f64| {
        if size >= hi - lo { (lo + hi) / 2.0 } else { c.clamp(lo + size / 2.0, hi - size / 2.0) }
    };
    let c = if sane { centre } else { ((l + r) / 2.0, (t + b) / 2.0) };
    (ppm, (keep(c.0, l, r, pw), keep(c.1, t, b, ph)))
}

/// The work area (physical: left, top, right, bottom; without the taskbar)
/// of the monitor at `point`, or of the nearest one, or the primary one.
fn work_area_at(window: &Window, point: (f64, f64)) -> Option<[i32; 4]> {
    let monitors: Vec<_> = window.available_monitors().collect();
    let distance = |m: &winit::monitor::MonitorHandle| {
        let (p, s) = (m.position(), m.size());
        let dx = (p.x as f64 - point.0).max(point.0 - (p.x as f64 + s.width as f64)).max(0.0);
        let dy = (p.y as f64 - point.1).max(point.1 - (p.y as f64 + s.height as f64)).max(0.0);
        if dx.is_finite() && dy.is_finite() { dx * dx + dy * dy } else { f64::INFINITY }
    };
    let monitor = monitors
        .iter()
        .min_by(|a, b| distance(a).total_cmp(&distance(b)))
        .filter(|m| distance(m).is_finite())
        .cloned()
        .or_else(|| window.primary_monitor())?;
    let (p, s) = (monitor.position(), monitor.size());
    let bounds = [p.x, p.y, p.x + s.width as i32, p.y + s.height as i32];
    Some(monitor_work_area(&monitor).unwrap_or(bounds))
}

#[cfg(target_os = "windows")]
fn monitor_work_area(monitor: &winit::monitor::MonitorHandle) -> Option<[i32; 4]> {
    use windows_sys::Win32::Graphics::Gdi::{GetMonitorInfoW, MONITORINFO};
    use winit::platform::windows::MonitorHandleExtWindows;
    let mut info: MONITORINFO = unsafe { std::mem::zeroed() };
    info.cbSize = std::mem::size_of::<MONITORINFO>() as u32;
    // SAFETY: the handle is a monitor the system just listed; GetMonitorInfoW
    // writes into the MONITORINFO it is given, whose size is set.
    let ok = unsafe { GetMonitorInfoW(monitor.hmonitor() as _, &mut info) };
    let w = info.rcWork;
    (ok != 0 && w.right > w.left && w.bottom > w.top).then_some([w.left, w.top, w.right, w.bottom])
}

#[cfg(not(target_os = "windows"))]
fn monitor_work_area(_monitor: &winit::monitor::MonitorHandle) -> Option<[i32; 4]> {
    None
}

/// The transparent window around a picture `full` big centred on `centre`,
/// kept inside `desktop` (left, top, right, bottom; physical) to within one
/// size step ([`FLOAT_STEP`]): the parts past the desktop's edge are left
/// out, so the window never grows past the screens (drawing pixels nobody
/// sees was what made a large character slow) and the characters keep their
/// size and place.
fn float_rect(centre: (f64, f64), full: (f64, f64), desktop: Option<[i32; 4]>, extra: u32) -> FloatRect {
    const LEAST: f64 = 24.0;
    let left = (centre.0 - full.0 / 2.0).round();
    let top = (centre.1 - full.1 / 2.0).round();
    let (mut l, mut t, mut r, mut b) = (left, top, left + full.0.round(), top + full.1.round());
    if let Some([dl, dt, dr, db]) = desktop {
        // The menu or the panel on the right stays on the desktop too.
        let (dl, dt, dr, db) = (dl as f64, dt as f64, dr as f64 - extra as f64, db as f64);
        // Cut in whole steps (the window reaches less than one step past
        // the edge): cut to the pixel, a window moving along the edge
        // changed size with every pixel moved, which cost a frame's time
        // each.
        // The right edge is cut to the pixel while the menu or the panel is
        // open (it has to be on the desktop; nothing is dragged then).
        let cut = |over: f64| if over > 0.0 { (over / FLOAT_STEP).floor() * FLOAT_STEP } else { 0.0 };
        l += cut(dl - l);
        t += cut(dt - t);
        r -= if extra > 0 { (r - dr).max(0.0) } else { cut(r - dr) };
        b -= cut(b - db);
        // (Almost) nothing left on the desktop: a sliver at that edge.
        if r - l < LEAST {
            if l >= dr - LEAST {
                l = dr - LEAST;
            }
            r = l + LEAST;
        }
        if b - t < LEAST {
            if t >= db - LEAST {
                t = db - LEAST;
            }
            b = t + LEAST;
        }
    }
    FloatRect {
        x: l as i32,
        y: t as i32,
        width: (r - l).max(1.0) as u32,
        height: (b - t).max(1.0) as u32,
        at: [(l - left).max(0.0) as u32, (t - top).max(0.0) as u32],
    }
}

/// One group of a feature's prop on screen (see `src/feature.rs`).
/// The pet on screen: its behaviour, its model, the time its update took
/// (ms), and the room as it last looked (obstacles, cat bed), refreshed
/// twice a second.
struct PetShown {
    pet: crate::pet::Pet,
    gpu_model: render::GpuModel,
    ms: f64,
    clock: f32,
    rects: Vec<crate::roam::Rect>,
    bed: Option<Vec3>,
    /// Rugs and mats the cat's paws stand on (footprint, top height).
    floors: Vec<(crate::roam::Rect, f32)>,
}

struct PropShown {
    feature: String,
    prop: String,
    group: String,
    /// The prop's description and group it was built from, to tell when it
    /// must be rebuilt.
    built_from: String,
    gpu_model: render::GpuModel,
    /// Character row it stands with, if any.
    row: Option<usize>,
    /// Where it was put last frame, and the body turn it followed (radians).
    matrix: glam::Mat4,
    turn: f32,
    /// The model it was uploaded from and whether it is shaded PBR, for
    /// merging the still props (`Viewer::merge_still_props`).
    source: Option<std::sync::Arc<crate::model::Model>>,
    pbr: bool,
}

/// Texture streaming (crate::texture_stream): the GPU measures what size of
/// map the picture needs per generated material, the maps are made at that
/// size on a worker thread and the props using them rebuilt. Automatic a
/// moment after the camera and the props stop changing.
struct Streaming {
    auto: bool,
    budget_mb: u64,
    /// What the picture showed (camera, view size, props) and since when.
    key: String,
    since: Instant,
    /// Measured since `key` last changed (or tried, at `tried`).
    measured: bool,
    tried: Option<Instant>,
    /// Maps being made for these sizes.
    making: Option<std::thread::JoinHandle<()>>,
    pending: Vec<(crate::texgen::Material, u32)>,
    /// The last report (`GET /api/window/texture-stream`).
    last: Option<serde_json::Value>,
}

impl Default for Streaming {
    fn default() -> Streaming {
        Streaming {
            auto: true,
            budget_mb: crate::texture_stream::DEFAULT_BUDGET_MB,
            key: String::new(),
            since: Instant::now(),
            measured: false,
            tried: None,
            making: None,
            pending: Vec::new(),
            last: None,
        }
    }
}

/// The still props merged per feature (merge.rs `merge_still_groups`).
#[derive(Default)]
struct MergedProps {
    /// Per prop group (feature, prop, group): its matrix last frame and for
    /// how many frames in a row it has not moved.
    still: std::collections::HashMap<(String, String, String), (glam::Mat4, u32)>,
    /// Per feature: what its merged model was made from and the model.
    features: std::collections::HashMap<String, (u64, std::sync::Arc<render::GpuModel>)>,
    /// The merged models are in use (handed to the renderer).
    active: bool,
    /// Nothing left to do while the props stay as they are: the hash of the
    /// groups that can be merged (their models, places and hidden draws)
    /// when the last full pass changed nothing and no group was still
    /// counting frames; and those groups' models (by address).
    settled: Option<u64>,
    candidates: std::collections::HashSet<usize>,
}

/// Frames a prop group must stand still before it is merged (a group that
/// moves now and then is not merged again and again).
const STILL_FRAMES: u32 = 120;

/// The scene on screen.
struct Stage {
    /// File name relative to the scenes folder.
    name: String,
    gpu_model: Arc<render::GpuModel>,
    facts: scenery::SceneFacts,
    load_ms: f64,
    /// Where it was last put.
    placed: Option<glam::Mat4>,
    /// The last search for places (see [`Viewer::scene_spots`]).
    spots: Option<(SpotQuery, Vec<scene::placement::Spawn>)>,
}

/// What a search for places in a scene was made for: how many characters,
/// how tall, how far apart, the scene's scale, and where characters placed
/// by hand stand (all as bits, compared).
#[derive(Debug, Clone, PartialEq)]
struct SpotQuery {
    count: usize,
    height: u32,
    spacing: u32,
    scale: u32,
    avoid: Vec<[u32; 3]>,
}

impl Cast {
    /// Where it stands: its move, then its turn.
    fn place(&self) -> glam::Mat4 {
        if let Some((at, yaw)) = self.roam {
            return glam::Mat4::from_translation(at) * glam::Mat4::from_rotation_y(yaw);
        }
        self.home()
    }

    /// Its own place (where its seat is), also while it walks about.
    fn home(&self) -> glam::Mat4 {
        glam::Mat4::from_translation(self.offset) * glam::Mat4::from_rotation_y(self.yaw)
    }
}

/// One character on screen.
struct Cast {
    shown: ShownModel,
    /// Rig and expression map; none when the model cannot move.
    anim: Option<CharacterAnim>,
    /// Where it stands beside the others (world metres from its file
    /// position).
    offset: Vec3,
    /// Its turn about the vertical axis (radians).
    yaw: f32,
    /// Whether it has been put at `offset` yet.
    placed: bool,
    /// How it got its place: "hand", "row" (no scene), "hint", "search" or
    /// "outside" (nowhere to stand in the scene).
    spot: &'static str,
    /// How far its current pose reaches left and right of its centre
    /// (metres), and the reach the layout was made for.
    reach: (f32, f32),
    arranged: (f32, f32),
    /// Where it has walked to (src/roam.rs) and its facing, instead of
    /// `offset`/`yaw`, while it has a routine.
    roam: Option<(Vec3, f32)>,
}

#[derive(Debug, Default, Clone, serde::Serialize, serde::Deserialize)]
#[serde(default)]
struct Preferences {
    language: Option<String>,
    /// The language Yugodo was installed in (`zh-TW` or `en`): the
    /// tutorial starts in it; the interface still starts in English. Read
    /// from `install-language.txt` beside this file, which the installer
    /// writes; never saved here.
    #[serde(skip)]
    install_language: Option<String>,
    /// Workspace folders, most recent first.
    recent: Vec<String>,
    /// Auto UI: its switch, the suggestion cards the user closed and the
    /// setups that are finished (src/auto_ui.rs).
    auto_ui: crate::auto_ui::Memory,
}

/// Where preferences.json is: beside the workspaces folder, or the file
/// `YUGODO_PREFERENCES` names (a test window keeps its own, so it neither
/// reads nor changes what the user chose).
fn preferences_path(workspaces_dir: &Path) -> PathBuf {
    if let Some(path) = std::env::var_os("YUGODO_PREFERENCES").filter(|path| !path.is_empty()) {
        return PathBuf::from(path);
    }
    workspaces_dir
        .parent()
        .map_or_else(|| PathBuf::from(PREFERENCES), |dir| dir.join(PREFERENCES))
}

impl Preferences {
    fn load(path: &Path) -> Preferences {
        let mut prefs: Preferences = std::fs::read_to_string(path)
            .ok()
            .and_then(|text| serde_json::from_str(&text).ok())
            .unwrap_or_default();
        prefs.install_language = std::fs::read_to_string(path.with_file_name(INSTALL_LANGUAGE))
            .ok()
            .map(|text| text.trim().to_string())
            .filter(|code| !code.is_empty());
        prefs
    }

    fn save(&self, path: &Path) {
        let text = serde_json::to_string_pretty(self).unwrap_or_default() + "\n";
        if let Err(error) = std::fs::write(path, text) {
            eprintln!("warning: cannot write {}: {error}", path.display());
        }
    }
}

/// Open the window and run until it is closed.
pub fn run(options: Options) -> Res<()> {
    // The frame loop above normal priority: with every core busy (cargo
    // builds of other work) it otherwise waited for the scheduler and the
    // frame time doubled (cpu_ms 11 -> 20 at 99% CPU load).
    render::crowd::favour_this_thread();
    let event_loop = EventLoop::<()>::with_user_event()
        .build()
        .map_err(|e| format!("cannot start the window system: {e}"))?;
    // Waking the loop from the HTTP thread; the lock makes the proxy shareable
    // whatever the platform's proxy type allows.
    let proxy = Mutex::new(event_loop.create_proxy());
    let (link, end) = control::link(move || {
        if let Ok(proxy) = proxy.lock() {
            let _ = proxy.send_event(());
        }
    });
    let workspaces = settings::window_workspaces(&options.models_dir)?;
    let mut viewer = Viewer::new(options, link, end, workspaces);
    event_loop
        .run_app(&mut viewer)
        .map_err(|e| format!("the window loop stopped: {e}"))?;
    match viewer.fatal.take() {
        Some(error) => Err(error),
        None => Ok(()),
    }
}

#[derive(Default)]
struct Pointer {
    position: Option<PhysicalPosition<f64>>,
    /// Buttons held down after a press inside the viewport.
    left: bool,
    middle: bool,
    right: bool,
    last_left_press: Option<(Instant, PhysicalPosition<f64>)>,
}

impl Pointer {
    fn dragging(&self) -> bool {
        self.left || self.middle || self.right
    }
}

/// Where the time of one frame goes, summed over the current averaging window.
#[derive(Clone, Copy, Default)]
struct Spent {
    /// Getting the next surface texture; with vertical sync this is where
    /// some backends wait for the display.
    acquire: Duration,
    /// Building the UI, recording and submitting the frame.
    cpu: Duration,
    /// Of `cpu`, building the UI.
    ui: Duration,
    /// Handing the frame to the display; other backends wait here.
    present: Duration,
}

struct Stats {
    window_start: Instant,
    last_frame: Option<Instant>,
    longest: Duration,
    frames: u32,
    spent: Spent,
    fps: f64,
    frame_ms: f64,
    frame_max_ms: f64,
    acquire_ms: f64,
    cpu_ms: f64,
    ui_ms: f64,
    present_ms: f64,
    total: u64,
}

impl Stats {
    fn new() -> Stats {
        Stats {
            window_start: Instant::now(),
            last_frame: None,
            longest: Duration::ZERO,
            frames: 0,
            spent: Spent::default(),
            fps: 0.0,
            frame_ms: 0.0,
            frame_max_ms: 0.0,
            acquire_ms: 0.0,
            cpu_ms: 0.0,
            ui_ms: 0.0,
            present_ms: 0.0,
            total: 0,
        }
    }

    /// Count one shown frame. True when the averages were just refreshed.
    fn record(&mut self, frame: Spent) -> bool {
        let now = Instant::now();
        if let Some(last) = self.last_frame.replace(now) {
            self.longest = self.longest.max(now - last);
        }
        self.total += 1;
        self.frames += 1;
        self.spent.acquire += frame.acquire;
        self.spent.cpu += frame.cpu;
        self.spent.ui += frame.ui;
        self.spent.present += frame.present;
        let elapsed = self.window_start.elapsed();
        if elapsed < STATS_WINDOW {
            return false;
        }
        let frames = self.frames as f64;
        let average = |total: Duration| total.as_secs_f64() * 1000.0 / frames;
        self.fps = frames / elapsed.as_secs_f64();
        self.frame_ms = average(elapsed);
        self.frame_max_ms = self.longest.as_secs_f64() * 1000.0;
        self.acquire_ms = average(self.spent.acquire);
        self.cpu_ms = average(self.spent.cpu);
        self.ui_ms = average(self.spent.ui);
        self.present_ms = average(self.spent.present);
        self.window_start = now;
        self.frames = 0;
        self.spent = Spent::default();
        self.longest = Duration::ZERO;
        true
    }

    /// Forget the running average, after a pause in drawing.
    fn restart(&mut self) {
        self.window_start = Instant::now();
        self.last_frame = None;
        self.longest = Duration::ZERO;
        self.frames = 0;
        self.spent = Spent::default();
    }
}

/// egui's three parts: the context (UI state), the winit adapter (input,
/// cursor, clipboard) and the wgpu renderer.
struct Egui {
    ctx: egui::Context,
    state: egui_winit::State,
    renderer: egui_wgpu::Renderer,
}

/// One frame of UI, ready to paint.
struct UiFrame {
    jobs: Vec<egui::ClippedPrimitive>,
    textures: egui::TexturesDelta,
    screen: egui_wgpu::ScreenDescriptor,
}

/// Paints a [`UiFrame`] as the renderer's overlay.
struct EguiPaint<'a> {
    renderer: &'a mut egui_wgpu::Renderer,
    frame: &'a UiFrame,
}

impl Overlay for EguiPaint<'_> {
    fn prepare(
        &mut self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        encoder: &mut wgpu::CommandEncoder,
    ) -> (u32, u64) {
        for (id, deltas) in &self.frame.textures.set {
            for delta in deltas {
                self.renderer.update_texture(device, queue, *id, delta);
            }
        }
        // Only paint callbacks produce extra command buffers; this UI has none.
        let _ = self.renderer.update_buffers(
            device,
            queue,
            encoder,
            &self.frame.jobs,
            &self.frame.screen,
        );
        let triangles = self
            .frame
            .jobs
            .iter()
            .map(|job| match &job.primitive {
                egui::epaint::Primitive::Mesh(mesh) => mesh.indices.len() as u64 / 3,
                egui::epaint::Primitive::Callback(_) => 0,
            })
            .sum();
        (self.frame.jobs.len() as u32, triangles)
    }

    fn paint(&self, pass: &mut wgpu::RenderPass<'static>) {
        self.renderer
            .render(pass, &self.frame.jobs, &self.frame.screen);
    }
}

struct Viewer {
    options: Options,
    /// Live tracking threads (body and face cards).
    tracking: crate::tracking::Hub,
    /// The reload button: watches the source, rebuilds, hands over.
    reloader: crate::reload::Reloader,
    /// The build error last shown as a notice (shown once per error).
    reload_error: Option<String>,
    /// Tracking sources started and not stopped since (handed over on reload).
    running_tracking: Vec<crate::reload::Tracking>,
    /// Sources to start again on the first frame after a reload.
    resume_tracking: Vec<crate::reload::Tracking>,
    /// Handed to the HTTP thread once the GPU exists.
    link: Option<WindowLink>,
    end: WindowEnd,
    window: Option<Arc<Window>>,
    gpu: Option<SharedGpu>,
    presenter: Option<Presenter>,
    egui: Option<Egui>,
    adapter: String,
    backend: String,
    msaa_supported: Vec<u32>,
    /// The characters on screen, one entry per character row (none while a
    /// row has no model).
    cast: Vec<Option<Cast>>,
    /// Models that failed to load, so they are not tried again every frame.
    failed_models: HashSet<String>,
    /// What the camera frames, eased towards the characters' current poses.
    framing: Option<Subject>,
    /// The camera operator behind `framing`: holds the shot while the
    /// characters sway and follows only real moves (see `camera::Steady`).
    steady: Option<crate::camera::Steady>,
    view: View,
    /// Kept when the model or the view changes: it belongs to the scene.
    lighting: Lighting,
    /// Everything else the panel changes. Its camera and light fields are
    /// not used: `view` and `lighting` are the live values.
    settings: Settings,
    /// The settings as last recorded in the history.
    committed: Settings,
    /// The workspace as last loaded or saved: what "not saved" compares to.
    saved_state: Settings,
    history: History,
    /// What the next history entry is attributed to.
    change_source: &'static str,
    /// Wheel steps until then are merged into one undo step.
    wheel_until: Option<Instant>,
    /// Out of sight (started with `--hidden`, or closed while the tray icon
    /// is there): cloaked and off the taskbar, still drawing for the chat
    /// panel (src/tray.rs).
    hidden: bool,
    /// The notification area icon of a window started with `--hidden`.
    tray: Option<crate::tray::Tray>,
    clip: Option<CardClip>,
    shell: Shell,
    /// UI texture changes not yet sent to the GPU (a skipped frame keeps
    /// them for the next one).
    pending_textures: egui::TexturesDelta,
    /// Test input from the control interface, carried out frame by frame.
    input_queue: VecDeque<InputStep>,
    /// The AI whose command is being carried out (`X-Agent`).
    actor: Option<crate::agents::Author>,
    panel_gesture: bool,
    /// The AI whose injected input is being carried out: the undo steps it
    /// causes, and the cursor, are its.
    input_actor: Option<crate::agents::Author>,
    /// Test input may really move the transparent window (`window_moves`).
    inject_moves_window: bool,
    /// The last frames (`GET /api/window/frames`), and when the first and
    /// the latest one started.
    frame_trace: VecDeque<control::FrameRecord>,
    trace_start: Instant,
    trace_last: Option<Instant>,
    /// Transparent mode: the window's inner top-left when the current drag
    /// started (see `steady_position`).
    drag_origin: Option<(i32, i32)>,
    /// True while test input is being carried out: moving or resizing the
    /// window is then only recorded, never handed to the system.
    injecting: bool,
    window_drag: Option<String>,
    window_drags: u64,
    /// Remembers the interface language between runs.
    preferences: PathBuf,
    /// Settings and viewport of the frame on screen, so a capture can read
    /// that frame back instead of drawing it again.
    drawn: Option<(Settings, [u32; 4])>,
    /// Frames drawn in a row with the same settings and viewport as
    /// `drawn`, after the first. A change is on screen in full from the
    /// second frame on: the first one still has the pose from before it
    /// (the animation runs before the feature poses are handed out).
    settled: u32,
    /// Texture streaming of the generated material maps.
    streaming: Streaming,
    /// The workflow of the workspace, running on its own thread.
    flow: FlowHost,
    last_anim: Option<Instant>,
    anim_times: AnimTimes,
    /// Animation held (control interface), for still pictures.
    anim_held: bool,
    /// The rows standing side by side, as last arranged.
    layout: Vec<usize>,
    /// Transparent mode, when on.
    floating: Option<Floating>,
    /// A character being moved with Alt + left drag.
    char_drag: Option<CharDrag>,
    /// The window stays above the others.
    pinned: bool,
    /// Transparent mode: interface areas that take the mouse (logical).
    solid: Vec<egui::Rect>,
    /// The pointer position came from test input (not the real cursor),
    /// and when test input last ran.
    injected_pointer: bool,
    last_injected: Option<Instant>,
    /// Transparent mode: the window takes the mouse here (over a character
    /// or the interface); elsewhere clicks go to the window behind.
    hit: bool,
    /// A character's pose reaches further or less far than the layout
    /// allowed for: arrange again before the next frame.
    needs_arranging: bool,
    /// Where the scene goes, physical pixels: x, y, width, height.
    viewport: [u32; 4],
    workspaces_dir: PathBuf,
    /// Workspace folders for the left menu: shown name and full path.
    workspaces: Vec<(String, String)>,
    prefs: Preferences,
    workspace: Option<String>,
    models: Vec<String>,
    /// Scene files in the scenes folder.
    scenes: Vec<String>,
    /// The character list of the 選角色 card.
    model_entries: Vec<catalog::ModelEntry>,
    /// The scene on screen.
    stage: Option<Stage>,
    /// Props of the feature packs.
    props: Vec<PropShown>,
    /// The still props merged per feature (fewer draws).
    merged_props: MergedProps,
    /// Prop lamps left out last frame (beyond `render::MAX_LAMPS`).
    lamps_dropped: usize,
    /// Baked global illumination of the still props (src/gi_bake.rs).
    gi_bake: crate::gi_bake::GiBake,
    /// The live screen of a prop (a feature pack `screen` part).
    screen: crate::screen::Runtime,
    /// Characters walking about the room (feature `routines`), and seconds
    /// since its obstacle grid was looked at.
    roam: crate::roam::Roam,
    roam_clock: f32,
    /// The stress-test crowd behind the characters, with its model's name
    /// and the last time posing it took (ms).
    crowd: Option<(render::crowd::Crowd, String, f64)>,
    /// Street traffic outside the room, with the time its update takes (ms).
    traffic: Option<(render::traffic::Traffic, f64)>,
    /// The pet cat (`POST /api/window/pet`, src/pet.rs).
    pet: Option<PetShown>,
    /// A scene being loaded on a worker thread: its name, and where the
    /// result arrives (see [`render::scene_pbr`]).
    stage_loading: Option<(String, std::sync::mpsc::Receiver<Res<Stage>>)>,
    /// Camera of the frame on screen; mouse movement is measured against it.
    camera: Option<Camera>,
    report: DrawReport,
    pointer: Pointer,
    modifiers: ModifiersState,
    /// The window edge under the pointer, which a left press resizes.
    edge: Option<ResizeDirection>,
    stats: Stats,
    occluded: bool,
    skipped: Option<&'static str>,
    last_error: Option<String>,
    /// Set when the window could not be opened; `run` returns it.
    fatal: Option<String>,
    quit: bool,
    status_dirty: bool,
    started: Instant,
    /// Print every pointer event to stderr (`YUGODO_TRACE_INPUT=1`), for
    /// working out why the mouse behaves unexpectedly on some machine.
    trace_input: bool,
    /// Interface scale to simulate (`YUGODO_UI_SCALE=1` shows the UI as
    /// on a 100 % screen, with the 1x icons), whatever the screen's own.
    ui_scale: Option<f32>,
    /// Auto UI: the rules that pick the suggestion cards (src/auto_ui.rs),
    /// when they last looked at the window, and the list as last published
    /// (what the cards over the 3D view are drawn from).
    auto_ui: crate::auto_ui::Engine,
    auto_ui_checked: Option<Instant>,
    feature_tip_until: Option<Instant>,
    auto_ui_shown: crate::auto_ui::Snapshot,
}

impl Viewer {
    fn new(options: Options, link: WindowLink, end: WindowEnd, workspaces_dir: PathBuf) -> Viewer {
        let mut settings = Settings::default();
        settings.display.vsync = options.vsync;
        Viewer {
            link: Some(link),
            end,
            window: None,
            gpu: None,
            presenter: None,
            egui: None,
            adapter: String::new(),
            backend: String::new(),
            msaa_supported: vec![1],
            cast: Vec::new(),
            failed_models: HashSet::new(),
            framing: None,
            steady: None,
            view: View::studio(),
            lighting: Lighting::studio(),
            committed: settings.clone(),
            saved_state: settings.clone(),
            settings,
            history: History::default(),
            change_source: "panel",
            wheel_until: None,
            clip: None,
            shell: Shell::default(),
            pending_textures: egui::TexturesDelta::default(),
            input_queue: VecDeque::new(),
            actor: None,
            panel_gesture: false,
            input_actor: None,
            drawn: None,
            settled: 0,
            streaming: Streaming::default(),
            flow: FlowHost::new(),
            last_anim: None,
            anim_times: AnimTimes::default(),
            anim_held: false,
            layout: Vec::new(),
            floating: None,
            char_drag: None,
            pinned: false,
            solid: Vec::new(),
            injected_pointer: false,
            last_injected: None,
            hit: true,
            needs_arranging: false,
            injecting: false,
            inject_moves_window: false,
            frame_trace: VecDeque::new(),
            trace_start: Instant::now(),
            trace_last: None,
            drag_origin: None,
            window_drag: None,
            window_drags: 0,
            preferences: preferences_path(&workspaces_dir),
            viewport: [0; 4],
            workspaces: Vec::new(),
            prefs: Preferences::default(),
            workspaces_dir,
            workspace: None,
            models: server::scan_models(&options.models_dir),
            scenes: scenery::scan_scenes(&scenery::scenes_dir(&options.models_dir)),
            model_entries: catalog::entries(&options.models_dir, None),
            stage: None,
            props: Vec::new(),
            merged_props: MergedProps::default(),
            lamps_dropped: 0,
            gi_bake: Default::default(),
            screen: crate::screen::Runtime::default(),
            roam: Default::default(),
            roam_clock: 0.0,
            crowd: None,
            traffic: None,
            pet: None,
            stage_loading: None,
            camera: None,
            report: DrawReport::default(),
            pointer: Pointer::default(),
            modifiers: ModifiersState::empty(),
            edge: None,
            stats: Stats::new(),
            occluded: false,
            hidden: false,
            tray: None,
            skipped: None,
            last_error: None,
            fatal: None,
            quit: false,
            status_dirty: true,
            started: Instant::now(),
            trace_input: std::env::var_os("YUGODO_TRACE_INPUT").is_some_and(|v| v == "1"),
            ui_scale: std::env::var("YUGODO_UI_SCALE")
                .ok()
                .and_then(|v| v.parse::<f32>().ok())
                .filter(|v| v.is_finite() && (0.5..=4.0).contains(v)),
            auto_ui: crate::auto_ui::Engine::new(Default::default()),
            auto_ui_checked: None,
            feature_tip_until: None,
            auto_ui_shown: Default::default(),
            tracking: crate::tracking::Hub::new(),
            reloader: crate::reload::Reloader::new(),
            reload_error: None,
            running_tracking: Vec::new(),
            resume_tracking: Vec::new(),
            options,
        }
    }

    /// Create the window, the GPU, the UI, the HTTP thread and load the
    /// first model.
    fn open(&mut self, event_loop: &ActiveEventLoop) -> Res<()> {
        // Replacing a window (the reload button): its state and place.
        let resume = self.options.resume.take().and_then(|path| match crate::reload::Resume::read(&path) {
            Ok(resume) => Some(resume),
            Err(error) => {
                eprintln!("warning: reload: {error}");
                None
            }
        });
        // Hidden until the first frame is drawn, so no empty frame flashes up.
        // No system title bar: the UI draws its own.
        #[allow(unused_mut)]
        let mut attributes = Window::default_attributes()
            .with_title("Yugodo")
            .with_window_icon(app_icon())
            .with_decorations(false)
            .with_inner_size(LogicalSize::new(
                self.options.width as f64,
                self.options.height as f64,
            ))
            .with_min_inner_size(LogicalSize::new(560.0, 360.0))
            .with_active(self.options.focus)
            .with_visible(false);
        if let Some(resume) = &resume {
            if let Some([width, height]) = resume.size {
                attributes = attributes.with_inner_size(winit::dpi::PhysicalSize::new(width, height));
            }
            if let Some([x, y]) = resume.position {
                attributes = attributes.with_position(PhysicalPosition::new(x, y));
            }
            attributes = attributes.with_maximized(resume.maximized);
        }
        #[cfg(target_os = "windows")]
        {
            use winit::platform::windows::WindowAttributesExtWindows;
            // The drop shadow of an undecorated window makes Windows squeeze
            // the picture by one pixel row (measured: the 3D image came out
            // slightly blurred and no longer matched frame.png). Off unless
            // YUGODO_SHADOW=1.
            let shadow = std::env::var_os("YUGODO_SHADOW").is_some_and(|v| v == "1");
            attributes = attributes.with_undecorated_shadow(shadow);
            // with_window_icon only sets the small icon; the taskbar and
            // Alt+Tab use the big one.
            attributes = attributes.with_taskbar_icon(app_icon());
            // The picture reaches the screen through a composition swapchain
            // (see `Gpu::instance`). Without this the window also keeps the
            // system's own window surface, which is black and shows under
            // the picture's transparent pixels (transparent mode looked like
            // a black box). Only with the composition swapchain: a plain one
            // draws into that surface.
            let composition = std::env::var_os("YUGODO_TRANSPARENT").is_none_or(|v| v != "0");
            attributes = attributes.with_no_redirection_bitmap(composition);
        }
        let window = Arc::new(
            event_loop
                .create_window(attributes)
                .map_err(|e| format!("cannot create the window: {e}"))?,
        );
        #[cfg(target_os = "windows")]
        keep_alt_out_of_the_menu(&window);
        let (gpu, surface) = Gpu::for_window(window.clone())?;
        self.adapter = gpu.adapter.describe();
        self.backend = gpu.adapter.backend.clone();
        self.msaa_supported = gpu.msaa_supported.clone();
        eprintln!(
            "GPU: {} (MSAA {:?}, GPU timing {})",
            self.adapter,
            self.msaa_supported,
            if gpu.has_gpu_timer() { "on" } else { "not supported" }
        );
        let size = window.inner_size();
        let presenter = Presenter::new(&gpu, surface, size.width, size.height, self.options.vsync)?;

        let ctx = egui::Context::default();
        ui::setup(&ctx);
        let state = egui_winit::State::new(
            ctx.clone(),
            egui::ViewportId::ROOT,
            &*window,
            Some(window.scale_factor() as f32),
            window.theme(),
            Some(presenter.max_texture_side()),
        );
        let renderer = egui_wgpu::Renderer::new(
            presenter.device(),
            presenter.format(),
            egui_wgpu::RendererOptions::default(),
        );
        self.egui = Some(Egui {
            ctx,
            state,
            renderer,
        });

        let shared: SharedGpu = Arc::new(Mutex::new(gpu));
        let tray_link = self.link.clone();
        if let Some(link) = self.link.take() {
            let listener = match &resume {
                // The old window may still hold its port for a moment.
                Some(resume) => server::listen_waiting(resume.port, Duration::from_secs(5)),
                None => server::listen(),
            };
            match listener {
                Ok(listener) => {
                    let models_dir = self.options.models_dir.clone();
                    let gpu = shared.clone();
                    std::thread::Builder::new()
                        .name("http".to_string())
                        .spawn(move || server::run(listener, models_dir, Ok(gpu), Some(link)))
                        .map_err(|e| format!("cannot start the HTTP thread: {e}"))?;
                }
                Err(error) => {
                    // The window is still useful with the mouse and keyboard.
                    eprintln!("warning: {error}; the window runs without its control interface");
                    self.last_error = Some(error);
                }
            }
        }

        self.window = Some(window.clone());
        self.gpu = Some(shared);
        self.presenter = Some(presenter);

        // Start state: the workspace if one is named, then the model option,
        // then the first model in the folder.
        let mut start = Settings::default();
        start.display.vsync = self.options.vsync;
        self.prefs = Preferences::load(&self.preferences);
        self.auto_ui = crate::auto_ui::Engine::new(self.prefs.auto_ui.clone());
        let language = self
            .prefs
            .language
            .as_deref()
            .map(|code| Lang::from_code(code).code().to_string());
        self.refresh_workspaces();
        if let Some(resume) = &resume {
            start = resume.state.clone();
        } else if let Some(name) = self.options.workspace.clone().or_else(|| {
            (self.workspaces_dir != settings::workspaces_dir(&self.options.models_dir)
                && settings::is_workspace(&self.workspaces_dir.join("default")))
                .then(|| "default".to_string())
        }) {
            // A name in the workspaces folder, or a folder path.
            let folder = match settings::validate_workspace_name(&name) {
                Ok(()) => self.workspaces_dir.join(&name),
                Err(_) => PathBuf::from(&name),
            };
            match settings::load_workspace_folder(&folder) {
                Ok(loaded) => start = loaded,
                Err(error) => {
                    eprintln!("warning: workspace {name}: {error}");
                    self.last_error = Some(error);
                }
            }
        }
        if let Some(model) = self.options.model.clone()
            && resume.is_none()
        {
            start.characters[0].model = Some(model);
        }
        // The language belongs to the user, not to the workspace: the one
        // chosen before, or English (the default) when none was chosen,
        // whatever the workspace file says.
        start.language = language.unwrap_or_else(|| crate::i18n::Lang::En.code().to_string());
        if start.flow.is_none() {
            let base = start
                .workspace
                .as_deref()
                .map(PathBuf::from)
                .unwrap_or_else(|| self.workspaces_dir.clone());
            start.flow = Some(self.default_flow(&base));
        }
        if start.characters[0].model.is_none() {
            // The bundled sample character when it is there (the studio
            // stage's default), else the first model in the folder.
            start.characters[0].model = self
                .models
                .iter()
                .find(|m| m.eq_ignore_ascii_case(DEFAULT_MODEL))
                .or(self.models.first())
                .cloned();
        }
        if start.characters[0].model.is_none() {
            let error = "no .vrm files in the models folder".to_string();
            eprintln!("warning: {error}");
            self.last_error = Some(error);
        }
        self.restore(&start, false);
        self.saved_state = self.snapshot();
        self.committed = self.snapshot();
        let resume_transparent = resume.as_ref().is_some_and(|r| r.transparent);
        if let Some(resume) = resume {
            // Unsaved changes stay unsaved in the new window.
            let mut saved = resume.saved;
            saved.language = self.settings.language.clone();
            self.saved_state = saved;
            self.shell.left_open = resume.left_open;
            self.shell.right_open = resume.right_open;
            self.shell.right_width = resume.right_width;
            self.shell.overlay = resume.overlay.min(2);
            self.shell.open_card = resume.open_card.clone();
            self.shell.folded = resume.folded.iter().cloned().collect();
            if resume.pinned {
                self.set_pinned(true);
            }
            if resume.fullscreen {
                window.set_fullscreen(Some(Fullscreen::Borderless(None)));
            }
            // Started on the first frame, like the command line sources.
            self.resume_tracking = resume.tracking.clone();
            self.notice(self.strings().reload_done);
        }

        // Started for an AI: out of sight before it is first shown, with the
        // tray icon as the way back. Without the icon (it could not be
        // added) the window is shown as usual, so it is never unreachable.
        if self.options.hidden && cfg!(windows) {
            let chosen = self.prefs.language.clone().or_else(|| self.prefs.install_language.clone());
            let labels = crate::tray::Labels::new(crate::tray::chinese(chosen.as_deref()), &crate::build_info::Identity::this_build().label());
            self.tray = tray_link.and_then(|link| crate::tray::start(link, labels));
            self.hidden = self.tray.is_some() && crate::tray::cloak(&window, true);
            if !self.hidden {
                eprintln!("warning: --hidden: no tray icon or the window could not be cloaked; showing it");
                crate::tray::cloak(&window, false);
                self.tray = None;
            }
        }
        self.end.panels.lock().unwrap_or_else(|e| e.into_inner()).managed = self.hidden
            && std::env::var_os("YUGODO_PANEL_OWNED").is_some_and(|v| v == "1");
        // A hidden window gets no redraw requests on some platforms, so the
        // first frame is drawn here.
        self.frame();
        window.set_visible(true);
        if resume_transparent {
            self.enter_floating();
        }
        self.publish();
        window.request_redraw();
        Ok(())
    }

    // -- Settings, history, models -------------------------------------------

    /// Everything the panel shows, from the live state.
    fn snapshot(&self) -> Settings {
        let mut settings = self.settings.clone();
        // The mouse switch and the saved views stay; the view is the live one.
        settings.camera = settings.camera.with_view(&self.view);
        settings.light = LightSettings::from(&self.lighting);
        settings.workspace = self.workspace.clone();
        settings
    }

    /// Make the live state match `target`. A different model is loaded;
    /// `reset_view` then also puts the view back to the default, as choosing
    /// a model by hand always did (undo and workspaces keep their view).
    fn restore(&mut self, target: &Settings, reset_view: bool) {
        let vsync_before = self.settings.display.vsync;
        let language_before = self.settings.language.clone();
        self.view = target.camera.view();
        self.lighting = target.light.lighting();
        self.settings = target.clone();
        self.workspace = target.workspace.clone();
        if let Some(flow) = self.settings.flow.as_mut() {
            animate::fit_characters(flow, self.settings.characters.len());
        }
        self.sync_flow();
        if self.settings.language != language_before && self.window.is_some() {
            self.prefs.language = Some(self.settings.language.clone());
            self.prefs.save(&self.preferences);
        }
        if self.settings.display.vsync != vsync_before
            && let Some(presenter) = &mut self.presenter
        {
            presenter.set_vsync(self.settings.display.vsync);
            self.stats.restart();
        }
        self.cast_rows(reset_view);
        self.apply_hidden();
        self.set_stage();
        self.set_props();
        // Places can depend on the scene (its box, its move).
        self.arrange();
        self.status_dirty = true;
    }

    /// Make the characters on screen match the character rows: rows that
    /// kept their model keep it (also when rows above were removed, with
    /// its springs and pose), others are loaded. Then stand them side by
    /// side.
    fn cast_rows(&mut self, reset_view: bool) {
        let rows = self.settings.characters.len();
        let mut pool = std::mem::take(&mut self.cast);
        let mut cast: Vec<Option<Cast>> = Vec::with_capacity(rows);
        for index in 0..rows {
            let wanted = self.settings.characters[index].model.as_deref();
            let found = wanted.and_then(|name| {
                let same_row = pool
                    .get(index)
                    .and_then(Option::as_ref)
                    .is_some_and(|c| c.shown.name == name);
                let at = if same_row {
                    Some(index)
                } else {
                    pool.iter()
                        .position(|c| c.as_ref().is_some_and(|c| c.shown.name == name))
                };
                at.and_then(|at| pool[at].take())
            });
            cast.push(found);
        }
        self.cast = cast;
        let mut loaded = false;
        for index in 0..rows {
            if self.cast[index].is_some() {
                continue;
            }
            let Some(name) = self.settings.characters[index].model.clone() else {
                continue;
            };
            if self.failed_models.contains(&name) {
                continue;
            }
            match self.load_model(&name) {
                Ok(shown) => {
                    self.show(index, shown, reset_view && index == 0);
                    loaded = true;
                }
                Err(error) => {
                    eprintln!("warning: cannot show {name}: {error}");
                    self.last_error = Some(error);
                    self.failed_models.insert(name);
                }
            }
        }
        if self.cast.iter().all(Option::is_none) {
            self.camera = None;
        }
        if loaded || pool.iter().any(Option::is_some) {
            self.update_title();
        }
        self.arrange();
    }

    /// Stand the visible characters side by side along X, in row order
    /// from the left of the picture, centred on the origin and evenly
    /// spaced (wide enough for arms at the sides, not for a T-pose). One
    /// character stays where its file puts it.
    fn arrange(&mut self) {
        let placed: Vec<usize> = (0..self.cast.len())
            .filter(|&i| self.cast[i].is_some() && self.row_visible(i))
            .collect();
        let tallest = placed
            .iter()
            .filter_map(|&i| self.cast[i].as_ref())
            .map(|c| c.shown.gpu_model.subject.max.y - c.shown.gpu_model.subject.min.y)
            .fold(0.0f32, f32::max);
        let spacing = (tallest * CHARACTER_SPACING).max(MIN_CHARACTER_SPACING);
        // Centres from left to right: the usual spacing, or more when the
        // two neighbours' current poses reach further (arms out, a T-pose).
        let mut centres: Vec<f32> = Vec::with_capacity(placed.len());
        for pair in placed.windows(2) {
            let (Some(a), Some(b)) = (self.cast[pair[0]].as_ref(), self.cast[pair[1]].as_ref()) else {
                continue;
            };
            let last = centres.last().copied().unwrap_or(0.0);
            if centres.is_empty() {
                centres.push(0.0);
            }
            centres.push(last + spacing.max(a.reach.1 + b.reach.0 + CHARACTER_GAP));
        }
        if centres.is_empty() {
            centres.push(0.0);
        }
        let middle = (centres[0] + centres[centres.len() - 1]) * 0.5;
        // Characters placed by hand are not in the row; the others stand in
        // front of the scene (when there is one).
        let auto: Vec<usize> = placed
            .iter()
            .copied()
            .filter(|&i| self.settings.characters.get(i).is_some_and(|c| c.placement.is_none()))
            .collect();
        let count = auto.len();
        // In a scene: places found in it (scene::placement), side by side as
        // far apart as the widest neighbours need, left to right in row order.
        let widest = centres.windows(2).map(|w| w[1] - w[0]).fold(spacing, f32::max);
        // Characters placed by hand: the others keep clear of them.
        let avoid: Vec<Vec3> = placed
            .iter()
            .filter_map(|&i| self.settings.characters.get(i)?.placement)
            .map(|p| Vec3::new(p.x, p.height, p.z))
            .collect();
        let spots = self.scene_spots(count, tallest, widest, &avoid);
        let (frame, frame_yaw) = self.scene_frame();
        let held = self.anim_held;
        let dragging = self.char_drag.is_some();
        let mut jump = false;
        for &index in &placed {
            let placement = self.settings.characters.get(index).and_then(|c| c.placement);
            let Some(cast) = self.cast[index].as_mut() else { continue };
            let subject = &cast.shown.gpu_model.subject;
            let middle_x = (subject.min.x + subject.max.x) * 0.5;
            let at = auto.iter().position(|&i| i == index).unwrap_or(0);
            let ((offset, yaw), spot) = match (placement, &spots) {
                (Some(p), _) => (
                    (frame.transform_point3(Vec3::new(p.x, p.height, p.z)), frame_yaw + p.yaw.to_radians()),
                    "hand",
                ),
                (None, Some(spots)) if at < spots.len() => {
                    let (feet, kind) = spots[at];
                    ((frame.transform_point3(feet) - Vec3::new(middle_x, 0.0, 0.0), 0.0), kind)
                }
                // No scene: the row keeps a slot for every visible character,
                // also those placed by hand, so placing one by hand does not
                // move the others.
                (None, _) if placed.len() <= 1 => ((Vec3::ZERO, 0.0), "row"),
                (None, _) => {
                    let slot = placed.iter().position(|&i| i == index).unwrap_or(0);
                    let x = centres.get(slot).copied().unwrap_or(0.0) - middle;
                    ((Vec3::new(x - middle_x, 0.0, 0.0), 0.0), "row")
                }
            };
            let was = std::mem::replace(&mut cast.spot, spot);
            cast.arranged = cast.reach;
            if cast.placed && cast.offset == offset && cast.yaw == yaw {
                continue;
            }
            // Put somewhere else by a setting (to or from a place given by
            // hand; not dragged with the mouse, not the row closing up):
            // the camera goes with it at once instead of travelling there
            // for seconds, so the next frame and the next measurement show
            // the framing as it stays.
            if cast.placed && (spot == "hand" || was == "hand") && !dragging {
                jump = true;
            }
            cast.offset = offset;
            cast.yaw = yaw;
            cast.placed = true;
            // A moving character is posed at its new place before the frame
            // is drawn; the others are put there at rest.
            if (cast.anim.is_none() || held)
                && let Some(gpu) = &self.gpu
            {
                let place = cast.place();
                lock_gpu(gpu).place_at(&cast.shown.gpu_model, place);
            }
        }
        if placed != self.layout || jump {
            // A different set of characters, or one put somewhere else:
            // frame them at once.
            self.framing = None;
            self.layout = placed;
        }
    }

    /// Scene space to world for character places: the scene's move, turn
    /// and scale (no scene: none), and its turn alone (radians).
    fn scene_frame(&self) -> (glam::Mat4, f32) {
        if self.stage.is_none() {
            return (glam::Mat4::IDENTITY, 0.0);
        }
        let scene = &self.settings.scene;
        (scenery::placement(scene.position, scene.yaw, scene.scale), scene.yaw.to_radians())
    }

    /// Places for `count` characters without a place of their own, when a
    /// scene is shown: feet positions in scene file space, left to right,
    /// and how each was found. Searched with scene::placement (on a floor,
    /// clear of the scene's geometry, inside rooms) for characters `height`
    /// tall and `spacing` apart (world metres), and kept until one of those
    /// changes.
    fn scene_spots(&mut self, count: usize, height: f32, spacing: f32, avoid: &[Vec3]) -> Option<Vec<(Vec3, &'static str)>> {
        use scene::placement::{Capsule, SpawnKind, SpawnOptions};
        if count == 0 || !self.settings.scene.visible {
            return None;
        }
        let scale = self.settings.scene.scale.max(1e-3);
        let stage = self.stage.as_mut()?;
        // A character as tall as the tallest (at least 1 m), in the scene's
        // own units.
        // Rounded up to 5 cm, so idle motion changing the reach a little
        // does not search again (and move everyone a bit).
        let step = |v: f32| (v / 0.05).ceil() * 0.05;
        let (height, spacing) = (step(height.max(1.0)), step(spacing));
        let query = SpotQuery {
            count,
            height: height.to_bits(),
            spacing: spacing.to_bits(),
            scale: scale.to_bits(),
            avoid: avoid.iter().map(|v| v.to_array().map(f32::to_bits)).collect(),
        };
        if stage.spots.as_ref().is_none_or(|(asked, _)| *asked != query) {
            let started = Instant::now();
            let capsule = Capsule { height: height / scale, radius: CHARACTER_RADIUS / scale };
            let mut found = scenery::spots_avoiding(
                &stage.facts.ground.0,
                capsule,
                &SpawnOptions::default(),
                count,
                spacing / scale,
                avoid,
            );
            found.sort_by(|a, b| a.position.x.total_cmp(&b.position.x));
            eprintln!(
                "scene {}: places for {count} character(s) found in {:.1} ms ({})",
                stage.name,
                started.elapsed().as_secs_f64() * 1000.0,
                found.iter().map(|s| format!("{:?}", s.kind)).collect::<Vec<_>>().join(", ")
            );
            stage.spots = Some((query, found));
        }
        let (_, found) = stage.spots.as_ref()?;
        Some(
            found
                .iter()
                .map(|s| {
                    let kind = match s.kind {
                        SpawnKind::Hint(_) => "hint",
                        SpawnKind::Search => "search",
                        SpawnKind::Outside => "outside",
                    };
                    (s.position, kind)
                })
                .collect(),
        )
    }

    /// A character's current place as scene-relative values (what the
    /// position fields show).
    fn placement_of(&self, index: usize) -> Option<settings::Placement> {
        let cast = self.cast.get(index)?.as_ref()?;
        let (frame, frame_yaw) = self.scene_frame();
        let local = frame.inverse().transform_point3(cast.offset);
        let yaw = (cast.yaw - frame_yaw).to_degrees();
        let yaw = ((yaw + 180.0).rem_euclid(360.0)) - 180.0;
        Some(settings::Placement { x: local.x, z: local.z, height: local.y, yaw })
    }

    fn row_visible(&self, index: usize) -> bool {
        shows_row(&self.settings, index, self.floating.is_some())
    }

    /// The first character row's model, which names the window.
    fn shown(&self) -> Option<&ShownModel> {
        self.cast.first()?.as_ref().map(|cast| &cast.shown)
    }

    /// The visible characters' models, in row order.
    fn visible_models(&self) -> Vec<&render::GpuModel> {
        let mut models = visible_models(
            self.stage.as_ref(),
            &self.props,
            &self.settings,
            &self.cast,
            self.floating.is_some(),
            self.crowd.as_ref().map(|crowd| &crowd.0),
        );
        self.add_traffic(&mut models);
        models
    }

    /// The street traffic's models after the others (not in transparent mode).
    fn add_traffic<'a>(&'a self, models: &mut Vec<&'a render::GpuModel>) {
        if let Some((traffic, _)) = self.traffic.as_ref().filter(|_| self.floating.is_none()) {
            models.extend(traffic.models());
        }
        if let Some(pet) = self.pet.as_ref().filter(|_| self.floating.is_none()) {
            models.push(&pet.gpu_model);
        }
    }

    /// Build the props the feature packs ask for (keeping those that did not
    /// change). Their place is set every frame in [`Viewer::place_props`].
    fn set_props(&mut self) {
        let mut wanted = Vec::new();
        for (feature, _) in self.settings.active_features() {
            for prop in &feature.props {
                let described = serde_json::to_string(prop).unwrap_or_default();
                let row = prop.attach.row();
                // Bytes are built below only for groups that changed.
                for group in crate::feature::group_names(prop) {
                    wanted.push((feature.id.clone(), prop.id.clone(), group, described.clone(), prop.clone(), row));
                }
            }
        }
        let mut old = std::mem::take(&mut self.props);
        let Some(gpu) = self.gpu.clone() else { return };
        // A live screen: its texture first, at the size asked for, so the
        // screen parts built below show it.
        let screen = crate::screen::find(&self.settings.active_features()).map(|a| a.spec);
        if let Some(spec) = &screen {
            let (w, h) = spec.size();
            lock_gpu(&gpu).ensure_screen(w, h);
        }
        for (feature, prop, group, built_from, prop_spec, row) in wanted {
            let same = |p: &PropShown| {
                p.feature == feature && p.prop == prop && p.group == group && p.built_from == built_from
            };
            if let Some(i) = old.iter().position(same) {
                self.props.push(old.swap_remove(i));
                continue;
            }
            let name = format!("{feature}/{prop}/{group}");
            let bytes = crate::feature::group_bytes(&prop_spec, &group);
            // Physically based unless every part asks for `shading: "toon"`.
            let textured = crate::feature::group_pbr(&prop_spec, &group);
            let built = crate::feature::group_model(&bytes, &name).and_then(|mut model| -> Res<(render::GpuModel, crate::model::Model)> {
                // Parts sharing a material: one draw (same picture, far
                // fewer draw calls in the window and the prop screen).
                crate::merge::merge_static_draws(&mut model);
                let mut gpu = lock_gpu(&gpu);
                let mut gpu_model = gpu.upload_scene(&model)?;
                // `cast_shadow: false` parts stay out of the shadow map.
                gpu_model.set_shadowless(crate::feature::shadowless_draws(&model));
                // `camera: false` parts: out of the picture, still in the
                // shadow maps, the ray tracing and the reflection probe.
                gpu_model.set_offstage(crate::feature::offstage_draws(&model));
                // PBR shading (all props by default): lamps, sun, sky, GI,
                // reflections; `material` parts show their roughness and normal maps.
                if textured {
                    gpu.shade_prop_pbr(&gpu_model);
                }
                if let Some(spec) = &screen {
                    gpu.bind_screen_draws(&mut gpu_model, &model, spec.brightness);
                }
                Ok((gpu_model, model))
            });
            match built {
                Ok((gpu_model, model)) => self.props.push(PropShown {
                    feature,
                    prop,
                    group,
                    built_from,
                    gpu_model,
                    row,
                    matrix: glam::Mat4::from_cols_array(&[f32::NAN; 16]),
                    turn: 0.0,
                    source: Some(std::sync::Arc::new(model)),
                    pbr: textured,
                }),
                Err(error) => self.last_error = Some(format!("feature prop {name}: {error}")),
            }
        }
    }

    /// Every frame, after the props are placed: merge each feature's still
    /// prop groups into one model with a draw per material bucket (merge.rs
    /// `merge_still_groups`), drawn by the window in place of the groups'
    /// own draws (`render::Gpu::set_merged_props`). A feature is merged
    /// again only when its still groups change (a group built anew, moved,
    /// or still for [`STILL_FRAMES`] frames). Not in transparent mode;
    /// `YUGODO_NO_PROP_MERGE=1` (or `YUGODO_PROP_MERGE=0`) turns it off.
    fn merge_still_props(&mut self) {
        static OFF: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
        // On by default: the window's frame costs about 2.5 ms less CPU
        // (1,700 draw calls fewer in the G-buffer and the scene pass), and
        // the picture is the unmerged one at a fixed camera
        // (tests/prop_merge.rs).
        let off = *OFF.get_or_init(|| {
            std::env::var_os("YUGODO_PROP_MERGE").is_some_and(|v| v == "0") || std::env::var_os("YUGODO_NO_PROP_MERGE").is_some_and(|v| v == "1")
        });
        let Some(gpu) = self.gpu.clone() else { return };
        if off || self.floating.is_some() {
            if self.merged_props.active {
                for shown in &self.props {
                    shown.gpu_model.set_main_hidden(Vec::new());
                }
                self.merged_props.features.clear();
                self.merged_props.active = false;
                self.merged_props.settled = None;
                lock_gpu(&gpu).set_merged_props(Vec::new());
            }
            return;
        }
        // Most frames nothing that could be merged has changed: one cheap
        // hash says so (groups that follow something move every frame and
        // are left out of it).
        let quick = {
            use std::hash::{Hash, Hasher};
            let mut h = std::collections::hash_map::DefaultHasher::new();
            self.props.len().hash(&mut h);
            for shown in &self.props {
                let address = std::ptr::from_ref::<render::GpuModel>(&shown.gpu_model) as usize;
                address.hash(&mut h);
                shown.built_from.hash(&mut h);
                shown.row.hash(&mut h);
                if self.merged_props.candidates.contains(&address) {
                    shown.matrix.to_cols_array().iter().for_each(|v| v.to_bits().hash(&mut h));
                    shown.gpu_model.hidden_mask().hash(&mut h);
                }
            }
            h.finish()
        };
        if self.merged_props.active && self.merged_props.settled == Some(quick) {
            return;
        }
        self.merged_props.settled = None;
        let mut waiting = false;
        let mut candidates = std::collections::HashSet::new();
        // Which groups stand still (world-placed, no follow, not moving).
        let active = self.settings.active_features();
        let mut still_now: std::collections::HashMap<(String, String, String), (glam::Mat4, u32)> = std::collections::HashMap::new();
        let mut still_members: std::collections::BTreeMap<String, Vec<usize>> = std::collections::BTreeMap::new();
        for (i, shown) in self.props.iter().enumerate() {
            let key = (shown.feature.clone(), shown.prop.clone(), shown.group.clone());
            let follows = active
                .iter()
                .find(|(f, _)| f.id == shown.feature)
                .and_then(|(f, _)| f.props.iter().find(|p| p.id == shown.prop))
                .is_none_or(|p| p.follow.iter().any(|x| x.group == shown.group));
            let frames = match self.merged_props.still.get(&key) {
                Some((last, n)) if *last == shown.matrix => n.saturating_add(1),
                _ => 0,
            };
            still_now.insert(key, (shown.matrix, frames));
            let candidate = shown.row.is_none() && !follows && shown.source.is_some() && shown.matrix.is_finite();
            if candidate {
                candidates.insert(std::ptr::from_ref::<render::GpuModel>(&shown.gpu_model) as usize);
                waiting |= frames < STILL_FRAMES;
            }
            let still = candidate && frames >= STILL_FRAMES;
            still_members.entry(shown.feature.clone()).or_default();
            if still {
                still_members.get_mut(&shown.feature).expect("inserted").push(i);
            }
        }
        self.merged_props.still = still_now;
        // A feature that is gone takes its merged model with it: the list
        // on the GPU is sent again, or the removed props stay in the
        // picture (and keep the exposure metering on).
        let had = self.merged_props.features.len();
        self.merged_props.features.retain(|f, _| still_members.contains_key(f));
        let mut changed = self.merged_props.features.len() != had;
        for (feature, members) in &still_members {
            let signature = {
                use std::hash::{Hash, Hasher};
                let mut h = std::collections::hash_map::DefaultHasher::new();
                for &i in members {
                    let shown = &self.props[i];
                    (&shown.prop, &shown.group, &shown.built_from).hash(&mut h);
                    shown.matrix.to_cols_array().iter().for_each(|v| v.to_bits().hash(&mut h));
                    shown.gpu_model.hidden_mask().hash(&mut h);
                }
                h.finish()
            };
            if self.merged_props.features.get(feature).is_some_and(|(s, _)| *s == signature) {
                continue;
            }
            changed = true;
            // This feature's groups draw everything themselves again, then
            // give the merged model what it takes over.
            for shown in self.props.iter().filter(|p| &p.feature == feature) {
                shown.gpu_model.set_main_hidden(Vec::new());
            }
            self.merged_props.features.remove(feature);
            let groups: Vec<crate::merge::StillGroup<'_>> = members
                .iter()
                .filter_map(|&i| {
                    let shown = &self.props[i];
                    Some(crate::merge::StillGroup {
                        model: shown.source.as_deref()?,
                        matrix: shown.matrix,
                        pbr: shown.pbr,
                        skip: shown.gpu_model.hidden_mask(),
                    })
                })
                .collect();
            let Some((model, hidden)) = crate::merge::merge_still_groups(&groups) else {
                continue;
            };
            let uploaded = {
                let mut gpu = lock_gpu(&gpu);
                gpu.upload_merged(&model).map(|gpu_model| {
                    gpu.shade_prop_pbr(&gpu_model);
                    gpu_model
                })
            };
            match uploaded {
                Ok(gpu_model) => {
                    for (&i, mask) in members.iter().zip(hidden) {
                        self.props[i].gpu_model.set_main_hidden(mask);
                    }
                    self.merged_props.features.insert(feature.clone(), (signature, std::sync::Arc::new(gpu_model)));
                }
                Err(error) => self.last_error = Some(format!("merging the still props of {feature}: {error}")),
            }
        }
        if changed || !self.merged_props.active {
            let models: Vec<std::sync::Arc<render::GpuModel>> = self.merged_props.features.values().map(|(_, m)| m.clone()).collect();
            lock_gpu(&gpu).set_merged_props(models);
            self.merged_props.active = true;
        }
        // Nothing changed and nobody is counting frames: skip the next
        // frames until a candidate moves, hides a part or is built anew.
        // (The hash is taken again with this pass's candidates.)
        let same_candidates = candidates == self.merged_props.candidates;
        self.merged_props.candidates = candidates;
        if !changed && !waiting && same_candidates {
            self.merged_props.settled = Some(quick);
        }
    }

    /// Every frame, after the props are placed: their lamps (`light`), for
    /// the renderer (the strongest `render::MAX_LAMPS` are kept).
    fn place_lamps(&mut self) {
        let Some(gpu) = &self.gpu else { return };
        let active = self.settings.active_features();
        let floating = self.floating.is_some();
        let mut lamps = Vec::new();
        // Glow sprites (`halo`) go with the lamps (see render::lamp_fx).
        let mut halos = Vec::new();
        for shown in &self.props {
            let visible = match shown.row {
                Some(row) => shows_row(&self.settings, row, floating),
                None => !floating,
            };
            if !visible {
                continue;
            }
            let Some((feature, params)) = active.iter().find(|(f, _)| f.id == shown.feature) else { continue };
            let Some(prop) = feature.props.iter().find(|p| p.id == shown.prop) else { continue };
            lamps.extend(crate::feature::group_lamp_list(prop, &shown.group, params, shown.matrix));
            halos.extend(crate::feature::group_halos(prop, &shown.group, shown.matrix));
        }
        let mut gpu = lock_gpu(gpu);
        self.lamps_dropped = gpu.set_lamps(lamps);
        gpu.set_halos(halos);
    }

    /// Every frame, after the props and lamps are placed: the still props'
    /// baked global illumination, when the quality card asks for it
    /// (`gi_mode`, src/gi_bake.rs). Not with a scene file (it has its own
    /// bake) or in transparent mode.
    fn update_gi_bake(&mut self) {
        let Some(gpu) = self.gpu.clone() else { return };
        let floating = self.floating.is_some();
        let wanted = self.settings.post().gi_mode.baked() && !floating && self.stage.is_none();
        let settings = &self.settings;
        let active = settings.active_features();
        let props = &self.props;
        let towards = self.lighting.direction();
        let mut gpu = lock_gpu(&gpu);
        let sun_color = gpu.gi_sun_color();
        let gather = || {
            let mut groups = Vec::new();
            let mut lamps = Vec::new();
            for shown in props {
                let visible = match shown.row {
                    Some(row) => shows_row(settings, row, floating),
                    None => !floating,
                };
                if !visible {
                    continue;
                }
                let Some((feature, params)) = active.iter().find(|(f, _)| f.id == shown.feature) else { continue };
                let Some(prop) = feature.props.iter().find(|p| p.id == shown.prop) else { continue };
                lamps.extend(crate::feature::group_lamp_list(prop, &shown.group, params, shown.matrix));
                // Held in a hand or turning with a body (the swivel chair):
                // it moves, so it is lit like a character, not baked.
                let moves = matches!(prop.attach, crate::feature::Attach::Bone { .. }) || prop.follow.iter().any(|f| f.group == shown.group);
                if moves || !shown.matrix.is_finite() {
                    continue;
                }
                groups.push(crate::gi_bake::GiGroup {
                    name: format!("{}/{}/{}", shown.feature, shown.prop, shown.group),
                    built_from: &shown.built_from,
                    prop,
                    group: &shown.group,
                    matrix: shown.matrix,
                });
            }
            crate::gi_bake::GiInputs {
                groups,
                lamps,
                sun_towards: towards,
                sun_color,
                ambient: render::scene_pbr::SceneLook::default().ambient,
            }
        };
        // The baked AO field in every lighting mode (src/gi_bake.rs), on GPUs
        // without ray tracing: with it the occlusion is traced per pixel
        // (rt_gi.wgsl `cs_rtao`) and the field would go unused.
        let ao_wanted = !floating && self.stage.is_none() && !gpu.ray_query;
        self.gi_bake.set_ao_wanted(ao_wanted, &mut gpu);
        self.gi_bake.update(wanted, &self.options.models_dir, gather, &mut gpu);
        // The moving props (held, turning with a body) carry their own AO
        // field (src/gi_bake.rs `update_movers`); where each is this frame.
        let movers = || {
            let mut out = Vec::new();
            for shown in props {
                let Some((feature, _)) = active.iter().find(|(f, _)| f.id == shown.feature) else { continue };
                let Some(prop) = feature.props.iter().find(|p| p.id == shown.prop) else { continue };
                let moves = matches!(prop.attach, crate::feature::Attach::Bone { .. }) || prop.follow.iter().any(|f| f.group == shown.group);
                if moves && shown.matrix.is_finite() {
                    out.push(crate::gi_bake::GiGroup {
                        name: format!("{}/{}/{}", shown.feature, shown.prop, shown.group),
                        built_from: &shown.built_from,
                        prop,
                        group: &shown.group,
                        matrix: shown.matrix,
                    });
                }
            }
            out
        };
        self.gi_bake.update_movers(ao_wanted, movers, &mut gpu);
        let names: Vec<&str> = self.gi_bake.ao_mover_names().collect();
        if !names.is_empty() {
            let places: Vec<(String, glam::Mat4)> = props
                .iter()
                .filter_map(|s| {
                    let name = format!("{}/{}/{}", s.feature, s.prop, s.group);
                    names.contains(&name.as_str()).then_some((name, s.matrix))
                })
                .collect();
            gpu.set_ao_mover_places(&places);
        }
    }

    /// Every frame: walk the characters that have a routine (feature
    /// `routines`, src/roam.rs) and tell each one where it is and how to
    /// pose; the others stay where they were put.
    fn step_roam(&mut self, dt: f32) {
        let active = self.settings.active_features();
        let routines: Vec<crate::roam::Routine> =
            active.iter().flat_map(|(f, p)| f.routines.iter().map(move |r| r.resolve(p))).collect();
        if routines.is_empty() && self.roam.is_empty() {
            for c in self.cast.iter_mut().flatten() {
                c.roam = None;
                if let Some(anim) = &mut c.anim {
                    anim.roam = None;
                }
            }
            return;
        }
        let n = self.cast.len();
        let mut homes = vec![None; n];
        let mut heads = vec![None; n];
        let mut has_pose = vec![false; n];
        for (row, c) in self.cast.iter().enumerate() {
            let Some(c) = c else { continue };
            if !self.row_visible(row) {
                continue;
            }
            homes[row] = Some((glam::Vec2::new(c.offset.x, c.offset.z), c.yaw));
            heads[row] = c.anim.as_ref().and_then(|a| a.bone_position(rig::HumanoidBone::Head, &c.shown.gpu_model, c.place()));
            has_pose[row] = active.iter().any(|(f, _)| f.poses.iter().any(|p| p.row == row));
        }
        let main = homes.first().copied().flatten().map(|(feet, _)| {
            let head = heads[0].unwrap_or(glam::Vec3::new(feet.x, 1.4, feet.y));
            (feet, head)
        });
        // The room's obstacles twice a second (props near the floor; held
        // props and the roaming characters themselves left out).
        self.roam_clock += dt;
        if self.roam_clock > 0.5 || self.roam.grid().is_none() {
            self.roam_clock = 0.0;
            let mut rects = Vec::new();
            for shown in &self.props {
                if !shown.matrix.is_finite() {
                    continue;
                }
                let Some((feature, _)) = active.iter().find(|(f, _)| f.id == shown.feature) else { continue };
                let Some(prop) = feature.props.iter().find(|p| p.id == shown.prop) else { continue };
                if matches!(prop.attach, crate::feature::Attach::Bone { .. }) {
                    continue;
                }
                let parts: Vec<&crate::feature::Part> = prop.parts.iter().filter(|p| p.group == shown.group).collect();
                crate::roam::footprints(&parts, shown.matrix, &mut rects);
            }
            let area = routines.first().map_or(crate::roam::ROOM, |r| r.area);
            self.roam.set_obstacles(rects, main.map(|m| m.0), area);
        }
        self.roam.step(&crate::roam::Frame { dt, routines: &routines, homes: &homes, heads: &heads, main, has_pose: &has_pose });
        for (row, c) in self.cast.iter_mut().enumerate() {
            let Some(c) = c else { continue };
            let walker = self.roam.get(row);
            c.roam = walker.map(|m| {
                let (at, yaw) = m.place();
                (Vec3::new(at.x, c.offset.y, at.y), yaw)
            });
            if let Some(anim) = &mut c.anim {
                anim.roam = walker.map(|m| m.layer.clone());
            }
        }
    }

    /// Every frame: give the characters their feature poses and put the
    /// props where they belong (following bodies that turned).
    fn place_props(&mut self) {
        let active = self.settings.active_features();
        for (row, cast) in self.cast.iter_mut().enumerate() {
            let Some(anim) = cast.as_mut().and_then(|c| c.anim.as_mut()) else { continue };
            anim.pose_override = active.iter().find_map(|(f, params)| f.pose_for(row, params));
        }
        if self.props.is_empty() {
            return;
        }
        let Some(gpu) = &self.gpu else { return };
        let gpu = lock_gpu(gpu);
        let cast = &self.cast;
        let roam = &self.roam;
        let routine_of = |row: usize| active.iter().flat_map(|(f, _)| f.routines.iter()).find(|r| r.row == row);
        let turn_of = |f: &crate::feature::Follow| {
            let anim = cast.get(f.row)?.as_ref()?.anim.as_ref()?;
            match f.source {
                crate::feature::FollowSource::Body => anim.body_turn(),
                crate::feature::FollowSource::Sway => Some(anim.sway_turn()),
            }
        };
        for shown in &mut self.props {
            let Some((feature, params)) = active.iter().find(|(f, _)| f.id == shown.feature) else { continue };
            let Some(prop) = feature.props.iter().find(|p| p.id == shown.prop) else { continue };
            let row_place = match prop.attach {
                // A prop in a hand: the bone's frame (the hand's place last frame).
                crate::feature::Attach::Bone { row, bone } => cast.get(row).and_then(|c| {
                    let c = c.as_ref()?;
                    c.anim.as_ref()?.bone_frame(bone.0, &c.shown.gpu_model, c.place())
                }),
                // A roaming character's own props stay at its seat (src/roam.rs).
                _ => shown.row.and_then(|r| {
                    let c = cast.get(r)?.as_ref()?;
                    let anchored = roam.get(r).is_some() && routine_of(r).is_none_or(|rt| rt.anchor_props);
                    Some(if anchored { c.home() } else { c.place() })
                }),
            };
            let mut matrix = crate::feature::group_matrix(prop, &shown.group, params, row_place, turn_of);
            // Held in the hand of a roaming character away from its seat:
            // out of sight, unless the routine carries it along.
            if let crate::feature::Attach::Bone { row, .. } = prop.attach
                && roam.get(row).is_some_and(|m| m.layer.hide_held)
                && !routine_of(row).is_some_and(|rt| rt.carry.iter().any(|id| *id == shown.prop))
            {
                matrix = glam::Mat4::from_translation(Vec3::new(0.0, -1000.0, 0.0));
            }
            shown.turn = prop
                .follow
                .iter()
                .filter(|f| f.group == shown.group)
                .filter_map(|f| turn_of(f).map(|t| t * f.amount.get(params)))
                .sum();
            if matrix != shown.matrix {
                gpu.place_at(&shown.gpu_model, matrix);
                shown.matrix = matrix;
            }
        }
    }

    /// Everything the clipping measurements read, copied out in one go
    /// (src/motion_check.rs): each visible character's skeleton (a copy to
    /// pose off screen), where it stands and its motion right now, and the
    /// parts of the feature props near where it is, sits or stops. Cheap:
    /// the measuring itself runs on the thread that asked.
    fn motion_scene(&mut self) -> Res<Box<crate::motion_check::Scene>> {
        use crate::motion_check::{FeatureScene, PropScene, RowScene, Scene};
        if self.props.iter().any(|p| !p.matrix.is_finite()) {
            return Err("the props are being placed; ask again".to_string());
        }
        let snapshot = self.flow.latest();
        let clip_hips = self.flow.clip_hips;
        let active = self.settings.active_features();
        let mut rows = Vec::new();
        // World boxes a character can be in: around where it is, its seat
        // and each stop of its routine.
        let mut zones: Vec<(Vec3, Vec3)> = Vec::new();
        for (row, cast) in self.cast.iter().enumerate() {
            let Some(c) = cast.as_ref() else { continue };
            let Some(anim) = c.anim.as_ref() else { continue };
            if !self.row_visible(row) || anim.palette().is_empty() {
                continue;
            }
            let pose = snapshot.as_ref().and_then(|s| s.pose(row as u32));
            let motion = anim.motion_pose(pose.map(|(bones, _)| bones), pose.and_then(|(_, hips)| hips), clip_hips);
            let (home, place) = (c.home(), c.place());
            let mut spots = vec![home.w_axis.truncate(), place.w_axis.truncate()];
            for (f, values) in &active {
                for r in f.routines.iter().filter(|r| r.row == row) {
                    spots.extend(r.resolve(values).stops.iter().filter_map(|s| s.at).map(|at| Vec3::new(at.x, home.w_axis.y, at.y)));
                }
            }
            zones.extend(spots.into_iter().map(|at| (at - Vec3::new(1.4, 0.4, 1.4), at + Vec3::new(1.4, 2.4, 1.4))));
            rows.push(RowScene {
                row,
                model: c.shown.name.clone(),
                data: c.shown.data.clone(),
                layout: c.shown.gpu_model.palette_layout.clone(),
                root: c.shown.gpu_model.root_transform,
                home,
                place,
                palette: anim.palette().to_vec(),
                probe: anim.probe(),
                motion,
                layer: anim.roam.clone(),
            });
        }
        let near = |c: Vec3, r: f32| zones.iter().any(|(lo, hi)| (c.clamp(*lo, *hi) - c).length() <= r);
        let mut props = Vec::new();
        for shown in &self.props {
            let Some((feature, _)) = active.iter().find(|(f, _)| f.id == shown.feature) else { continue };
            let Some(prop) = feature.props.iter().find(|p| p.id == shown.prop) else { continue };
            // A prop that goes with a character moves with it: all its parts.
            let goes_along = prop.attach.row().is_some() || prop.follow.iter().any(|f| f.group == shown.group);
            let scale = shown.matrix.to_scale_rotation_translation().0.max_element();
            let parts: Vec<(usize, crate::feature::Part)> = prop
                .parts
                .iter()
                .enumerate()
                .filter(|(_, p)| p.group == shown.group && crate::clip_check::measured(p))
                .filter(|(_, p)| {
                    goes_along || {
                        let (place, radius) = crate::clip_check::part_place(p);
                        near((shown.matrix * place).transform_point3(Vec3::ZERO), radius * scale)
                    }
                })
                .map(|(i, p)| (i, p.clone()))
                .collect();
            if parts.is_empty() {
                continue;
            }
            props.push(PropScene {
                feature: shown.feature.clone(),
                prop: crate::feature::Prop {
                    id: prop.id.clone(),
                    attach: prop.attach,
                    offset: prop.offset.clone(),
                    yaw: prop.yaw.clone(),
                    scale: prop.scale.clone(),
                    parts: Vec::new(),
                    follow: prop.follow.clone(),
                    shading: prop.shading,
                },
                group: shown.group.clone(),
                parts,
                matrix: shown.matrix,
            });
        }
        let features = active
            .iter()
            .filter(|(f, _)| !f.poses.is_empty() || !f.routines.is_empty() || props.iter().any(|p| p.feature == f.id))
            .map(|(f, values)| {
                let card = self.settings.ai_cards.iter().find(|c| c.id == f.id);
                FeatureScene {
                    feature: crate::feature::Feature {
                        id: f.id.clone(),
                        title: String::new(),
                        request: String::new(),
                        icon: String::new(),
                        params: card.map_or_else(|| f.params.clone(), |c| c.params.clone()),
                        props: Vec::new(),
                        poses: f.poses.clone(),
                        routines: f.routines.clone(),
                    },
                    values: values.clone(),
                }
            })
            .collect();
        Ok(Box::new(Scene { rows, props, features, grid: self.roam.grid().cloned() }))
    }

    /// Everything the measurement table reads (src/measure.rs), copied out
    /// in one go: where the camera and the light are, each visible
    /// character's joints, each feature prop's groups (their meshes are
    /// shared, not copied) and the picture. Refused ("ask again") until the
    /// last change is on screen in full, unless `force`: then answered as
    /// it is and marked stale.
    fn measure_scene(&mut self, force: bool) -> Res<Box<crate::measure::Scene>> {
        use crate::measure::{Attach, Character, Joints, Part, Picture, Scene, Thing};
        use rig::HumanoidBone as B;
        let current = self.drawn.as_ref().is_some_and(|drawn| *drawn == (self.snapshot(), self.viewport));
        let ready = current && self.settled >= 1 && self.props.iter().all(|p| p.matrix.is_finite());
        if !ready && !force {
            return Err("the window is drawing the last change; ask again".to_string());
        }
        let camera = self.camera.as_ref().ok_or("the window has not drawn the 3D view yet")?;
        let mut characters = Vec::new();
        for (row, cast) in self.cast.iter().enumerate() {
            let Some(c) = cast.as_ref() else { continue };
            if !self.row_visible(row) {
                continue;
            }
            let place = c.place();
            let subject = &c.shown.gpu_model.subject;
            let height = (subject.max.y - subject.min.y).max(0.1);
            let at = |b: B| c.anim.as_ref().and_then(|a| a.bone_position(b, &c.shown.gpu_model, place));
            let pair = |l: B, r: B| [at(l), at(r)];
            let head = c.anim.as_ref().and_then(|a| a.bone_frame(B::Head, &c.shown.gpu_model, place));
            let axis = |v: glam::Vec4, or: Vec3| v.truncate().try_normalize().unwrap_or(or);
            characters.push(Character {
                row,
                title: c.shown.title.clone(),
                place,
                height,
                head_top: subject.head.map_or(height * 0.08, |h| (subject.max.y - h.y).clamp(height * 0.04, height * 0.2)),
                head_up: head.map_or(Vec3::Y, |m| axis(m.y_axis, Vec3::Y)),
                head_forward: head.map_or(place.z_axis.truncate(), |m| axis(m.z_axis, Vec3::Z)),
                joints: Joints {
                    hips: at(B::Hips),
                    chest: at(B::UpperChest).or_else(|| at(B::Chest)).or_else(|| at(B::Spine)),
                    neck: at(B::Neck),
                    head: at(B::Head),
                    upper_leg: pair(B::LeftUpperLeg, B::RightUpperLeg),
                    knee: pair(B::LeftLowerLeg, B::RightLowerLeg),
                    foot: pair(B::LeftFoot, B::RightFoot),
                    upper_arm: pair(B::LeftUpperArm, B::RightUpperArm),
                    elbow: pair(B::LeftLowerArm, B::RightLowerArm),
                    hand: pair(B::LeftHand, B::RightHand),
                },
            });
        }
        let active = self.settings.active_features();
        let mut things: Vec<Thing> = Vec::new();
        for shown in &self.props {
            let Some((feature, _)) = active.iter().find(|(f, _)| f.id == shown.feature) else { continue };
            let Some(prop) = feature.props.iter().find(|p| p.id == shown.prop) else { continue };
            let subject = &shown.gpu_model.subject;
            let part = Part { model: shown.source.clone(), matrix: shown.matrix, lo: subject.min, hi: subject.max };
            // Held by a character that walked away: far below the stage.
            let parked = !shown.matrix.is_finite() || shown.matrix.w_axis.y < -500.0;
            match things.iter_mut().find(|t| t.feature == shown.feature && t.prop == shown.prop) {
                Some(thing) => {
                    thing.parked &= parked;
                    thing.parts.push(part);
                }
                None => things.push(Thing {
                    feature: shown.feature.clone(),
                    prop: shown.prop.clone(),
                    attach: match prop.attach {
                        crate::feature::Attach::World => Attach::World,
                        crate::feature::Attach::Character { row } => Attach::Character(row),
                        crate::feature::Attach::Bone { row, bone } => Attach::Bone(row, bone.0.name().to_string()),
                    },
                    parts: vec![part],
                    parked,
                }),
            }
        }
        for thing in &mut things {
            thing.parts.retain(|p| p.matrix.is_finite() && p.matrix.w_axis.y >= -500.0);
        }
        let (picture, picture_error) = match self.capture() {
            Ok(frame) => (Some(Picture { width: frame.width, height: frame.height, rgb: frame.rgb }), None),
            Err(error) => (None, Some(error)),
        };
        Ok(Box::new(Scene {
            eye: camera.eye,
            view_proj: camera.view_proj,
            fov_y_deg: camera.fov_y.to_degrees(),
            light: Some(self.lighting.direction()),
            grade: Some(crate::tree::light_grade(&self.snapshot())),
            scenery: self.stage.as_ref().map(|s| s.name.clone()),
            characters,
            things,
            picture,
            picture_error,
            stale: !ready,
        }))
    }

    /// Write what the pose search found into the feature packs (poses, knob
    /// values and ranges, routine stops): one undo step.
    fn motion_edits(&mut self, edits: &[crate::motion_check::MotionEdit]) -> Res<String> {
        use crate::motion_check::MotionEdit;
        use crate::settings::{AiParam, ParamKind};
        let round = |v: f32| ((v as f64) * 10_000.0).round() / 10_000.0;
        let mut target = self.snapshot();
        // A knob lives in the pack and on its card: both get the change.
        let knob = |target: &mut Settings, feature: &str, key: &str, change: &dyn Fn(&mut AiParam)| {
            let in_pack = target.features.iter_mut().filter(|f| f.id == feature).flat_map(|f| f.params.iter_mut());
            let on_card = target.ai_cards.iter_mut().filter(|c| c.id == feature).flat_map(|c| c.params.iter_mut());
            for p in in_pack.chain(on_card).filter(|p| p.key == key) {
                change(p);
                p.normalise();
                p.default = Some(p.value.clone());
            }
        };
        for edit in edits {
            match edit {
                MotionEdit::Pose { feature, spec } => {
                    let f = target.features.iter_mut().find(|f| f.id == *feature).ok_or_else(|| format!("no feature with id {feature}"))?;
                    match f.poses.iter_mut().find(|p| p.row == spec.row) {
                        Some(pose) => *pose = (**spec).clone(),
                        None => return Err(format!("feature {feature} has no pose for row {}", spec.row)),
                    }
                }
                MotionEdit::Knob { feature, key, value } => {
                    // A value past the knob's range takes the range along.
                    knob(&mut target, feature, key, &|p| {
                        if let ParamKind::Float { min, max, .. } = &mut p.kind {
                            let (lo, hi) = crate::motion_check::range_with(*min as f32, *max as f32, *value);
                            (*min, *max) = (round(lo), round(hi));
                        }
                        p.value = serde_json::json!(round(*value));
                    });
                }
                MotionEdit::KnobRange { feature, key, min, max } => {
                    knob(&mut target, feature, key, &|p| match &mut p.kind {
                        ParamKind::Float { min: lo, max: hi, .. } => (*lo, *hi) = (round(*min), round(*max)),
                        ParamKind::Int { min: lo, max: hi } => (*lo, *hi) = (min.ceil() as i64, max.floor() as i64),
                        _ => {}
                    });
                }
                MotionEdit::Stop { feature, row, index, at, seat_dy } => {
                    let stop = target
                        .features
                        .iter_mut()
                        .filter(|f| f.id == *feature)
                        .flat_map(|f| f.routines.iter_mut())
                        .filter(|r| r.row == *row)
                        .find_map(|r| r.stops.get_mut(*index))
                        .ok_or_else(|| format!("feature {feature} has no stop {index} for row {row}"))?;
                    stop.at = Some([crate::feature::Num::Value(round(at[0]) as f32), crate::feature::Num::Value(round(at[1]) as f32)]);
                    if stop.kind == crate::roam::StopKind::Sit {
                        stop.seat_dy = crate::feature::Num::Value(round(*seat_dy) as f32);
                    }
                }
            }
        }
        for f in target.features.iter() {
            f.validate()?;
        }
        self.restore(&target, false);
        Ok(format!("{} change(s) written into the feature packs", edits.len()))
    }

    /// The feature packs as they are on screen, for the status.
    fn feature_status(&self) -> serde_json::Value {
        let round = |v: f32| (v * 1000.0).round() / 1000.0;
        let props: Vec<serde_json::Value> = self
            .props
            .iter()
            .map(|p| {
                let (_, rotation, position) = p.matrix.to_scale_rotation_translation();
                serde_json::json!({
                    "feature": p.feature, "prop": p.prop, "group": p.group, "row": p.row,
                    "position": position.to_array().map(round),
                    "yaw_deg": round(crate::feature::yaw_of(rotation).to_degrees()),
                    "follow_turn_deg": round(p.turn.to_degrees()),
                })
            })
            .collect();
        let poses: Vec<serde_json::Value> = self
            .cast
            .iter()
            .enumerate()
            .filter_map(|(row, c)| {
                let c = c.as_ref()?;
                let anim = c.anim.as_ref()?;
                let o = anim.pose_override.as_ref()?;
                let hips = anim.bone_position(rig::HumanoidBone::Hips, &c.shown.gpu_model, c.place());
                let knee = anim.bone_position(rig::HumanoidBone::LeftLowerLeg, &c.shown.gpu_model, c.place());
                Some(serde_json::json!({
                    "row": row,
                    "bones": o.bones.len(),
                    "turn_deg": round(o.turn.to_degrees()),
                    "body_turn_deg": anim.body_turn().map(|t| round(t.to_degrees())),
                    "hips": hips.map(|h| h.to_array().map(round)),
                    "left_knee": knee.map(|h| h.to_array().map(round)),
                    "left_hand": anim.bone_position(rig::HumanoidBone::LeftHand, &c.shown.gpu_model, c.place()).map(|h| h.to_array().map(round)),
                    "right_hand": anim.bone_position(rig::HumanoidBone::RightHand, &c.shown.gpu_model, c.place()).map(|h| h.to_array().map(round)),
                    "loop_weight": o.pose_loop.as_ref().map(|_| round(o.loop_weight)),
                }))
            })
            .collect();
        serde_json::json!({
            "features": self.settings.features.iter()
                .map(|f| serde_json::json!({"id": f.id, "title": f.title, "request": f.request}))
                .collect::<Vec<_>>(),
            "props": props,
            "poses": poses,
            "screen": self.screen_status(),
            "roam": self.roam.status(),
            // Baked global illumination of the still props (src/gi_bake.rs).
            "gi_bake": self.gi_bake.status(),
            "lamps": {
                "live": self.gpu.as_ref().map_or(0, |gpu| lock_gpu(gpu).prop_lamps().len()),
                "dropped": self.lamps_dropped,
                // Lamp shadows (lamps, cube / spot faces, faces redrawn last
                // frame) and glow sprites (render/lamp_fx.rs).
                "shadowed": self.gpu.as_ref().map_or(0, |gpu| lock_gpu(gpu).lamp_stats().shadowed),
                "shadow_faces": self.gpu.as_ref().map_or(0, |gpu| lock_gpu(gpu).lamp_stats().faces),
                "shadow_faces_drawn": self.gpu.as_ref().map_or(0, |gpu| lock_gpu(gpu).lamp_stats().faces_drawn),
                "halos": self.gpu.as_ref().map_or(0, |gpu| lock_gpu(gpu).lamp_stats().halos),
                "hazes": self.gpu.as_ref().map_or(0, |gpu| lock_gpu(gpu).lamp_stats().hazes),
            },
        })
    }

    /// The live prop screen for the status: size, rate and cost.
    fn screen_status(&self) -> serde_json::Value {
        let Some(active) = crate::screen::find(&self.settings.active_features()) else {
            return serde_json::Value::Null;
        };
        let (w, h) = active.spec.size();
        serde_json::json!({
            "feature": active.feature, "prop": active.prop,
            "size": [w, h], "fps": 1.0 / active.spec.interval(),
            "frames": self.screen.frames,
            "cpu_ms": (self.screen.cpu_ms * 1000.0).round() / 1000.0,
            "cpu_ms_last": (self.screen.cpu_ms_last * 1000.0).round() / 1000.0,
            "error": self.screen.error,
        })
    }

    /// The camera of the live prop screen when it is time for its next
    /// picture (with its MSAA samples and whether it shows the crowd), else
    /// `None`.
    fn screen_camera(&mut self) -> Option<(crate::camera::Camera, u32, bool)> {
        let active = crate::screen::find(&self.settings.active_features())?;
        let shown = self.props.iter().find(|p| p.feature == active.feature && p.prop == active.prop && p.group == active.group)?;
        if !shown.matrix.is_finite() || !self.screen.due(&active.spec) {
            return None;
        }
        let prop = shown.matrix;
        let cast = &self.cast;
        let row = |r: usize| {
            let c = cast.get(r)?.as_ref()?;
            let anim = c.anim.as_ref()?;
            let place = c.place();
            let head = anim
                .bone_position(rig::HumanoidBone::Head, &c.shown.gpu_model, place)
                .unwrap_or_else(|| place.transform_point3(glam::Vec3::Y * 1.4));
            let turn = anim.body_turn().unwrap_or(0.0);
            let forward = glam::Quat::from_rotation_y(turn) * place.transform_vector3(glam::Vec3::Z);
            let forward = glam::Vec3::new(forward.x, 0.0, forward.z).normalize_or(glam::Vec3::Z);
            Some(crate::screen::RowView { head, forward })
        };
        match crate::screen::camera(&active.spec, prop, row, self.screen.seconds()) {
            Ok(camera) => Some((camera, active.spec.samples, active.spec.crowd)),
            Err(error) => {
                self.screen.error = Some(error);
                None
            }
        }
    }

    /// Load the scene the settings ask for (when it changed) and put it
    /// where they say.
    fn set_stage(&mut self) {
        let wanted = self.settings.scene.file.clone();
        if wanted.is_none() {
            self.stage = None;
            self.stage_loading = None;
            return;
        }
        let current = self.stage.as_ref().map(|stage| stage.name.clone());
        let loading = self.stage_loading.as_ref().map(|(name, _)| name.clone());
        if wanted != current && wanted != loading {
            // The old scene goes at once; the new one appears when its
            // worker thread is done (the window keeps drawing meanwhile).
            self.stage = None;
            self.stage_loading = None;
            if let Some(name) = wanted
                && !self.failed_models.contains(&format!("scene:{name}"))
            {
                match self.load_scene(&name) {
                    Ok(arrives) => self.stage_loading = Some((name, arrives)),
                    Err(error) => self.scene_failed(&name, error),
                }
            }
        }
        let scene = &self.settings.scene;
        if let Some(pbr) = self.stage.as_ref().and_then(|stage| stage.gpu_model.pbr.as_ref()) {
            pbr.set_look(render::scene_pbr::SceneLook {
                exposure_ev: scene.exposure,
                sky: scene.sky,
                ambient: scene.ambient,
                cutaway: scene.cutaway,
            });
        }
        let placement = scenery::placement(scene.position, scene.yaw, scene.scale);
        if let (Some(stage), Some(gpu)) = (&mut self.stage, &self.gpu)
            && stage.placed != Some(placement)
        {
            lock_gpu(gpu).place_at(&stage.gpu_model, placement);
            stage.placed = Some(placement);
        }
    }

    /// Start loading a scene on a worker thread: reading, texture decoding
    /// and GPU upload all happen there ([`render::scene_pbr::SceneLoader`]).
    fn load_scene(&mut self, name: &str) -> Res<std::sync::mpsc::Receiver<Res<Stage>>> {
        let gpu = self.gpu.as_ref().ok_or("the GPU is not ready")?;
        let loader = lock_gpu(gpu).scene_loader();
        let dir = scenery::scenes_dir(&self.options.models_dir);
        let cache_dir = self.workspaces_dir.parent().map(|parent| parent.join("cache/bake"));
        let name = name.to_string();
        let (send, arrives) = std::sync::mpsc::channel();
        std::thread::Builder::new()
            .name("scene load".to_string())
            .spawn(move || {
                let started = Instant::now();
                let result = loader.load_with_cache(&dir, &name, cache_dir).map(|(model, facts)| {
                    let load_ms = started.elapsed().as_secs_f64() * 1000.0;
                    eprintln!(
                        "scene {} ({} triangles), ready in {load_ms:.0} ms (loaded in the background)",
                        facts.title, facts.triangles
                    );
                    for warning in facts.warnings.iter().chain(&model.warnings).take(5) {
                        eprintln!("note: {name}: {warning}");
                    }
                    Stage {
                        name,
                        gpu_model: Arc::new(model),
                        facts,
                        load_ms,
                        placed: None,
                        spots: None,
                    }
                });
                let _ = send.send(result);
            })
            .map_err(|e| format!("cannot start loading: {e}"))?;
        Ok(arrives)
    }

    /// Show a scene whose worker thread has finished (called every frame).
    fn poll_stage(&mut self) {
        let Some((name, arrives)) = &self.stage_loading else {
            return;
        };
        let result = match arrives.try_recv() {
            Ok(result) => result,
            Err(std::sync::mpsc::TryRecvError::Empty) => return,
            Err(std::sync::mpsc::TryRecvError::Disconnected) => Err("the loading thread stopped".to_string()),
        };
        let name = name.clone();
        self.stage_loading = None;
        match result {
            Ok(stage) => {
                self.stage = Some(stage);
                // Put it in place and give it the scene card's look.
                self.set_stage();
                // Characters' places depend on the scene (its box, its move).
                self.arrange();
                self.framing = None;
            }
            Err(error) => self.scene_failed(&name, error),
        }
        self.status_dirty = true;
    }

    fn scene_failed(&mut self, name: &str, error: String) {
        eprintln!("warning: cannot show scene {name}: {error}");
        self.last_error = Some(error);
        self.failed_models.insert(format!("scene:{name}"));
    }

    /// Copy a `.vrm` into the workspace (see [`catalog::import`]) and show
    /// it in character row `row` (a new row when `row` is the row count):
    /// one undo step.
    fn import_model(&mut self, path: &Path, row: usize) -> Res<String> {
        if row > self.settings.characters.len() || row >= 8 {
            return Err(format!("no character row {row}"));
        }
        let workspace = self.workspace.clone().map(PathBuf::from);
        let name = catalog::import(path, &self.options.models_dir, workspace.as_deref())?;
        self.refresh_models();
        self.commit(true);
        let mut target = self.snapshot();
        if row == target.characters.len() {
            target.characters.push(settings::Character::default());
        }
        target.characters[row].model = Some(name.clone());
        self.failed_models.remove(&name);
        self.restore(&target, row == 0);
        self.change_source = "ai";
        self.commit(true);
        Ok(format!("added {name} to character row {row}"))
    }

    /// The object list of character row `row` as JSON, or show / hide one
    /// object of it (one undo step).
    fn objects(&mut self, row: usize, change: Option<(String, bool)>) -> Res<String> {
        let outline = self
            .cast
            .get(row)
            .and_then(Option::as_ref)
            .map(|cast| cast.shown.outline.clone())
            .ok_or_else(|| format!("character row {row} shows no model"))?;
        let Some((key, shown)) = change else {
            let hidden = &self.settings.characters[row].hidden;
            let draws = outline.hidden_draws(hidden);
            let list: Vec<serde_json::Value> = outline
                .rows()
                .into_iter()
                .map(|(key, name, depth, part)| {
                    let effective = if part {
                        outline
                            .parts
                            .iter()
                            .position(|p| crate::model::Outline::part_key(p) == key)
                            .is_some_and(|i| draws[i])
                    } else {
                        key[1..].parse().is_ok_and(|n: usize| outline.node_hidden(n, hidden))
                    };
                    serde_json::json!({
                        "key": key,
                        "name": name,
                        "depth": depth,
                        "kind": if part { "part" } else { "object" },
                        "hidden": hidden.contains(&key),
                        "shown": !effective,
                    })
                })
                .collect();
            return serde_json::to_string(&list).map_err(|e| e.to_string());
        };
        if !outline.has_key(&key) {
            return Err(format!("character row {row} has no object {key}"));
        }
        self.commit(true);
        let mut target = self.snapshot();
        let hidden = &mut target.characters[row].hidden;
        if shown {
            hidden.remove(&key);
        } else {
            hidden.insert(key.clone());
        }
        self.restore(&target, false);
        self.change_source = "ai";
        self.commit(true);
        Ok(format!("{key} of character row {row} is {}", if shown { "shown" } else { "hidden" }))
    }

    /// Run the workspace's workflow; in transparent mode the shortcuts of
    /// the characters it hides are switched off (in the running copy only,
    /// so this is no undo step and no unsaved change).
    fn sync_flow(&mut self) {
        let base = self.flow_dir();
        let floating = self.floating.is_some();
        let running = self.settings.flow.as_ref().map(|flow| {
            if floating {
                animate::with_rows_shown(flow, |row| self.settings.transparent_rows.contains(&row))
            } else {
                flow.clone()
            }
        });
        self.flow.sync(running.as_ref(), &base);
    }

    /// Hide, in each character's GPU model, the draws its row hides.
    fn apply_hidden(&self) {
        for (index, cast) in self.cast.iter().enumerate() {
            let (Some(cast), Some(row)) = (cast, self.settings.characters.get(index)) else {
                continue;
            };
            cast.shown.gpu_model.set_hidden(cast.shown.outline.hidden_draws(&row.hidden));
        }
    }

    /// Scan the character list again (models folder and workspace).
    fn refresh_models(&mut self) {
        self.models = server::scan_models(&self.options.models_dir);
        let workspace = self.workspace.clone().map(PathBuf::from);
        self.model_entries = catalog::entries(&self.options.models_dir, workspace.as_deref());
    }

    /// Put a crowd of `count` copies of one model behind the characters
    /// (all walking, waving or dancing), or remove it with count 0.
    /// The pet cat on (built and uploaded once) or off.
    /// `POST /api/window/tracking/iphone/pair`: row `row`'s face card shows
    /// the iPhone pairing panel and connects with no phone IP (the handshake
    /// is broadcast; the first phone that answers is used). Opens the card
    /// so the QR code is on screen.
    fn pair_iphone(&mut self, row: usize, on: bool) -> Res<String> {
        let rows = self.settings.characters.len();
        if row >= rows {
            return Err(format!("row {row} does not exist ({rows} character rows)"));
        }
        if !on {
            self.track(crate::tracking::Request::StopFace { character: row });
            self.status_dirty = true;
            return Ok(format!("row {row}: face tracking stopped"));
        }
        self.shell.tracking.select_iphone_auto(row);
        self.track(crate::tracking::Request::StartFace {
            character: row,
            source: crate::tracking::FaceSource::Phone(None),
        });
        let key = format!("character/{row}");
        self.shell.right_open = true;
        self.shell.folded.remove(&key);
        self.shell.open_card = Some(format!("{key}/face"));
        self.status_dirty = true;
        Ok(format!("row {row}: iPhone face tracking is finding the phone"))
    }

    fn set_pet(&mut self, request: crate::control::PetRequest) -> Res<String> {
        self.pet = None;
        if !request.on {
            return Ok(serde_json::json!({ "ok": true, "on": false }).to_string());
        }
        let model = crate::pet::cat_model()?;
        let gpu = self.gpu.as_ref().ok_or("the GPU is not ready")?;
        let gpu_model = {
            let mut gpu = lock_gpu(gpu);
            let gpu_model = gpu.upload_scene(&model)?;
            gpu.shade_prop_pbr(&gpu_model);
            gpu_model
        };
        // It starts sitting beside the main character.
        let start = self
            .cast
            .first()
            .and_then(|c| c.as_ref())
            .map_or(glam::Vec2::new(0.8, 1.2), |c| glam::Vec2::new(c.offset.x + 0.7, c.offset.z + 0.5));
        let pet = crate::pet::Pet::new(request.seed, start, -0.6);
        let status = pet.status();
        self.pet = Some(PetShown { pet, gpu_model, ms: 0.0, clock: 0.0, rects: Vec::new(), bed: None, floors: Vec::new() });
        Ok(serde_json::json!({ "ok": true, "on": true, "kind": request.kind, "pet": status }).to_string())
    }

    /// Every frame: the pet walks the room (src/pet.rs) and is posed.
    fn step_pet(&mut self, dt: f32) {
        if self.pet.is_none() {
            return;
        }
        let started = Instant::now();
        // The room's obstacles and the cat bed (a prop whose name has
        // "bed" in a feature / prop named for a cat or pet), twice a second.
        let refresh = self.pet.as_mut().is_some_and(|p| {
            p.clock -= dt;
            p.clock <= 0.0
        });
        if refresh {
            let active = self.settings.active_features();
            let mut rects = Vec::new();
            let mut floors = Vec::new();
            let mut bed = None;
            for shown in &self.props {
                if !shown.matrix.is_finite() {
                    continue;
                }
                let Some((feature, _)) = active.iter().find(|(f, _)| f.id == shown.feature) else { continue };
                let Some(prop) = feature.props.iter().find(|p| p.id == shown.prop) else { continue };
                if matches!(prop.attach, crate::feature::Attach::Bone { .. }) {
                    continue;
                }
                let name = format!("{} {} {}", shown.feature, shown.prop, shown.group).to_ascii_lowercase();
                let named_bed = (name.contains("cat") || name.contains("pet")) && shown.prop.to_ascii_lowercase().contains("bed");
                if named_bed {
                    let at = shown.matrix.w_axis.truncate();
                    bed = Some(Vec3::new(at.x, 0.05, at.z));
                    continue;
                }
                let parts: Vec<&crate::feature::Part> = prop.parts.iter().filter(|p| p.group == shown.group).collect();
                crate::roam::footprints(&parts, shown.matrix, &mut rects);
                crate::pet::floor_patches(&parts, shown.matrix, &mut floors);
            }
            if let Some(p) = self.pet.as_mut() {
                p.clock = 0.5;
                p.rects = rects;
                p.floors = floors;
                p.bed = bed;
            }
        }
        let mut people = Vec::new();
        let mut main = None;
        for (row, c) in self.cast.iter().enumerate() {
            let Some(c) = c else { continue };
            if !self.row_visible(row) {
                continue;
            }
            let (at, yaw) = c.roam.unwrap_or((c.offset, c.yaw));
            let feet = glam::Vec2::new(at.x, at.z);
            if row == 0 {
                let head = c
                    .anim
                    .as_ref()
                    .and_then(|a| a.bone_position(rig::HumanoidBone::Head, &c.shown.gpu_model, c.place()))
                    .unwrap_or(Vec3::new(at.x, 1.4, at.z));
                main = Some((feet, head));
            }
            people.push((feet, yaw));
        }
        let camera = self.camera.as_ref().map(|c| glam::Vec2::new(c.eye.x, c.eye.z));
        let Some(p) = self.pet.as_mut() else { return };
        p.pet.step(&crate::pet::Input {
            dt,
            obstacles: &p.rects,
            people: &people,
            main,
            camera,
            bed: p.bed,
            floors: &p.floors,
            area: crate::roam::ROOM,
        });
        if let Some(gpu) = &self.gpu {
            lock_gpu(gpu).set_pose(&p.gpu_model, Some(p.pet.palette()), None);
            p.gpu_model.set_placement(p.pet.root_matrix());
        }
        p.ms = started.elapsed().as_secs_f64() * 1000.0;
    }

    fn set_traffic(&mut self, request: crate::control::TrafficRequest) -> Res<String> {
        self.traffic = None;
        if !request.on {
            return Ok(serde_json::json!({ "ok": true, "on": false }).to_string());
        }
        // Riders: the model asked for, else the crowd's, else character 1's.
        let name = request
            .model
            .clone()
            .or_else(|| self.crowd.as_ref().map(|crowd| crowd.1.clone()))
            .or_else(|| self.shown().map(|shown| shown.name.clone()))
            .filter(|_| request.riders);
        let workspace = self.workspace.clone().map(PathBuf::from);
        let rider = match name {
            Some(name) => match catalog::resolve(&self.options.models_dir, workspace.as_deref(), &name)
                .and_then(|path| crate::model::load_file(&path))
            {
                Ok(model) => Some((model, name)),
                Err(e) if request.model.is_some() => return Err(e),
                Err(e) => {
                    eprintln!("traffic: no rider model ({name}: {e})");
                    None
                }
            },
            None => None,
        };
        let gpu = self.gpu.as_ref().ok_or("the GPU is not ready")?;
        let traffic = render::traffic::Traffic::new(
            &mut lock_gpu(gpu),
            request.density,
            request.riders,
            rider.as_ref().map(|(model, name)| (model, name.clone())),
        )?;
        let status = traffic.status(self.started.elapsed().as_secs_f64());
        self.traffic = Some((traffic, 0.0));
        Ok(serde_json::json!({ "ok": true, "on": true, "traffic": status }).to_string())
    }

    fn set_crowd(&mut self, request: crate::control::CrowdRequest) -> Res<String> {
        use render::crowd::Share;
        self.crowd = None;
        if request.count == 0 {
            return Ok(serde_json::json!({ "ok": true, "count": 0 }).to_string());
        }
        // Which models: models=auto (every bundled one, not models/private/;
        // mascots as two people), a models= list, else model= (or the
        // shown character) alone.
        let list: Vec<(String, Share)> = if request.auto_models {
            server::scan_models(&self.options.models_dir)
                .into_iter()
                .filter(|n| !n.starts_with(&format!("{}/", catalog::PRIVATE_FOLDER)))
                .map(|n| {
                    let lower = n.to_ascii_lowercase();
                    let share = if lower.contains("banana") || lower.contains("mascot") {
                        Share::Exactly(2)
                    } else {
                        Share::Weight(1.0)
                    };
                    (n, share)
                })
                .collect()
        } else if !request.models.is_empty() {
            request.models.clone()
        } else {
            let name = request
                .model
                .clone()
                .or_else(|| self.shown().map(|shown| shown.name.clone()))
                .ok_or("no model: give model= or show a character first")?;
            vec![(name, Share::Weight(1.0))]
        };
        if list.is_empty() {
            return Err("no models found for the crowd".into());
        }
        let workspace = self.workspace.clone().map(PathBuf::from);
        let started = Instant::now();
        let mut loaded = Vec::with_capacity(list.len());
        for (name, share) in &list {
            let model = catalog::resolve(&self.options.models_dir, workspace.as_deref(), name)
                .and_then(|path| crate::model::load_file(&path))
                .and_then(|model| {
                    // A crowd member needs a humanoid skeleton and a skin.
                    let rig = rig::Rig::from_glb(&model.data)?;
                    if rig.bone_map().get(rig::HumanoidBone::Hips).is_none() || model.palette.is_empty() {
                        return Err(format!("{name}: not a humanoid VRM"));
                    }
                    Ok(model)
                });
            match model {
                Ok(model) => loaded.push((model, name.clone(), *share)),
                // models=all: a file that does not work is left out.
                Err(e) if request.auto_models => eprintln!("crowd: skipping {name}: {e}"),
                Err(e) => return Err(e),
            }
        }
        if loaded.is_empty() {
            return Err("none of the crowd's models could be loaded".into());
        }
        let models: Vec<(&crate::model::Model, String, Share)> =
            loaded.iter().map(|(m, n, s)| (m, n.clone(), *s)).collect();
        let gpu = self.gpu.as_ref().ok_or("the GPU is not ready")?;
        // Leave a core for the window and the workflow.
        let threads = std::thread::available_parallelism().map_or(4, |n| n.get().saturating_sub(1).max(1));
        // About 0.8 square metres each, twice as wide as deep, starting
        // `near` metres behind the characters (default 1.5). layout=city:
        // the street outside the back windows.
        let area = request.count as f32 * 0.8;
        let depth = (area / 2.0).sqrt();
        // In the shader style's character mask or (default) background.
        lock_gpu(gpu).crowd_in_style = request.style;
        let crowd = render::crowd::Crowd::mixed(
            &mut lock_gpu(gpu),
            &models,
            request.count,
            threads,
            request.springs,
            request.city,
            (request.near, depth * 2.0, depth),
        )?;
        let load_ms = started.elapsed().as_secs_f64() * 1000.0;
        let mix: Vec<serde_json::Value> = crowd
            .batches()
            .map(|b| serde_json::json!({ "model": b.label, "count": b.len_batch() }))
            .collect();
        let name = crowd.label.clone();
        eprintln!("crowd: {} people of {} models in {load_ms:.0} ms ({threads} threads)", request.count, mix.len());
        self.crowd = Some((crowd, name.clone(), 0.0));
        Ok(serde_json::json!({
            "ok": true,
            "count": request.count,
            "model": name,
            "models": mix,
            "springs": request.springs,
            "near": request.near,
            "layout": if request.city { "city" } else { "grid" },
            "style": request.style,
            "threads": threads,
            "load_ms": load_ms,
        })
        .to_string())
    }

    fn load_model(&mut self, name: &str) -> Res<ShownModel> {
        let gpu = self.gpu.as_ref().ok_or("the GPU is not ready")?;
        let workspace = self.workspace.clone().map(PathBuf::from);
        let path = catalog::resolve(&self.options.models_dir, workspace.as_deref(), name)?;
        let shown = server::load_shown(gpu, name, &path)?;
        eprintln!(
            "showing {} (VRM {}), ready in {:.0} ms",
            shown.title, shown.vrm_version, shown.load_ms
        );
        Ok(shown)
    }

    /// Put a loaded model in character row `index`.
    fn show(&mut self, index: usize, shown: ShownModel, reset_view: bool) {
        if index >= self.settings.characters.len() {
            return;
        }
        self.settings.characters[index].model = Some(shown.name.clone());
        if self.cast.len() <= index {
            self.cast.resize_with(index + 1, || None);
        }
        let anim = match CharacterAnim::new(&shown.data) {
            Ok(anim) => {
                for warning in anim.warnings.iter().take(5) {
                    eprintln!("note: {}: {warning}", shown.name);
                }
                Some(anim)
            }
            Err(error) => {
                eprintln!("warning: {} cannot move: {error}", shown.name);
                None
            }
        };
        self.last_anim = None;
        self.cast[index] = Some(Cast {
            shown,
            anim,
            offset: Vec3::ZERO,
            yaw: 0.0,
            placed: false,
            spot: "row",
            reach: (0.0, 0.0),
            arranged: (0.0, 0.0),
            roam: None,
        });
        if reset_view {
            self.view = View::studio();
        }
        self.camera = None;
        self.framing = None;
        self.last_error = None;
        self.status_dirty = true;
        self.update_title();
    }

    /// Whether a change in progress should wait before it becomes an undo
    /// step: a drag in the 3D view or on a widget, a burst of wheel steps,
    /// or typing in a text field.
    fn gesture_open(&self) -> bool {
        let wheel = self.wheel_until.is_some_and(|until| Instant::now() < until);
        let ui = self.egui.as_ref().is_some_and(|egui| {
            egui.ctx.egui_is_using_pointer() || egui.ctx.text_edit_focused()
        });
        self.pointer.dragging() || wheel || ui || self.char_drag.is_some()
    }

    /// Record what changed since the last step, unless a gesture is still
    /// going on.
    fn commit(&mut self, force: bool) {
        if !force && self.gesture_open() {
            return;
        }
        let now = self.snapshot();
        let author = match self.change_source {
            "ai" => self.actor.clone(),
            "panel" | "mouse" | "keyboard" => self.input_actor.clone(),
            _ => None,
        };
        if self.history.record_by(self.change_source, author.clone(), &self.committed, &now) {
            self.status_dirty = true;
            if !self.panel_gesture && (self.change_source == "ai" || author.is_some() || self.injecting) {
                crate::agents::lock(&self.end.agents).operated(author.as_ref());
            }
            if let (Some(author), Some((entry, _))) = (&author, self.history.list().last()) {
                crate::agents::lock(&self.end.agents).note_action(&author.id, &entry.label, Some(&entry.changes), Instant::now());
            }
        }
        self.committed = now;
        self.change_source = "panel";
        if self.input_queue.is_empty() {
            self.input_actor = None;
        }
    }

    fn undo(&mut self) -> Res<String> {
        self.commit(true);
        let entry = self.history.undo().ok_or("nothing to undo")?.clone();
        self.restore(&entry.before, false);
        self.committed = self.snapshot();
        Ok(format!("undid: {}", entry.label))
    }

    fn redo(&mut self) -> Res<String> {
        self.commit(true);
        let entry = self.history.redo().ok_or("nothing to redo")?.clone();
        self.restore(&entry.after, false);
        self.committed = self.snapshot();
        Ok(format!("redid: {}", entry.label))
    }

    /// Step through the models folder in name order, wrapping around.
    fn step_model(&mut self, step: isize) {
        let names = server::scan_models(&self.options.models_dir);
        self.models = names.clone();
        if names.is_empty() {
            return;
        }
        let current = self
            .shown()
            .and_then(|shown| names.iter().position(|name| *name == shown.name));
        let next = match current {
            Some(index) => (index as isize + step).rem_euclid(names.len() as isize) as usize,
            None => 0,
        };
        if Some(next) == current {
            return;
        }
        let mut target = self.snapshot();
        target.characters[0].model = Some(names[next].clone());
        self.failed_models.clear();
        self.restore(&target, true);
    }

    fn lang(&self) -> Lang {
        Lang::from_code(&self.settings.language)
    }

    /// The language the installer recorded, when it did.
    fn install_lang(&self) -> Option<Lang> {
        self.prefs
            .install_language
            .as_deref()
            .and_then(crate::tutorial::parse_install_lang)
    }

    fn strings(&self) -> &'static Strings {
        self.lang().strings()
    }

    /// The workflow every workspace starts with (see [`animate::default_flow`]).
    /// The clip path is written relative to `base`, the workspace folder.
    fn default_flow(&self, base: &Path) -> serde_json::Value {
        let clip = animate::bundled_idle_clip(&self.options.models_dir)
            .map(|clip| animate::relative_path(base, &clip));
        animate::default_flow(clip.as_deref())
    }

    /// Relative paths in the workflow start at the workspace folder.
    fn flow_dir(&self) -> PathBuf {
        self.workspace
            .as_deref()
            .map(PathBuf::from)
            .unwrap_or_else(|| self.workspaces_dir.clone())
    }

    /// Move the character: read the workflow's latest output, pose the rig,
    /// apply the expressions, send both to the GPU.
    fn animate(&mut self) {
        let now = Instant::now();
        let dt = self
            .last_anim
            .replace(now)
            .map_or(0.0, |last| (now - last).as_secs_f64());
        if self.needs_arranging {
            self.needs_arranging = false;
            self.arrange();
        }
        if !self.anim_held {
            self.step_roam(dt as f32);
            self.step_pet(dt as f32);
        }
        crate::perf::mark("animate: roam, pet");
        let snapshot = self.flow.latest();
        let Some(gpu) = &self.gpu else { return };
        let gpu = lock_gpu(gpu);
        // Traffic first: its seats are where this frame's riders sit.
        if let Some((traffic, ms)) = self.traffic.as_mut().filter(|_| !self.anim_held) {
            let started = Instant::now();
            traffic.update(&gpu, self.started.elapsed().as_secs_f64());
            *ms = started.elapsed().as_secs_f64() * 1000.0;
        }
        crate::perf::mark("animate: traffic");
        if let Some((crowd, _, ms)) = self.crowd.as_mut().filter(|_| !self.anim_held) {
            let started = Instant::now();
            // Level of detail from the last frame's camera: far and unseen
            // people skip their springs and pose every other frame.
            crowd.set_view(self.camera.as_ref().map(|c| (c.eye, c.view_proj)));
            crowd.update(&gpu, self.started.elapsed().as_secs_f32());
            *ms = started.elapsed().as_secs_f64() * 1000.0;
        }
        crate::perf::mark("animate: crowd");
        let mut rearrange = false;
        let shown: Vec<bool> = (0..self.cast.len()).map(|i| self.row_visible(i)).collect();
        let mut times = AnimTimes::default();
        let mut subjects = Vec::new();
        for (index, cast) in self.cast.iter_mut().enumerate() {
            let Some(cast) = cast else { continue };
            if !shown[index] {
                continue;
            }
            let model = &cast.shown.gpu_model;
            let place = cast.place();
            if let Some(anim) = &mut cast.anim {
                anim.foot_grounding = self.settings.ik.foot_grounding;
                if !self.anim_held {
                    // Row `index` reads character `index` of the workflow.
                    let pose = snapshot.as_ref().and_then(|s| s.pose(index as u32));
                    let expressions = snapshot.as_ref().and_then(|s| s.expressions(index as u32));
                    // A roaming character's talking mouth, laugh and smile.
                    let with_roam;
                    let expressions = match anim.roam.as_ref().filter(|l| !l.expressions.is_empty()) {
                        Some(layer) => {
                            let mut all = expressions.cloned().unwrap_or_default();
                            for (name, w) in &layer.expressions {
                                let e = all.entry(name.to_string()).or_insert(0.0);
                                *e = e.max(*w);
                            }
                            with_roam = all;
                            Some(&with_roam)
                        }
                        None => expressions,
                    };
                    times.add(&anim.update(
                        pose.map(|(bones, _)| bones),
                        pose.and_then(|(_, hips)| hips),
                        self.flow.clip_hips,
                        expressions,
                        dt,
                        &gpu,
                        model,
                        place,
                        &ground(),
                    ));
                }
                subjects.push(anim.framing(model, place));
            } else {
                subjects.push(model.subject.transformed(place));
            }
            // How far it reaches now, from its centre.
            if let Some(subject) = subjects.last() {
                let centre = (model.subject.min.x + model.subject.max.x) * 0.5 + cast.offset.x;
                cast.reach = (centre - subject.min.x, subject.max.x - centre);
                let (a, b) = (cast.reach, cast.arranged);
                if (a.0 - b.0).abs() > REACH_SLACK || (a.1 - b.1).abs() > REACH_SLACK {
                    rearrange = true;
                }
            }
        }
        drop(gpu);
        crate::perf::mark("animate: characters");
        self.place_props();
        crate::perf::mark("animate: place props");
        self.merge_still_props();
        crate::perf::mark("animate: merge props");
        self.place_lamps();
        crate::perf::mark("animate: place lamps");
        self.update_gi_bake();
        crate::perf::mark("animate: gi bake");
        if rearrange && !self.anim_held {
            self.needs_arranging = true;
        }
        if !self.anim_held {
            self.anim_times = times;
        }
        // The camera follows the characters steadily (it holds still while
        // they sway and follows only real moves) and jumps for a new set of
        // characters. While the animation is held it stays put, so still
        // pictures match.
        let goal = Subject::union(&subjects);
        if self.char_drag.is_some() {
            // The view stays put while a character is dragged.
            return;
        }
        self.framing = match (self.framing, goal) {
            (Some(now), Some(_)) if self.anim_held => Some(now),
            (Some(_), Some(goal)) if self.steady.is_some() => {
                self.steady.as_mut().map(|steady| steady.update(&goal, dt as f32))
            }
            (_, goal) => {
                self.steady = goal.as_ref().map(crate::camera::Steady::new);
                goal
            }
        };
    }

    fn notice(&mut self, text: impl Into<String>) {
        let now = self.started.elapsed().as_secs_f64();
        self.shell.notice = Some((text.into(), now));
    }

    // -- Copy, paste, cut ----------------------------------------------------

    fn selected_card(&self) -> Option<String> {
        self.shell
            .selected_card
            .clone()
            .or_else(|| self.shell.open_card.clone())
    }

    fn clip_name(&self, clip: &CardClip) -> &'static str {
        let s = self.strings();
        match clip {
            CardClip::Language(_) => s.clip_language,
            CardClip::Quality(_) => s.clip_quality,
            CardClip::Camera(_) => s.clip_camera,
            CardClip::Light(_) => s.clip_light,
            CardClip::Character(_) => s.clip_character,
            CardClip::AiValues(_) => s.clip_ai_values,
            CardClip::AiCard(_) => s.clip_ai_card,
            CardClip::Shortcuts(_) => s.clip_shortcuts,
        }
    }

    fn copy_card(&mut self, cut: bool) {
        let s = self.strings();
        let Some(key) = self.selected_card() else {
            self.notice(s.notice_pick_card);
            return;
        };
        let snapshot = self.snapshot();
        let clip = if cut {
            match key.strip_prefix("ai/") {
                Some(id) => {
                    let Some(index) = self.settings.ai_cards.iter().position(|c| c.id == id)
                    else {
                        return;
                    };
                    self.commit(true);
                    let card = self.settings.ai_cards.remove(index);
                    self.shell.open_card = None;
                    self.shell.selected_card = None;
                    self.change_source = "panel";
                    self.commit(true);
                    Some(CardClip::AiCard(card))
                }
                None => {
                    self.notice(s.notice_cut_only_ai);
                    return;
                }
            }
        } else if key == "display/language" {
            Some(CardClip::Language(snapshot.language.clone()))
        } else if key == "display/quality" {
            Some(CardClip::Quality(snapshot.display.clone()))
        } else if key == "camera" {
            Some(CardClip::Camera(snapshot.camera.clone()))
        } else if key == "light" {
            Some(CardClip::Light(snapshot.light.clone()))
        } else if let Some(index) = expression_card_index(&key) {
            snapshot
                .flow
                .as_ref()
                .map(|flow| CardClip::Shortcuts(animate::shortcuts_of(flow, index)))
        } else if let Some(index) = character_index(&key) {
            snapshot
                .characters
                .get(index)
                .cloned()
                .map(CardClip::Character)
        } else if let Some(id) = key.strip_prefix("ai/") {
            snapshot
                .ai_cards
                .iter()
                .find(|c| c.id == id)
                .cloned()
                .map(CardClip::AiValues)
        } else {
            None
        };
        match clip {
            Some(clip) => {
                // The settings also go to the system clipboard as JSON, so
                // they can be pasted into a chat or a file.
                if let Some(egui) = &self.egui {
                    egui.ctx.copy_text(clip_json(&clip));
                }
                let name = self.clip_name(&clip);
                self.notice(fill(if cut { s.notice_cut } else { s.notice_copied }, name));
                self.clip = Some(clip);
            }
            None => self.notice(s.notice_no_settings),
        }
    }

    fn paste_card(&mut self) {
        let s = self.strings();
        let Some(clip) = self.clip.clone() else {
            self.notice(s.notice_nothing_copied);
            return;
        };
        let key = self.selected_card().unwrap_or_default();
        let mut target = self.snapshot();
        let pasted = match &clip {
            CardClip::AiCard(card) => {
                let mut card = card.clone();
                card.id = settings::free_card_id(&target, &card.id);
                target.upsert_card(card).is_ok()
            }
            CardClip::Language(language) if key == "display/language" => {
                target.language = language.clone();
                true
            }
            CardClip::Quality(display) if key == "display/quality" => {
                target.display = display.clone();
                true
            }
            CardClip::Camera(camera) if key == "camera" => {
                target.camera = camera.clone();
                true
            }
            CardClip::Light(light) if key == "light" => {
                target.light = light.clone();
                true
            }
            CardClip::Shortcuts(list) => match (expression_card_index(&key), target.flow.as_mut()) {
                (Some(index), Some(flow)) => animate::replace_shortcuts(flow, index, list),
                _ => false,
            },
            CardClip::Character(character) => match character_index(&key) {
                Some(index) => match target.characters.get_mut(index) {
                    Some(slot) => {
                        *slot = character.clone();
                        true
                    }
                    None => false,
                },
                None => false,
            },
            CardClip::AiValues(source) => match key.strip_prefix("ai/") {
                Some(id) => match target.ai_cards.iter_mut().find(|c| c.id == id) {
                    Some(card) if card.same_shape(source) => {
                        for (param, from) in card.params.iter_mut().zip(&source.params) {
                            param.value = from.value.clone();
                        }
                        card.enabled = source.enabled;
                        true
                    }
                    _ => false,
                },
                None => false,
            },
            _ => false,
        };
        let name = self.clip_name(&clip);
        if pasted {
            self.commit(true);
            self.restore(&target, false);
            self.change_source = "panel";
            self.commit(true);
            self.notice(fill(s.notice_pasted, name));
        } else {
            self.notice(fill(s.notice_paste_same_kind, name));
        }
    }

    // -- Status ----------------------------------------------------------------

    fn update_title(&self) {
        let Some(window) = &self.window else { return };
        let title = match self.shown() {
            Some(shown) if self.stats.fps > 0.0 => format!(
                "{} (VRM {}) - {:.0} fps, {:.2} ms - Yugodo",
                shown.title, shown.vrm_version, self.stats.fps, self.stats.frame_ms
            ),
            Some(shown) => format!("{} (VRM {}) - Yugodo", shown.title, shown.vrm_version),
            None => "Yugodo".to_string(),
        };
        // Which build this is, in words (正式版 / 開發版 / 測試版), so
        // windows of different builds on one PC are told apart.
        let label = crate::build_info::Identity::this_build().label();
        let title = match title.strip_suffix("Yugodo") {
            Some(head) => format!("{head}{label}"),
            None => format!("{title} - {label}"),
        };
        // A second, third... copy says which control port it got, so the
        // taskbar tells the copies apart.
        let title = match server::port() {
            port if port == server::first_port() => title,
            port => format!("{title} :{port}"),
        };
        window.set_title(&title);
    }

    fn perf(&self) -> PerfStatus {
        let drawing = self.can_draw();
        let round = |value: f64, digits: f64| {
            if drawing {
                (value * digits).round() / digits
            } else {
                0.0
            }
        };
        let (process_bytes, process_private_bytes) = perf::process_memory();
        let models: Vec<&render::UploadStats> = self
            .cast
            .iter()
            .flatten()
            .map(|cast| &cast.shown.gpu_model.stats)
            .chain(self.stage.as_ref().map(|stage| &stage.gpu_model.stats))
            .collect();
        let target_bytes = self
            .gpu
            .as_ref()
            .map_or(0, |gpu| lock_gpu(gpu).target_bytes());
        let texture_bytes = models.iter().map(|m| m.texture_bytes).sum::<u64>();
        let buffer_bytes = models.iter().map(|m| m.buffer_bytes).sum::<u64>();
        PerfStatus {
            fps: round(self.stats.fps, 10.0),
            frame_ms: round(self.stats.frame_ms, 1000.0),
            frame_max_ms: round(self.stats.frame_max_ms, 1000.0),
            acquire_ms: round(self.stats.acquire_ms, 1000.0),
            cpu_ms: round(self.stats.cpu_ms, 1000.0),
            ui_ms: round(self.stats.ui_ms, 1000.0),
            present_ms: round(self.stats.present_ms, 1000.0),
            gpu_ms: self.report.gpu_ms.map(|v| (v * 1000.0).round() / 1000.0),
            draw_calls: self.report.draw_calls,
            triangles: self.report.triangles,
            msaa_samples: self.report.samples,
            scene_width: self.viewport[2].min(render::MAX_IMAGE_SIZE),
            scene_height: self.viewport[3].min(render::MAX_IMAGE_SIZE),
            textures: models.iter().map(|m| m.textures).sum(),
            texture_bytes,
            buffer_bytes,
            target_bytes,
            gpu_bytes_estimate: texture_bytes + buffer_bytes + target_bytes,
            process_bytes,
            process_private_bytes,
            model_load_ms: self
                .shown()
                .map(|shown| (shown.load_ms * 10.0).round() / 10.0),
            backend: self.backend.clone(),
            adapter: self.adapter.clone(),
            flow_running: self.flow.is_running(),
            flow_hz: (self.flow.rate * 10.0).round() / 10.0,
            flow_pulse_ms: round(self.flow.timing.last.as_secs_f64() * 1000.0, 1000.0),
            flow_pulse_avg_ms: round(self.flow.timing.average.as_secs_f64() * 1000.0, 1000.0),
            flow_pulse_max_ms: round(self.flow.timing.max.as_secs_f64() * 1000.0, 1000.0),
            flow_skipped: self.flow.timing.skipped_ticks,
            flow_errors: self.flow.errors.clone(),
            pose_ms: round(self.anim_times.pose_ms, 1000.0),
            spring_ms: round(self.anim_times.spring_ms, 1000.0),
            joints_ms: round(self.anim_times.joints_ms, 1000.0),
            skin_ms: round(self.anim_times.skin_ms, 1000.0),
            expression_ms: round(self.anim_times.expression_ms, 1000.0),
            morphs: self.anim_times.morphs,
            springs: self
                .cast
                .iter()
                .flatten()
                .any(|cast| cast.anim.as_ref().is_some_and(CharacterAnim::has_springs)),
            passes: self
                .report
                .passes
                .iter()
                .map(|p| (p.name.to_string(), p.ms.map(|ms| (ms * 1000.0).round() / 1000.0)))
                .collect(),
            cpu_parts: perf::cpu_parts(),
        }
    }

    fn publish(&mut self) {
        let (width, height, vsync, surface_format) = match &self.presenter {
            Some(presenter) => {
                let (width, height) = presenter.size();
                (
                    width,
                    height,
                    presenter.vsync(),
                    format!("{:?}", presenter.format()),
                )
            }
            None => (0, 0, self.options.vsync, String::new()),
        };
        let (scale_factor, fullscreen, maximized) = match &self.window {
            Some(window) => (
                window.scale_factor(),
                window.fullscreen().is_some(),
                window.is_maximized(),
            ),
            None => (1.0, false, false),
        };
        let perf = self.perf();
        let drawing = self.can_draw();
        self.end.publish(WindowStatus {
            open: self.window.is_some(),
            pid: std::process::id(),
            model: self.shown().map(|shown| shown.name.clone()),
            title: self.shown().map(|shown| shown.title.clone()),
            vrm_version: self.shown().map(|shown| shown.vrm_version.clone()),
            scene: self.stage.as_ref().map(|stage| SceneStatus {
                file: stage.name.clone(),
                title: stage.facts.title.clone(),
                visible: self.settings.scene.visible,
                triangles: stage.facts.triangles,
                draw_calls: stage.gpu_model.stats.draw_calls,
                load_ms: (stage.load_ms * 10.0).round() / 10.0,
                bake: self.gpu.as_ref().and_then(|gpu| lock_gpu(gpu).bake_status()),
            }),
            scenes: self.scenes.clone(),
            characters: self
                .cast
                .iter()
                .enumerate()
                .map(|(index, cast)| CharacterStatus {
                    model: self.settings.characters.get(index).and_then(|c| c.model.clone()),
                    title: cast.as_ref().map(|c| c.shown.title.clone()),
                    visible: self.row_visible(index),
                    moving: cast.as_ref().is_some_and(|c| c.anim.is_some()),
                    spot: cast.as_ref().map(|c| c.spot.to_string()),
                    feet: cast.as_ref().and_then(|c| {
                        let (grounding, pelvis_drop, soles) = c.anim.as_ref()?.feet_status(&c.shown.gpu_model, c.place(), &ground())?;
                        // Millimetres; no -0.
                        let mm = |v: f32| (v as f64 * 1000.0).round() / 1000.0 + 0.0;
                        Some(crate::control::FeetStatus { grounding: mm(grounding), pelvis_drop: mm(pelvis_drop), soles: soles.map(|s| s.map(mm)) })
                    }),
                    offset: cast.as_ref().map_or([0.0; 3], |c| {
                        c.offset.to_array().map(|v| (v * 1000.0).round() / 1000.0)
                    }),
                })
                .collect(),
            width,
            height,
            scale_factor,
            fullscreen,
            visible: drawing,
            hidden: self.hidden,
            vsync,
            surface_format,
            adapter: self.adapter.clone(),
            fps: perf.fps,
            frame_ms: perf.frame_ms,
            acquire_ms: perf.acquire_ms,
            cpu_ms: perf.cpu_ms,
            present_ms: perf.present_ms,
            frames: self.stats.total,
            view: ViewStatus::from(&self.view).at(self.camera_of(&self.view)),
            views: self.settings.camera.views.clone(),
            shot: self.settings.camera.shot.as_ref().map(|shot| shot.name.clone()),
            light: LightStatus::from(&self.lighting),
            skipped: self.skipped.map(str::to_string),
            last_error: self.last_error.clone(),
            viewport: self.viewport,
            workspace: self.workspace.as_deref().map(settings::workspace_name),
            workspace_path: self.workspace.clone(),
            ui: UiStatus {
                left_menu: self.shell.left_open,
                right_panel: self.shell.right_open,
                right_width: (self.shell.right_width * 10.0).round() / 10.0,
                open_card: self.shell.open_card.clone(),
                folded: self.shell.folded.iter().cloned().collect(),
                overlay: self.shell.overlay_name(),
                maximized,
                language: self.lang().code(),
                install_language: self.install_lang().map(Lang::code),
                tutorial: self.shell.tutorial.as_ref().map(|tour| crate::control::TutorialStatus {
                    step: tour.step,
                    steps: crate::tutorial::STEPS.len(),
                    language: tour.lang.code(),
                    done: tour.done[tour.step],
                }),
                window_drag: self.window_drag.clone(),
                window_drags: self.window_drags,
                input_pending: self.input_queue.len(),
                unsaved: self.unsaved(),
                close_prompt: self.shell.close_prompt,
                transparent: self.floating.is_some(),
                pinned: self.pinned,
                takes_mouse: self.hit,
                float_picture: self.floating.as_ref().and_then(|f| {
                    let shown = f.shown?;
                    Some([f.full.0.round() as u32, f.full.1.round() as u32, shown.at[0], shown.at[1]])
                }),
                floating_menu: self.shell.floating_menu.is_some(),
                floating_panel: self.shell.floating_panel,
                animating: !self.anim_held,
            },
            undo: self.history.can_undo(),
            redo: self.history.can_redo(),
            perf,
            tracking: serde_json::to_value(self.tracking.status()).unwrap_or_default(),
            features: self.feature_status(),
            reload: serde_json::to_value(self.reloader.status()).unwrap_or_default(),
            crowd: self.crowd.as_ref().map_or(serde_json::Value::Null, |(crowd, name, ms)| {
                serde_json::json!({
                    "count": crowd.len(),
                    "model": name,
                    "springs": crowd.springs(),
                    "threads": crowd.threads(),
                    // Near and in view: springs and a pose every frame.
                    "detailed": crowd.detailed(),
                    "pose_ms": ms,
                    "triangles": crowd.triangles(),
                    "models": crowd
                        .batches()
                        .map(|b| serde_json::json!({ "model": b.label, "count": b.len_batch() }))
                        .collect::<Vec<_>>(),
                })
            }),
            traffic: self.traffic.as_ref().map_or(serde_json::Value::Null, |(traffic, ms)| {
                let mut status = traffic.status(self.started.elapsed().as_secs_f64());
                status["update_ms"] = serde_json::json!((ms * 1000.0).round() / 1000.0);
                status
            }),
            pet: self.pet.as_ref().map_or(serde_json::Value::Null, |p| {
                let mut status = p.pet.status();
                status["update_ms"] = serde_json::json!((p.ms * 1000.0).round() / 1000.0);
                status["bed"] = serde_json::json!(p.bed.map(|b| b.to_array()));
                status
            }),
        });
        self.end.publish_settings(Published {
            settings: self.snapshot(),
            history: self
                .history
                .list()
                .into_iter()
                .map(|(entry, applied)| HistoryItem {
                    label: entry.label.clone(),
                    source: entry.source,
                    author: entry.author.clone(),
                    changes: entry.changes.clone(),
                    applied,
                })
                .collect(),
        });
        self.status_dirty = false;
    }

    /// Whether there is anything to draw into: a non-empty, unhidden window.
    fn can_draw(&self) -> bool {
        !self.occluded
            && self
                .presenter
                .as_ref()
                .is_some_and(|presenter| presenter.size().0 > 0 && presenter.size().1 > 0)
    }

    fn request_redraw(&self) {
        if let Some(window) = &self.window {
            window.request_redraw();
        }
    }

    // -- Commands from the control interface ---------------------------------

    fn operated_if(&self, changed: bool) {
        if changed && !self.panel_gesture {
            crate::agents::lock(&self.end.agents).operated(self.actor.as_ref());
        }
    }

    fn handle_commands(&mut self) {
        while let Ok(command) = self.end.commands.try_recv() {
            self.actor = None;
            self.panel_gesture = matches!(command, Command::PanelGesture(_));
            let command = match command {
                Command::PanelGesture(inner) => *inner,
                other => other,
            };
            // A change from the AI is its own undo step: finish the user's
            // pending step first.
            // The chat panel's mouse is the user's hand, as in the window:
            // a drag or wheel turns into one undo step when it pauses.
            let command = match command {
                Command::Pointer(pointer) => {
                    self.panel_pointer(pointer);
                    continue;
                }
                Command::ShowWindow => {
                    self.show_window();
                    continue;
                }
                Command::TrayQuit => {
                    self.tray_quit();
                    continue;
                }
                // The user's click on a suggestion card in the chat panel.
                Command::Suggestion(request, reply) => {
                    let _ = reply.send(self.control_suggestion(request));
                    continue;
                }
                command => command,
            };
            self.actor = None;
            self.commit(true);
            let command = match command {
                Command::As(author, inner) => {
                    crate::agents::lock(&self.end.agents).note_action(&author.id, inner.kind(), None, Instant::now());
                    if matches!(*inner, Command::Input(_)) {
                        self.input_actor = Some(author.clone());
                    }
                    self.actor = Some(author);
                    *inner
                }
                command => command,
            };
            match command {
                Command::Show(shown) => {
                    self.failed_models.clear();
                    self.show(0, shown, true);
                    self.arrange();
                }
                Command::View(patch) => patch.apply(&mut self.view),
                Command::ViewAsk(request, reply) => {
                    let _ = reply.send(self.view_request(&request));
                }
                Command::Light(patch) => patch.apply(&mut self.lighting),
                Command::Crowd(request, reply) => {
                    let changed = request.count > 0 || self.crowd.is_some();
                    let result = self.set_crowd(request);
                    self.operated_if(changed && result.is_ok());
                    let _ = reply.send(result);
                    continue;
                }
                Command::Pet(request, reply) => {
                    let changed = request.on || self.pet.is_some();
                    let result = self.set_pet(request);
                    self.operated_if(changed && result.is_ok());
                    let _ = reply.send(result);
                    continue;
                }
                Command::IphonePair(row, on, reply) => {
                    let changed = on || self.tracking.status().face.get(&row).is_some_and(|face| face.running);
                    let result = self.pair_iphone(row, on);
                    self.operated_if(changed && result.is_ok());
                    let _ = reply.send(result);
                    continue;
                }
                Command::Traffic(request, reply) => {
                    let changed = request.on || self.traffic.is_some();
                    let result = self.set_traffic(request);
                    self.operated_if(changed && result.is_ok());
                    let _ = reply.send(result);
                    continue;
                }
                Command::Vsync(on) => {
                    self.settings.display.vsync = on;
                    if let Some(presenter) = &mut self.presenter {
                        presenter.set_vsync(on);
                        self.stats.restart();
                    }
                }
                Command::TextureStream(request, reply) => {
                    let changed = request.reset || request.apply || request.auto.is_some_and(|on| on != self.streaming.auto) || request.budget_mb.is_some_and(|mb| mb.clamp(16,8192) != self.streaming.budget_mb);
                    let result = self.texture_stream_command(request);
                    self.operated_if(changed && result.is_ok());
                    let _ = reply.send(result);
                    continue;
                }
                Command::Output(patch, reply) => {
                    let _ = reply.send(self.output_command(patch));
                    continue;
                }
                Command::Capture(reply) => {
                    // The asker may have given up waiting; that is fine.
                    let _ = reply.send(self.capture());
                    continue;
                }
                Command::CaptureRaw(reply) => {
                    let result = match self.gpu.as_ref() {
                        Some(gpu) => lock_gpu(gpu).read_window_raw(),
                        None => Err("the GPU is not ready".to_string()),
                    };
                    let _ = reply.send(result);
                    continue;
                }
                Command::Settings(patch, reply) => {
                    let result = self.snapshot().patched(&patch).and_then(|target| {
                        let unknown = target.unknown_keys(&patch);
                        let note = format!("not settings, so nothing happened for: {} (GET /api/window/settings lists the real names)", unknown.join(", "));
                        if !unknown.is_empty() && target == self.snapshot() {
                            return Err(note);
                        }
                        self.restore(&target, false);
                        Ok(if unknown.is_empty() { "settings changed".to_string() } else { format!("settings changed; {note}") })
                    });
                    let _ = reply.send(result);
                }
                Command::Card(card, reply) => {
                    let mut target = self.snapshot();
                    let id = card.id.clone();
                    let result = target.upsert_card(card).map(|()| {
                        self.restore(&target, false);
                        format!("card {id} is on the panel")
                    });
                    let _ = reply.send(result);
                }
                Command::Feature(feature, reply) => {
                    let mut target = self.snapshot();
                    let id = feature.id.clone();
                    let added = !target.features.iter().any(|feature| feature.id == id);
                    let result = target.upsert_feature(*feature).map(|()| {
                        self.restore(&target, false);
                        if added {
                            self.feature_tip_until = Some(Instant::now() + Duration::from_secs(3));
                            self.auto_ui_publish();
                        }
                        format!("feature {id} is on")
                    });
                    let _ = reply.send(result);
                }
                Command::RemoveFeature(id, reply) => {
                    let mut target = self.snapshot();
                    let result = target.remove_feature(&id).map(|()| {
                        self.restore(&target, false);
                        format!("feature {id} removed")
                    });
                    let _ = reply.send(result);
                }
                Command::RemoveCard(id, reply) => {
                    let mut target = self.snapshot();
                    let before = target.ai_cards.len();
                    target.ai_cards.retain(|card| card.id != id);
                    let result = if target.ai_cards.len() == before {
                        Err(format!("no card with id {id}"))
                    } else {
                        self.restore(&target, false);
                        Ok(format!("card {id} removed"))
                    };
                    let _ = reply.send(result);
                }
                Command::Undo(reply) => {
                    let result = self.undo();
                    self.operated_if(result.is_ok());
                    let _ = reply.send(result);
                    self.status_dirty = true;
                    continue;
                }
                Command::Redo(reply) => {
                    let result = self.redo();
                    self.operated_if(result.is_ok());
                    let _ = reply.send(result);
                    self.status_dirty = true;
                    continue;
                }
                Command::Overlay(mode) => {
                    self.operated_if(self.shell.overlay != mode.min(2));
                    self.shell.overlay = mode.min(2);
                    self.status_dirty = true;
                    continue;
                }
                Command::Tutorial(open) => {
                    let previous = self.shell.tutorial.clone();
                    self.shell.tutorial = open.map(|(step, lang)| {
                        let lang = lang.unwrap_or_else(|| crate::tutorial::start_lang(self.install_lang(), self.lang()));
                        let mut tour = crate::tutorial::Tutorial::new(lang);
                        tour.step = step.min(crate::tutorial::STEPS.len() - 1);
                        tour
                    });
                    self.operated_if(previous != self.shell.tutorial);
                    if self.shell.tutorial.is_some() && self.floating.is_some() {
                        // Its card is not shown in transparent mode.
                        self.leave_floating();
                    }
                    self.status_dirty = true;
                    continue;
                }
                Command::Transparent(on) => {
                    let previous = self.floating.is_some();
                    if on {
                        self.enter_floating();
                    } else {
                        self.leave_floating();
                    }
                    self.operated_if(previous != self.floating.is_some());
                    continue;
                }
                Command::Pin(on) => {
                    self.operated_if(self.pinned != on);
                    self.set_pinned(on);
                    continue;
                }
                Command::Bake(request) => {
                    if let Some(gpu) = &self.gpu {
                        let mut gpu = lock_gpu(gpu);
                        let before = gpu.bake_status();
                        gpu.bake_request(request);
                        self.operated_if(before != gpu.bake_status());
                    }
                    continue;
                }
                Command::Reload => {
                    self.reload();
                    continue;
                }
                // Only when sent under an AI's name; handled above otherwise.
                Command::Pointer(pointer) => {
                    self.panel_pointer(pointer);
                    continue;
                }
                Command::ShowWindow => {
                    self.show_window();
                    continue;
                }
                Command::TrayQuit => {
                    self.tray_quit();
                    continue;
                }
                Command::Suggestion(request, reply) => {
                    let _ = reply.send(self.control_suggestion(request));
                    continue;
                }
                Command::LastPanelClosed => {
                    self.close_panel_renderer();
                    continue;
                }
                Command::Close(now) => {
                    if now {
                        self.quit = true;
                    } else {
                        self.request_close();
                    }
                    continue;
                }
                Command::As(..) | Command::PanelGesture(..) => {
                    // Not nested by the HTTP side.
                    continue;
                }
                Command::MotionScene(reply) => {
                    let _ = reply.send(self.motion_scene());
                    continue;
                }
                Command::Measure(force, reply) => {
                    let _ = reply.send(self.measure_scene(force));
                    continue;
                }
                Command::MotionEdits(edits, merge, reply) => {
                    let result = self.motion_edits(&edits);
                    let mut merged = false;
                    if merge && result.is_ok() {
                        let now = self.snapshot();
                        merged = self.history.amend(self.actor.as_ref().map(|a| a.id.as_str()), &now);
                        if merged {
                            self.operated_if(self.committed != now);
                            self.committed = now;
                            self.status_dirty = true;
                        }
                    }
                    let _ = reply.send(result);
                    if merged {
                        continue;
                    }
                }
                Command::Frames(reply) => {
                    let list: Vec<_> = self.frame_trace.iter().collect();
                    let _ = reply.send(serde_json::to_string(&list).map_err(|e| e.to_string()));
                    continue;
                }
                Command::Objects(row, change, reply) => {
                    let result = self.objects(row, change);
                    let _ = reply.send(result);
                    continue;
                }
                Command::ImportModel(path, row, reply) => {
                    let result = self.import_model(Path::new(&path), row);
                    let _ = reply.send(result);
                    continue;
                }
                Command::Workspace(key, reply) => {
                    let previous = self.workspace.clone();
                    let result = match self.find_workspace(&key) {
                        Some(folder) => self.load_workspace(&folder),
                        None => Err(format!("no workspace {key} in the list")),
                    };
                    self.operated_if(result.is_ok() && previous != self.workspace);
                    let _ = reply.send(result);
                    continue;
                }
                Command::Animate(run) => {
                    self.operated_if(self.anim_held == run);
                    self.anim_held = !run;
                    self.status_dirty = true;
                    continue;
                }
                Command::Input(steps) => {
                    self.input_queue.extend(steps);
                    self.status_dirty = true;
                    continue;
                }
                Command::Node(id, key, value, reply) => {
                    // One place value of an automatically arranged character
                    // starts from where it stands now.
                    let mut base = self.snapshot();
                    crate::nodes::start_from_current_place(&mut base, &id, &key, &value, |row| self.placement_of(row));
                    let result = crate::nodes::set_param(&base, &id, &key, &value)
                        .map(|target| {
                            self.restore(&target, false);
                            format!("{id} {key} set")
                        });
                    let _ = reply.send(result);
                }
                Command::Set(pairs, reply) => {
                    let base = self.snapshot();
                    let result = crate::tree::set(&base, &pairs, |row| self.placement_of(row)).map(|(target, lines)| {
                        self.restore(&target, false);
                        lines.join("\n")
                    });
                    let _ = reply.send(result);
                }
            }
            self.change_source = "ai";
            self.commit(true);
            self.status_dirty = true;
        }
        self.actor = None;
        self.panel_gesture = false;
    }

    /// Where the camera of `view` is right now, as a camera anchored in the
    /// world: a fixed view is its own answer, a following view is resolved
    /// against the characters as the next frame would. None before a model
    /// is shown.
    fn camera_of(&self, view: &View) -> Option<crate::camera::Fixed> {
        if let Some(fixed) = view.preset.fixed() {
            return Some(fixed);
        }
        let subject = self.framing?;
        let [_, _, vw, vh] = self.viewport;
        crate::camera::camera(&subject, view, vw.max(1), vh.max(1))
            .ok()
            .map(|camera| crate::camera::Fixed::of(&camera))
    }

    /// A view change with an answer (`POST /api/window/view` with a fixed
    /// camera or a saved view, and the camera card's buttons): the patch,
    /// then recall, save and forget. Nothing changes when any part fails.
    /// The answer is the view afterwards and the saved views, as JSON.
    fn view_request(&mut self, request: &control::ViewRequest) -> Res<String> {
        let mut view = self.view;
        request.patch.apply_from(&mut view, self.camera_of(&self.view));
        if request.patch.fixed == Some(true) && view.preset.fixed().is_none() {
            return Err("the window has no camera to fix yet: give eye and target".to_string());
        }
        let mut target = self.snapshot();
        target.camera = target.camera.with_view(&view);
        if let Some(name) = &request.recall {
            if !target.camera.recall(name) {
                return Err(format!("no saved view named \"{name}\""));
            }
            // The view's light comes along (and the previous view's goes).
            target.apply_shot(name);
        } else if target.camera.view().preset.fixed().is_none() || request.patch.eye.is_some() || request.patch.target.is_some() {
            // Following again, or a camera put somewhere else: no longer
            // the saved view whose light is on.
            target.leave_shot();
        }
        if let Some(name) = &request.save {
            let now = self.camera_of(&target.camera.view()).ok_or("the window has no camera to save yet")?;
            // The light to keep: set explicitly, taken from what is on
            // screen now (rig=1), removed (rig=0), or as it was.
            let captured = (request.rig == Some(true)).then(|| target.capture_rig());
            let name = target.camera.save_view(name, now)?;
            if let Some(saved) = target.camera.views.get_mut(&name) {
                let lights_before = saved.rig.as_ref().map(|rig| rig.lights.clone()).unwrap_or_default();
                let mut rig = match (&request.rig_set, captured, request.rig) {
                    (Some(rig), _, _) => Some(rig.clone()),
                    (None, Some(rig), _) => Some(settings::ShotRig { lights: lights_before, ..rig }),
                    (None, None, Some(false)) => None,
                    (None, None, _) => saved.rig.take(),
                };
                if let Some(lights) = &request.lights {
                    rig.get_or_insert_with(Default::default).lights = lights.clone();
                }
                saved.rig = rig.map(|rig| rig.normalised());
            }
        }
        if let Some(name) = &request.forget
            && target.camera.views.remove(name).is_none()
        {
            return Err(format!("no saved view named \"{name}\""));
        }
        self.restore(&target, false);
        Ok(serde_json::json!({
            "view": ViewStatus::from(&self.view).at(self.camera_of(&self.view)),
            "views": self.settings.camera.views,
            "shot": self.settings.camera.shot.as_ref().map(|shot| shot.name.clone()),
        })
        .to_string())
    }

    /// A shot rig (the light a saved view brought along) is on only while
    /// the camera is fixed: once it follows the characters again (mouse
    /// reset, a preset, the card), what the rig replaced comes back.
    fn sync_shot(&mut self) {
        if self.settings.camera.shot.is_some() && self.view.preset.fixed().is_none() {
            let mut target = self.snapshot();
            target.leave_shot();
            self.restore(&target, false);
            self.status_dirty = true;
        }
    }

    /// The picture the 3D viewport shows, drawn again offscreen with the same
    /// model, view, settings and size, and read back. The interface is not
    /// in it.
    fn capture(&self) -> Res<Frame> {
        let gpu = self.gpu.as_ref().ok_or("the GPU is not ready")?;
        let presenter = self.presenter.as_ref().ok_or("the window is not ready")?;
        let models = self.visible_models();
        let subject = self
            .framing
            .ok_or("the window is not showing a model")?;
        let (width, height) = presenter.size();
        if width == 0 || height == 0 {
            return Err("the window is minimised".to_string());
        }
        let [_, _, vw, vh] = self.viewport;
        if vw == 0 || vh == 0 {
            return Err("the 3D view has no area".to_string());
        }
        // What the window drew last, when it drew this model at this size:
        // then the picture is exactly the one on screen.
        // Anything changed since that frame (a command just before this
        // one) means drawing it again.
        let current = self.drawn.as_ref().is_some_and(|drawn| *drawn == (self.snapshot(), self.viewport));
        // While the picture output sends, the window draws at its size.
        let (vw, vh) = self.output_canvas().unwrap_or((vw, vh));
        if current
            && self.camera.is_some()
            && let Ok(frame) = lock_gpu(gpu).read_window()
            && (frame.width, frame.height) == (vw.min(render::MAX_IMAGE_SIZE), vh.min(render::MAX_IMAGE_SIZE))
        {
            return Ok(frame);
        }
        // With the studio stage, as the window draws it.
        let mut gpu = lock_gpu(gpu);
        gpu.stage_look = self.stage_look();
        gpu.stage_offscreen = true;
        let frame = gpu.render_scene(
            &models,
            &subject,
            &self.view,
            &self.lighting,
            vw.min(render::MAX_IMAGE_SIZE),
            vh.min(render::MAX_IMAGE_SIZE),
            self.settings.display.background,
            self.settings.display.samples(),
            &self.settings.post(),
        );
        gpu.stage_offscreen = false;
        frame
    }

    /// The studio stage behind the characters: no scene file shown (feature
    /// props switch it off in the renderer, which knows about their shadow
    /// map). The floor is the ground's when the feet are kept on it.
    fn stage_look(&self) -> Option<render::stage::StageLook> {
        stage_look(&self.settings, self.stage.is_some())
    }

    /// `/api/window/output`: change the picture output's settings (a JSON
    /// merge patch) and answer with its state (crate::output).
    fn output_command(&mut self, patch: Option<serde_json::Value>) -> Res<serde_json::Value> {
        let gpu = self.gpu.clone().ok_or("the GPU is not ready")?;
        if let Some(patch) = patch {
            let current = lock_gpu(&gpu).output.settings.clone();
            let mut value = serde_json::to_value(&current).map_err(|e| e.to_string())?;
            let (Some(target), Some(changes)) = (value.as_object_mut(), patch.as_object()) else {
                return Err("the output settings must be a JSON object".to_string());
            };
            for (key, change) in changes {
                if !target.contains_key(key) {
                    return Err(format!("unknown output setting {key:?}"));
                }
                target.insert(key.clone(), change.clone());
            }
            let wanted: crate::output::OutputSettings = serde_json::from_value(value).map_err(|e| format!("bad output settings: {e}"))?;
            wanted.check()?;
            self.operated_if(wanted != current);
            lock_gpu(&gpu).output.set(wanted);
            self.status_dirty = true;
        }
        let mut status = lock_gpu(&gpu).output.status();
        if let Some(object) = status.as_object_mut() {
            object.insert("window_viewport".to_string(), serde_json::json!(self.viewport));
            object.insert(
                "note".to_string(),
                serde_json::json!(if self.floating.is_some() {
                    "transparent mode: the output follows the window's size; leave transparent mode for the fixed size"
                } else {
                    "the 3D area keeps the output's proportions while sending"
                }),
            );
        }
        Ok(status)
    }

    /// The fixed size the window's scene is drawn at while the picture
    /// output sends (not in transparent mode, whose window follows the
    /// characters).
    fn output_canvas(&self) -> Option<(u32, u32)> {
        if self.floating.is_some() {
            return None;
        }
        self.gpu.as_ref().and_then(|gpu| lock_gpu(gpu).output.settings.canvas())
    }

    /// `/api/window/texture-stream`: change the settings, reset or measure,
    /// and answer with the state and the last report.
    fn texture_stream_command(&mut self, request: crate::control::TextureStreamRequest) -> Res<serde_json::Value> {
        if let Some(auto) = request.auto {
            self.streaming.auto = auto;
            self.streaming.measured = false;
        }
        if let Some(mb) = request.budget_mb {
            self.streaming.budget_mb = mb.clamp(16, 8192);
            self.streaming.measured = false;
        }
        if request.reset {
            if self.streaming.making.is_some() {
                return Err("maps are being made; reset when they are in".to_string());
            }
            let streamed: Vec<crate::texgen::Material> =
                crate::texgen::Material::ALL.iter().copied().filter(|m| crate::texture_stream::size_of(*m).is_some()).collect();
            crate::texture_stream::reset();
            for prop in &mut self.props {
                if streamed.iter().any(|m| prop.built_from.contains(&format!("\"material\":\"{}\"", m.id()))) {
                    prop.built_from.clear();
                }
            }
            self.set_props();
            self.streaming.last = None;
        }
        let measured = if request.measure { Some(self.stream_textures(request.apply)?) } else { None };
        let sizes: serde_json::Map<String, serde_json::Value> = crate::texgen::Material::ALL
            .iter()
            .filter_map(|m| crate::texture_stream::size_of(*m).map(|s| (m.id().to_string(), serde_json::json!(s))))
            .collect();
        let (count, bytes) = self.gpu.as_ref().map_or((0, 0), |g| lock_gpu(g).procedural_textures());
        Ok(serde_json::json!({
            "auto": self.streaming.auto,
            "budget_mb": self.streaming.budget_mb,
            "streamed": sizes,
            "making": self.streaming.pending.iter().map(|(m, s)| serde_json::json!({"material": m.id(), "size": s})).collect::<Vec<_>>(),
            "gpu_textures": count,
            "gpu_mb": bytes >> 20,
            "report": measured.or_else(|| self.streaming.last.clone()),
        }))
    }

    /// Texture streaming: draw the feedback view offscreen (a quarter of
    /// the 3D view on each side), decide each material's map size and, with
    /// `apply`, start making the maps that change (`poll_streaming` puts
    /// them in). The report says what each material on screen needs.
    fn stream_textures(&mut self, apply: bool) -> Res<serde_json::Value> {
        use crate::texture_stream as ts;
        let gpu = self.gpu.clone().ok_or("the GPU is not ready")?;
        if !lock_gpu(&gpu).warm_debug_pipelines() {
            return Err("the feedback view's pipelines are still being built on a worker thread (a few minutes after the window starts); try again".to_string());
        }
        let subject = self.framing.ok_or("the window is not showing a model")?;
        let [_, _, vw, vh] = self.viewport;
        if vw == 0 || vh == 0 {
            return Err("the 3D view has no area".to_string());
        }
        let (w, h) = ((vw / ts::FEEDBACK_DIVISOR).max(1), (vh / ts::FEEDBACK_DIVISOR).max(1));
        let started = Instant::now();
        // Only the UV footprint matters: no screen-space light, bounced
        // light or reflections (each would make the offscreen picture warm
        // up over several frames first). The renderer stays the same, so
        // the pipelines are the ones already built.
        let mut post = self.settings.post();
        post.ssao = false;
        post.gi = false;
        post.rt_gi = false;
        post.ssr = false;
        let frame = {
            let models = self.visible_models();
            let mut g = lock_gpu(&gpu);
            let before = g.debug_view;
            g.debug_view = crate::debug_view::TEXEL_FEEDBACK;
            let frame = g.render_scene(&models, &subject, &self.view, &self.lighting, w, h, [0, 0, 0], self.settings.display.samples(), &post);
            g.debug_view = before;
            frame?
        };
        let feedback_ms = started.elapsed().as_secs_f64() * 1000.0;
        // The raw feedback, for looking into a decision (r: log2 size, g:
        // material code, b: measured; see texture_stream.rs).
        // In %TEMP%\yugodo, not the working folder: an installed copy runs from
        // the user's install folder, which must not collect debug files.
        if let Ok(png) = render::encode_png(&frame) {
            let dir = std::env::temp_dir().join("yugodo");
            let _ = std::fs::create_dir_all(&dir);
            let _ = std::fs::write(dir.join("texture-stream-feedback.png"), png);
        }
        let feedback = ts::Feedback::read(&frame, (vh as f32 / h as f32).log2());
        let in_use = ts::in_use(self.props.iter().map(|p| p.built_from.as_str()));
        let decisions = ts::plan(&feedback, &in_use, self.streaming.budget_mb << 20);
        let changes = ts::changes(&decisions);
        let bytes_now: u64 = in_use.iter().map(|(_, s)| ts::bytes(*s)).sum();
        let bytes_then: u64 = in_use
            .iter()
            .map(|(m, s)| ts::bytes(changes.iter().find(|(c, _)| c == m).map_or(*s, |(_, n)| *n)))
            .sum();
        let applying = apply && !changes.is_empty() && self.streaming.making.is_none();
        if applying {
            let todo = changes.clone();
            self.streaming.making = std::thread::Builder::new()
                .name("texture stream".into())
                .spawn(move || {
                    for (m, size) in todo {
                        let _ = crate::texgen::set(m, size);
                    }
                })
                .ok();
            self.streaming.pending = if self.streaming.making.is_some() { changes.clone() } else { Vec::new() };
        }
        let report = serde_json::json!({
            "auto": self.streaming.auto,
            "budget_mb": self.streaming.budget_mb,
            "feedback": [w, h],
            "feedback_ms": (feedback_ms * 10.0).round() / 10.0,
            "percentile": ts::PERCENTILE,
            "materials": decisions,
            "changes": changes.iter().map(|(m, s)| serde_json::json!({"material": m.id(), "size": s})).collect::<Vec<_>>(),
            "applying": applying,
            "mb_now": bytes_now >> 20,
            "mb_after": bytes_then >> 20,
        });
        self.streaming.last = Some(report.clone());
        Ok(report)
    }

    /// Each frame: put in the maps a worker finished (rebuild the props that
    /// use those materials) and, when automatic, measure again a moment
    /// after the picture stops changing.
    fn poll_streaming(&mut self) {
        if self.streaming.making.as_ref().is_some_and(|t| t.is_finished()) {
            if let Some(t) = self.streaming.making.take() {
                let _ = t.join();
            }
            let changes = std::mem::take(&mut self.streaming.pending);
            crate::texture_stream::set_sizes(&changes);
            for prop in &mut self.props {
                if changes.iter().any(|(m, _)| prop.built_from.contains(&format!("\"material\":\"{}\"", m.id()))) {
                    prop.built_from.clear();
                }
            }
            self.set_props();
            // Old sizes of the changed materials: no longer shared.
            let old: Vec<(String, String)> = changes
                .iter()
                .map(|(m, s)| {
                    let any = format!("{}{}/", crate::texgen::NAME_PREFIX, m.id());
                    (format!("{any}{s}/"), any)
                })
                .collect();
            if let Some(gpu) = &self.gpu {
                lock_gpu(gpu).forget_procedural_textures(|name| old.iter().any(|(now, any)| name.starts_with(any.as_str()) && !name.starts_with(now.as_str())));
            }
            for (m, s) in &changes {
                crate::texgen::forget_other_sizes(*m, *s);
            }
            self.status_dirty = true;
        }
        if !self.streaming.auto || self.streaming.making.is_some() {
            return;
        }
        let key = format!(
            "{:?} {:?} {} {}",
            self.camera.as_ref().map(|c| ((c.eye * 100.0).round(), (c.target * 100.0).round())),
            self.viewport,
            self.props.len(),
            self.props.iter().map(|p| p.built_from.len()).sum::<usize>()
        );
        if key != self.streaming.key {
            self.streaming.key = key;
            self.streaming.since = Instant::now();
            self.streaming.measured = false;
            return;
        }
        let retry = self.streaming.tried.is_none_or(|t| t.elapsed() > Duration::from_secs(5));
        if self.streaming.measured || self.streaming.since.elapsed() < Duration::from_millis(1500) || !retry || self.camera.is_none() {
            return;
        }
        self.streaming.tried = Some(Instant::now());
        match self.stream_textures(true) {
            Ok(_) => self.streaming.measured = true,
            Err(error) => self.streaming.last = Some(serde_json::json!({"auto": true, "waiting": error})),
        }
    }

    // -- One frame -----------------------------------------------------------

    /// Build the UI for this frame and apply what it changed.
    fn build_ui(&mut self) -> Option<UiFrame> {
        let window = self.window.clone()?;
        let mut egui = self.egui.take()?;
        if let Some(scale) = self.ui_scale {
            // egui's points are screen pixels / (screen scale × zoom).
            let zoom = scale / window.scale_factor() as f32;
            if (egui.ctx.zoom_factor() - zoom).abs() > 1e-4 {
                egui.ctx.set_zoom_factor(zoom);
            }
        }
        let raw = egui.state.take_egui_input(&window);
        let before = self.snapshot();
        let mut edited = before.clone();
        let perf = self.perf();
        let workspaces = self.workspaces.clone();
        let models = self.model_entries.clone();
        let titles: Vec<Option<String>> = self
            .cast
            .iter()
            .map(|cast| cast.as_ref().map(|c| c.shown.title.clone()))
            .collect();
        let model_titles: Vec<Option<&str>> = titles.iter().map(|t| t.as_deref()).collect();
        let missing_expressions: Vec<Vec<String>> = self
            .cast
            .iter()
            .map(|cast| {
                cast.as_ref()
                    .and_then(|c| c.anim.as_ref())
                    .map(CharacterAnim::missing_expressions)
                    .unwrap_or_default()
            })
            .collect();
        let placements: Vec<Option<settings::Placement>> =
            (0..self.settings.characters.len()).map(|i| self.placement_of(i)).collect();
        let outlines: Vec<Option<Arc<crate::model::Outline>>> = self
            .cast
            .iter()
            .map(|cast| cast.as_ref().map(|c| c.shown.outline.clone()))
            .collect();
        let scenes = self.scenes.clone();
        let unsaved = self.unsaved();
        let scene_title = self.stage.as_ref().map(|stage| stage.facts.title.clone());
        let tracking_status = self.tracking.status();
        let reload_status = self.reloader.status();
        let bake_status = self.gpu.as_ref().and_then(|gpu| lock_gpu(gpu).bake_status());
        let (agent_badges, agent_marks) = {
            let agents = crate::agents::lock(&self.end.agents);
            (agents.badges(Instant::now()), agents.marks(Instant::now()))
        };
        let bubble_scenes_dir = scenery::scenes_dir(&self.options.models_dir);
        let info = UiInfo {
            models_root: Some(&self.options.models_dir),
            scenes_root: Some(&bubble_scenes_dir),
            agents: &agent_badges,
            agent_marks: &agent_marks,
            reload: &reload_status,
            tracking: Some(&tracking_status),
            bake: bake_status.as_ref(),
            lang: self.lang(),
            install_lang: self.install_lang(),
            models: &models,
            model_title: model_titles
                .first()
                .copied()
                .flatten()
                .filter(|_| self.row_visible(0)),
            model_titles: &model_titles,
            model_name: self.auto_ui_row().and_then(|r| self.cast[r].as_ref()).map(|c| c.shown.name.as_str()),
            outlines: &outlines,
            placements: &placements,
            missing_expressions: &missing_expressions,
            scenes: &scenes,
            scene_title: scene_title.as_deref(),
            unsaved,
            pinned: self.pinned,
            transparent_capable: self
                .presenter
                .as_ref()
                .is_some_and(|presenter| presenter.transparent_capable()),
            workspaces: &workspaces,
            workspace: self.workspace.as_deref(),
            msaa_supported: &self.msaa_supported,
            maximized: window.is_maximized(),
            perf: &perf,
            undo: self.history.can_undo(),
            redo: self.history.can_redo(),
            now: self.started.elapsed().as_secs_f64(),
            suggestions: &self.auto_ui_shown,
        };
        let shell_before = (
            self.shell.left_open,
            self.shell.right_open,
            self.shell.open_card.clone(),
            self.shell.folded.clone(),
            self.shell.tutorial.clone(),
        );
        let mut output = None;
        let floating = self.floating.is_some();
        let full = egui.ctx.run_ui(raw, |ui| {
            output = Some(if floating {
                ui::draw_floating(ui, &mut self.shell, &mut edited, &info)
            } else {
                ui::draw(ui, &mut self.shell, &mut edited, &info)
            });
        });
        egui.state
            .handle_platform_output(&window, full.platform_output);
        if let Some(edge) = self.edge {
            window.set_cursor(CursorIcon::from(edge));
        }
        let pixels_per_point = full.pixels_per_point;
        let jobs = egui.ctx.tessellate(full.shapes, pixels_per_point);
        self.egui = Some(egui);

        if edited != before {
            self.change_source = "panel";
            self.restore(&edited, true);
        }
        let shell_after = (
            self.shell.left_open,
            self.shell.right_open,
            self.shell.open_card.clone(),
            self.shell.folded.clone(),
            self.shell.tutorial.clone(),
        );
        if shell_after != shell_before {
            self.status_dirty = true;
        }
        let output = output?;
        self.solid = output.solid.clone();
        for action in output.actions {
            self.act(action, &window);
        }

        // The viewport in physical pixels, inside the surface.
        let (surface_width, surface_height) = self
            .presenter
            .as_ref()
            .map_or((0, 0), |presenter| presenter.size());
        let rect = output.viewport;
        let to_px = |value: f32, limit: u32| ((value * pixels_per_point).round().max(0.0) as u32).min(limit);
        let x = to_px(rect.left(), surface_width);
        let y = to_px(rect.top(), surface_height);
        let right = to_px(rect.right(), surface_width).max(x);
        let bottom = to_px(rect.bottom(), surface_height).max(y);
        let viewport = [x, y, right - x, bottom - y];
        // The picture output's proportions (bars around the 3D area).
        let viewport = self.output_canvas().map_or(viewport, |canvas| crate::output::fit(viewport, canvas));
        if viewport != self.viewport {
            self.viewport = viewport;
            self.status_dirty = true;
        }

        self.pending_textures.append(full.textures_delta);
        Some(UiFrame {
            jobs,
            textures: std::mem::take(&mut self.pending_textures),
            screen: egui_wgpu::ScreenDescriptor {
                size_in_pixels: [surface_width.max(1), surface_height.max(1)],
                pixels_per_point,
            },
        })
    }

    fn act(&mut self, action: Action, window: &Window) {
        match action.clone() {
            Action::FixView => {
                let request = control::ViewRequest {
                    patch: control::ViewPatch { fixed: Some(true), ..Default::default() },
                    ..Default::default()
                };
                if let Err(error) = self.view_request(&request) {
                    self.notice(error);
                }
                self.status_dirty = true;
            }
            Action::RecallView(name) => {
                let request = control::ViewRequest { recall: Some(name.clone()), ..Default::default() };
                if let Err(error) = self.view_request(&request) {
                    self.notice(error);
                }
                self.status_dirty = true;
            }
            Action::ViewRig(name, on) => {
                let mut target = self.snapshot();
                let on_now = target.camera.shot.as_ref().is_some_and(|shot| shot.name == name);
                if !on && on_now {
                    // Its light is on: take it off before forgetting it.
                    target.leave_shot();
                }
                let captured = target.capture_rig();
                if let Some(saved) = target.camera.views.get_mut(&name) {
                    let lights = saved.rig.as_ref().map(|rig| rig.lights.clone()).unwrap_or_default();
                    saved.rig = on.then(|| settings::ShotRig { lights, ..captured });
                }
                self.restore(&target, false);
                self.status_dirty = true;
            }
            Action::SaveView(name) => {
                let request = control::ViewRequest { save: Some(name.clone()), ..Default::default() };
                let saved = fill(self.strings().view_saved, name.trim());
                match self.view_request(&request) {
                    Ok(_) => self.notice(saved),
                    Err(error) => self.notice(error),
                }
                self.status_dirty = true;
            }
            Action::Tracking(request) => self.track(request),
            Action::Suggestion(request) => {
                let returning = matches!(request, crate::control::SuggestionRequest::ReturnToChat);
                if returning && self.injecting {
                    return;
                }
                let chat = matches!(request, crate::control::SuggestionRequest::Chat { .. });
                let reply = self.suggestion_request(request);
                if reply.status != 200 {
                    if returning {
                        self.shell.auto_ui.chat_return_unavailable();
                    }
                    eprintln!("warning: suggestion: {}", reply.body["error"].as_str().unwrap_or("refused"));
                } else if chat {
                    self.shell.auto_ui.confirm_chat_handoff();
                }
            }
            Action::Bake(request) => {
                if let Some(gpu) = &self.gpu {
                    lock_gpu(gpu).bake_request(request);
                }
            }
            Action::Minimize => window.set_minimized(true),
            Action::ToggleMaximize => window.set_maximized(!window.is_maximized()),
            Action::Close => self.close_button(),
            Action::Reload => self.reload(),
            Action::CloseNow => self.quit = true,
            Action::Transparent(on) => {
                if on {
                    self.enter_floating();
                } else {
                    self.leave_floating();
                }
            }
            Action::Pin(on) => self.set_pinned(on),
            Action::FloatingPanel(on) => {
                self.shell.floating_panel = on;
                self.status_dirty = true;
            }
            Action::SaveAndClose => {
                match self.workspace.clone() {
                    Some(folder) => self.save_workspace(Path::new(&folder)),
                    // No folder yet: ask for one first.
                    None => self.act(Action::NewWorkspace, window),
                }
                if !self.unsaved() {
                    self.quit = true;
                } else if self.injecting {
                    // Test input: the folder window was not opened.
                } else {
                    self.notice(self.strings().unsaved_tip);
                }
            }
            Action::DragWindow => {
                if self.injecting {
                    // Injected input only shows that the window would move.
                    self.note_window_drag("move".to_string());
                } else {
                    // The system takes over the drag and keeps the button
                    // release.
                    let _ = window.drag_window();
                }
                // Tell egui the button is up.
                self.release_egui_pointer();
            }
            Action::Undo => {
                if self.undo().is_err() {
                    self.notice(self.strings().notice_nothing_to_undo);
                }
            }
            Action::Redo => {
                if self.redo().is_err() {
                    self.notice(self.strings().notice_nothing_to_redo);
                }
            }
            Action::LoadWorkspace(folder) => {
                let _ = self.load_workspace(Path::new(&folder));
            }
            Action::ImportModel(row) => {
                if self.injecting {
                    self.note_window_drag("dialog-import".to_string());
                    return;
                }
                // The system's own file window; it blocks this loop until
                // it closes.
                let picked = rfd::FileDialog::new()
                    .set_title(self.strings().add_from_file)
                    .add_filter("VRM", &["vrm"])
                    .set_parent(window)
                    .pick_file();
                if let Some(path) = picked {
                    match self.import_model(&path, row) {
                        Ok(_) => {}
                        Err(error) => {
                            eprintln!("warning: cannot add {}: {error}", path.display());
                            self.notice(error.clone());
                            self.last_error = Some(error);
                        }
                    }
                }
            }
            Action::OpenFolder | Action::NewWorkspace => {
                let new = action == Action::NewWorkspace;
                if self.injecting {
                    // Test input never opens a system window; it shows that
                    // the dialog would open.
                    self.note_window_drag(if new { "dialog-new" } else { "dialog-open" }.to_string());
                    return;
                }
                let s = self.strings();
                let start = self
                    .workspace
                    .as_deref()
                    .and_then(|folder| Path::new(folder).parent().map(Path::to_path_buf))
                    .unwrap_or_else(|| self.workspaces_dir.clone());
                // The system's own folder window; it blocks this loop (and the
                // picture) until it closes.
                let picked = rfd::FileDialog::new()
                    .set_title(if new { s.dialog_new } else { s.dialog_open })
                    .set_directory(&start)
                    .set_parent(window)
                    .pick_folder();
                self.stats.restart();
                if let Some(folder) = picked {
                    if settings::is_workspace(&folder) {
                        let _ = self.load_workspace(&folder);
                    } else {
                        // A folder without settings becomes a workspace with
                        // the current state.
                        self.save_workspace(&folder);
                    }
                }
            }
            Action::SaveWorkspace => {
                if let Some(folder) = self.workspace.clone() {
                    self.save_workspace(Path::new(&folder));
                }
            }
            Action::RefreshLists => {
                self.refresh_workspaces();
                self.refresh_models();
                self.scenes = scenery::scan_scenes(&scenery::scenes_dir(&self.options.models_dir));
                self.notice(self.strings().notice_refreshed);
            }
            Action::ResetSprings(index) => {
                if let Some(Some(Cast { anim: Some(anim), .. })) = self.cast.get_mut(index) {
                    anim.reset_springs();
                }
            }
            Action::Copy => self.copy_card(false),
            Action::Paste => self.paste_card(),
            Action::Cut => self.copy_card(true),
        }
    }

    /// Switch to the workspace in a folder: one undo step.
    fn load_workspace(&mut self, folder: &Path) -> Res<String> {
        let name = settings::workspace_name(&folder.display().to_string());
        match settings::load_workspace_folder(folder) {
            Ok(mut loaded) => {
                loaded.language = self.settings.language.clone();
                if loaded.flow.is_none() {
                    loaded.flow = Some(self.default_flow(folder));
                }
                self.commit(true);
                self.failed_models.clear();
                self.restore(&loaded, false);
                self.change_source = "workspace";
                self.commit(true);
                self.remember_workspace(folder);
                self.saved_state = self.snapshot();
                self.notice(fill(self.strings().notice_switched, &name));
                self.status_dirty = true;
                Ok(format!("switched to {name}"))
            }
            Err(error) => {
                eprintln!("warning: {error}");
                self.notice(fill(self.strings().notice_cannot_open, &name));
                self.last_error = Some(error.clone());
                self.status_dirty = true;
                Err(error)
            }
        }
    }

    /// Whether the workspace has changes that are not saved. The interface
    /// language is not part of a workspace.
    fn unsaved(&self) -> bool {
        let mut now = self.snapshot();
        let mut saved = self.saved_state.clone();
        now.language.clear();
        saved.language.clear();
        now.workspace = None;
        saved.workspace = None;
        now != saved
    }

    // -- Transparent mode -----------------------------------------------------

    /// Keep the window above the others, or not (both modes).
    fn set_pinned(&mut self, on: bool) {
        self.pinned = on;
        if let Some(window) = &self.window {
            window.set_window_level(if on {
                winit::window::WindowLevel::AlwaysOnTop
            } else {
                winit::window::WindowLevel::Normal
            });
        }
        self.status_dirty = true;
    }

    /// Show only the characters, on a transparent background, in a window
    /// that wraps them.
    fn enter_floating(&mut self) {
        if self.floating.is_some() {
            return;
        }
        // The tutorial's last step is entering transparent mode, where its
        // card is not shown: that ends it.
        self.shell.tutorial = None;
        let capable = self.presenter.as_ref().is_some_and(|p| p.transparent_capable());
        let Some(window) = self.window.clone() else { return };
        if !capable {
            self.notice(self.strings().transparent_unsupported);
            return;
        }
        let scale = window.scale_factor();
        let was_maximized = window.is_maximized();
        let [vx, vy, vw, vh] = self.viewport;
        // The characters keep their size on screen.
        let points_per_metre = self.camera.map(|camera| 1.0 / camera.metres_per_pixel(vh.max(1)) as f64 / scale);
        let outer = window.outer_position().unwrap_or_default();
        let centre = (
            outer.x as f64 + vx as f64 + vw as f64 / 2.0,
            outer.y as f64 + vy as f64 + vh as f64 / 2.0,
        );
        // Where they are and how big come from the normal window (left
        // where transparent mode last ended, a maximised or zoomed-in view):
        // never a broken start. The picture fits in the work area of the
        // monitor there, all of it on that monitor.
        let picture = match (self.framing, self.camera) {
            (Some(subject), Some(camera)) => picture_metres(&subject, camera.right, camera.up),
            _ => (1.0, 1.0),
        };
        let (points_per_metre, centre) =
            float_start(points_per_metre, centre, picture, scale, work_area_at(&window, centre));
        self.floating = Some(Floating {
            centre,
            normal_size: window.inner_size().to_logical(scale),
            normal_centre: ((vx as f64 + vw as f64 / 2.0) / scale, (vy as f64 + vh as f64 / 2.0) / scale),
            was_maximized,
            normal_view: self.view,
            panels: (self.shell.left_open, self.shell.right_open),
            points_per_metre,
            move_from: None,
            full: (0.0, 0.0),
            shown: None,
        });
        if was_maximized {
            window.set_maximized(false);
        }
        window.set_min_inner_size(Some(LogicalSize::new(24.0, 24.0)));
        // The automatic framing fills the window, which follows the
        // characters: no zoom or pan of the view itself.
        self.view.distance = 1.0;
        self.view.pan = glam::Vec3::ZERO;
        self.view.preset = Preset::Body;
        self.shell.floating_menu = None;
        self.shell.floating_panel = false;
        self.shell.close_prompt = false;
        if let Some(gpu) = &self.gpu {
            lock_gpu(gpu).transparent = true;
        }
        self.sync_flow();
        self.arrange();
        self.framing = None;
        self.status_dirty = true;
    }

    /// The view to draw with. In transparent mode the characters keep their
    /// size on screen (`points_per_metre`) whatever the window's size: the
    /// window grows and shrinks in steps, and the automatic framing alone
    /// would zoom with it.
    fn floating_view(&self) -> View {
        let mut view = self.view;
        let (Some(floating), Some(subject), Some(window)) = (&self.floating, self.framing, &self.window) else {
            return view;
        };
        // The whole picture, of which the window may show only a part.
        let [vw, vh] = self.floating_crop().map_or([self.viewport[2], self.viewport[3]], |crop| crop.full);
        view.distance = 1.0;
        let Ok(auto) = crate::camera::camera(&subject, &view, vw.max(1), vh.max(1)) else {
            return self.view;
        };
        // Metres per pixel wanted, and the distance that gives it.
        let metres = 1.0 / (floating.points_per_metre * window.scale_factor()) as f32;
        let distance = metres * vh.max(1) as f32 / (2.0 * (auto.fov_y * 0.5).tan());
        view.distance = (distance / auto.distance.max(1e-6)).clamp(crate::camera::MIN_DISTANCE, crate::camera::MAX_DISTANCE);
        view
    }

    /// Back to the normal window, with the characters where they are now
    /// on the desktop.
    fn leave_floating(&mut self) {
        let Some(floating) = self.floating.take() else { return };
        let Some(window) = self.window.clone() else { return };
        if let Some(gpu) = &self.gpu {
            lock_gpu(gpu).transparent = false;
        }
        let _ = window.set_cursor_hittest(true);
        self.hit = true;
        // Where the characters are on the desktop (physical).
        let centre = floating.centre;
        let placed = place_normal_window(&window, centre, floating.normal_size, floating.normal_centre);
        let _ = window.request_inner_size(placed.1);
        window.set_outer_position(placed.0);
        window.set_min_inner_size(Some(LogicalSize::new(560.0, 360.0)));
        if floating.was_maximized {
            window.set_maximized(true);
        }
        self.view = floating.normal_view;
        self.sync_flow();
        (self.shell.left_open, self.shell.right_open) = floating.panels;
        self.shell.floating_menu = None;
        self.shell.floating_panel = false;
        self.arrange();
        self.framing = None;
        self.status_dirty = true;
    }

    /// Transparent mode, every frame: size the window around the
    /// characters (their box as seen from the camera, with a margin; room
    /// for the menu or the panel on the right), keeping the characters where
    /// they are on the desktop; and decide whether the window takes the
    /// mouse where the cursor is.
    fn float_window(&mut self) -> bool {
        let Some(window) = self.window.clone() else { return false };
        let (Some(floating), Some(subject), Some(camera)) = (&self.floating, self.framing, self.camera) else {
            return false;
        };
        let scale = window.scale_factor();
        let (metres_w, metres_h) = picture_metres(&subject, camera.right, camera.up);
        let ppm = floating.points_per_metre;
        let view_w = (metres_w * ppm).max(48.0);
        let view_h = (metres_h * ppm).max(48.0);
        let (extra, tall) = if self.shell.floating_panel {
            (ui::FLOATING_PANEL as f64, ui::FLOATING_MENU.y as f64)
        } else if self.shell.close_prompt {
            (ui::FLOATING_PROMPT.x as f64, ui::FLOATING_PROMPT.y as f64)
        } else if self.shell.floating_menu.is_some() {
            (ui::FLOATING_MENU.x as f64, ui::FLOATING_MENU.y as f64)
        } else {
            (0.0, 0.0)
        };
        let height = view_h.max(tall);
        // What the picture needs (physical) ...
        let need = ((view_w * scale).max(24.0), (height * scale).max(24.0));
        let extra = (extra * scale).round();
        // ... and what the window has for it now. The size changes only when
        // the characters no longer fit or there is a lot of room to spare,
        // and then in whole steps: idle motion and springs change the box a
        // little every frame, and resizing every frame made the window
        // shake and flash (each resize shows the composition surface before
        // the next picture arrives).
        //
        // The picture may be bigger than the window: where it reaches past
        // the desktop's edge the window stops there and shows only the part
        // on the desktop (`float_rect`), drawn with an off-centre projection,
        // so the characters keep their size and place.
        let have = if floating.full.0 > 0.0 {
            floating.full
        } else {
            let now = window.inner_size();
            ((now.width as f64 - extra).max(0.0), now.height as f64)
        };
        let fits = |have: f64, need: f64| have >= need && have <= need + 2.0 * FLOAT_STEP;
        let stepped = |need: f64| ((need + FLOAT_STEP / 2.0) / FLOAT_STEP).ceil() * FLOAT_STEP;
        // Not while the window is being dragged; only bigger while the view
        // is (a change of size is a change of the window's place on the
        // desktop under the cursor, and it costs a frame's time).
        let full = if floating.move_from.is_some() {
            have
        } else if self.pointer.dragging() {
            (
                if need.0 > have.0 { stepped(need.0) } else { have.0 },
                if need.1 > have.1 { stepped(need.1) } else { have.1 },
            )
        } else {
            (
                if fits(have.0, need.0) { have.0 } else { stepped(need.0) },
                if fits(have.1, need.1) { have.1 } else { stepped(need.1) },
            )
        };
        if let Some(floating) = self.floating.as_mut() {
            floating.full = full;
        }
        let resized = self.place_floating(&window, extra as u32);
        let Some(floating) = &self.floating else { return resized };

        // Click-through: the window takes the mouse only over a character
        // (the picture's alpha under the cursor) or over the interface.
        let cursor = if self.injected_pointer || cfg!(not(target_os = "windows")) {
            self.pointer.position
        } else {
            global_cursor().and_then(|(x, y)| {
                let inner = window.inner_position().ok()?;
                Some(PhysicalPosition::new((x - inner.x) as f64, (y - inner.y) as f64))
            })
        }
        .or(self.pointer.position);
        let over_ui = cursor.is_some_and(|c| {
            let p = egui::pos2((c.x / scale) as f32, (c.y / scale) as f32);
            self.solid.iter().any(|r| r.contains(p))
        });
        let over_character = cursor.is_some_and(|c| self.in_viewport(c))
            && self
                .gpu
                .as_ref()
                .and_then(|gpu| lock_gpu(gpu).probe_alpha)
                .is_some_and(|a| a > 16);
        // The close prompt does not take the whole window: only the card
        // (in `solid`) and the characters take the mouse.
        let busy = self.pointer.dragging() || floating.move_from.is_some();
        let hit = over_ui || over_character || busy || cfg!(not(target_os = "windows"));
        if hit != self.hit {
            self.hit = hit;
            if !self.injected_pointer {
                let _ = window.set_cursor_hittest(hit);
            }
            self.status_dirty = true;
        }
        resized
    }

    /// Put the transparent window around its picture (`Floating::full` at
    /// `Floating::centre`), inside the desktop, with `extra` pixels on the
    /// right for the menu or the panel. Only calls the system when the place
    /// or the size changes. True when the size changed (this frame's
    /// picture was made for the old size).
    fn place_floating(&mut self, window: &Window, extra: u32) -> bool {
        let desktop = desktop_bounds(window);
        let Some(floating) = self.floating.as_mut() else { return false };
        if floating.full.0 <= 0.0 {
            return false;
        }
        let place = window.inner_position().ok().map(|p| (p.x, p.y));
        // The first place: the whole picture on the work area there (the
        // start was checked with the picture's size before it was rounded
        // up to whole steps).
        if floating.shown.is_none()
            && let Some([l, t, r, b]) = work_area_at(window, floating.centre)
        {
            let keep = |c: f64, lo: i32, hi: i32, size: f64| {
                let (lo, hi) = (lo as f64, hi as f64);
                if size >= hi - lo { c } else { c.clamp(lo + size / 2.0, hi - size / 2.0) }
            };
            let (w, h) = (floating.full.0 + extra as f64, floating.full.1);
            // (The menu or panel on the right counts with the picture.)
            let x = keep(floating.centre.0 + extra as f64 / 2.0, l, r, w) - extra as f64 / 2.0;
            floating.centre = (x, keep(floating.centre.1, t, b, h));
        }
        // Moved by something else (the system, a tool): the characters went
        // with the window.
        if let (Some(shown), Some((x, y)), None) = (floating.shown, place, floating.move_from)
            && (x, y) != (shown.x, shown.y)
        {
            floating.centre.0 += (x - shown.x) as f64;
            floating.centre.1 += (y - shown.y) as f64;
        }
        let rect = float_rect(floating.centre, floating.full, desktop, extra);
        let size = (rect.width + extra, rect.height);
        let now = window.inner_size();
        let resized = (now.width, now.height) != size;
        if resized || place != Some((rect.x, rect.y)) {
            set_window_rect(window, rect.x, rect.y, size.0, size.1);
            self.status_dirty = true;
        }
        if floating.shown != Some(rect) {
            floating.shown = Some(rect);
            self.status_dirty = true;
        }
        resized
    }

    /// A cursor position during a drag, inside the window as it was when the
    /// drag started. In transparent mode the window may move or change size
    /// under the cursor during a drag; positions inside the window then
    /// jump by that much, and so did the turn of the view. Test input is
    /// already given that way.
    fn steady_position(&mut self, position: PhysicalPosition<f64>) -> PhysicalPosition<f64> {
        let now = self.window.as_ref().and_then(|w| w.inner_position().ok()).map(|p| (p.x, p.y));
        let (true, false, Some(now)) = (self.floating.is_some(), self.injecting, now) else {
            self.drag_origin = None;
            return position;
        };
        let origin = *self.drag_origin.get_or_insert(now);
        PhysicalPosition::new(position.x + (now.0 - origin.0) as f64, position.y + (now.1 - origin.1) as f64)
    }

    /// Note this frame for `GET /api/window/frames` (the last 1200).
    fn trace_frame(&mut self, resized: bool) {
        let now = Instant::now();
        let dt = self.trace_last.map_or(0.0, |last| (now - last).as_secs_f64() * 1000.0);
        self.trace_last = Some(now);
        let window = self.window.as_ref().map_or([0; 4], |w| {
            let p = w.inner_position().unwrap_or_default();
            let s = w.inner_size();
            [p.x, p.y, s.width as i32, s.height as i32]
        });
        if self.frame_trace.len() >= 1200 {
            self.frame_trace.pop_front();
        }
        self.frame_trace.push_back(control::FrameRecord {
            t_ms: (now - self.trace_start).as_secs_f64() * 1000.0,
            dt_ms: dt,
            window,
            centre: self.floating.as_ref().map(|f| [f.centre.0, f.centre.1]),
            yaw: self.view.yaw_degrees,
            pitch: self.view.pitch_degrees,
            dragging: self.pointer.dragging() || self.floating.as_ref().is_some_and(|f| f.move_from.is_some()),
            resized,
        });
    }

    /// The part of the transparent window's picture the window shows, when
    /// it is not all of it (the window stops at the desktop's edge).
    fn floating_crop(&self) -> Option<crate::camera::Crop> {
        let floating = self.floating.as_ref()?;
        let shown = floating.shown?;
        let full = [floating.full.0.round() as u32, floating.full.1.round() as u32];
        (shown.at != [0, 0] || [shown.width, shown.height] != full).then_some(crate::camera::Crop { full, at: shown.at })
    }

    /// The 3D-area pixel under the cursor, for the alpha probe (transparent
    /// mode only).
    fn probe_point(&self) -> Option<(u32, u32)> {
        self.floating.as_ref()?;
        let window = self.window.as_ref()?;
        let cursor = if self.injected_pointer || cfg!(not(target_os = "windows")) {
            self.pointer.position?
        } else {
            let (x, y) = global_cursor()?;
            let inner = window.inner_position().ok()?;
            PhysicalPosition::new((x - inner.x) as f64, (y - inner.y) as f64)
        };
        let [vx, vy, vw, vh] = self.viewport;
        let (px, py) = (cursor.x - vx as f64, cursor.y - vy as f64);
        (px >= 0.0 && py >= 0.0 && px < vw as f64 && py < vh as f64).then_some((px as u32, py as u32))
    }

    /// Transparent mode's own mouse: middle drag moves the window, right
    /// click opens the menu, the wheel resizes the characters. True when
    /// the event was used here.
    fn floating_input(&mut self, event: &WindowEvent) -> bool {
        let Some(window) = self.window.clone() else { return false };
        let scale = window.scale_factor();
        let over_ui = self.pointer.position.is_some_and(|c| {
            let p = egui::pos2((c.x / scale) as f32, (c.y / scale) as f32);
            self.solid.iter().any(|r| r.contains(p))
        });
        let injecting = self.injecting;
        let inner = window.inner_position().map(|p| (p.x as f64, p.y as f64)).unwrap_or_default();
        // The cursor on the desktop: the system's for real input; injected
        // positions are inside the window where it was when the button
        // went down (as a person's cursor moves on the desktop).
        let on_desktop = |position: PhysicalPosition<f64>, start: Option<FloatMove>| {
            let real = (!injecting).then(global_cursor).flatten().map(|(x, y)| (x as f64, y as f64));
            let base = start.map_or(inner, |s| s.inner);
            real.unwrap_or((base.0 + position.x, base.1 + position.y))
        };
        let moves_window = !injecting || self.inject_moves_window;
        let Some(floating) = self.floating.as_mut() else { return false };
        match event {
            WindowEvent::MouseInput { state, button: MouseButton::Middle, .. } if !over_ui => {
                floating.move_from = match (*state == ElementState::Pressed, self.pointer.position) {
                    (true, Some(at)) => Some(FloatMove { cursor: on_desktop(at, None), centre: floating.centre, inner }),
                    _ => None,
                };
                true
            }
            WindowEvent::CursorMoved { position, .. } if floating.move_from.is_some() => {
                if moves_window && let Some(start) = floating.move_from {
                    // The centre follows the cursor's move since the press;
                    // where the window stops at the desktop's edge, only the
                    // part shown changes.
                    let cursor = on_desktop(*position, Some(start));
                    floating.centre = (
                        start.centre.0 + (cursor.0 - start.cursor.0).round(),
                        start.centre.1 + (cursor.1 - start.cursor.1).round(),
                    );
                    let extra = floating.shown.map_or(0, |shown| window.inner_size().width.saturating_sub(shown.width));
                    self.place_floating(&window, extra);
                } else {
                    // Test input: only show that the window would move.
                    self.window_drag = Some("float-move".to_string());
                    self.window_drags += 1;
                }
                self.status_dirty = true;
                true
            }
            WindowEvent::MouseInput { state: ElementState::Pressed, button: MouseButton::Right, .. } if !over_ui => {
                let [vx, vy, vw, vh] = self.viewport;
                let y = self.pointer.position.map_or(vy as f64, |p| p.y);
                let top = (y / scale).min((vy + vh) as f64 / scale - ui::FLOATING_MENU.y as f64).max(0.0);
                self.shell.floating_menu = Some(egui::pos2(((vx + vw) as f64 / scale) as f32 + 4.0, top as f32));
                self.shell.floating_menu_new = true;
                self.status_dirty = true;
                true
            }
            WindowEvent::MouseWheel { delta, .. } if !over_ui => {
                let notches = match delta {
                    MouseScrollDelta::LineDelta(_, lines) => *lines as f64,
                    MouseScrollDelta::PixelDelta(pixels) => pixels.y / PIXELS_PER_NOTCH,
                };
                floating.points_per_metre = (floating.points_per_metre * 1.1f64.powf(notches)).clamp(30.0, 3000.0);
                self.status_dirty = true;
                true
            }
            _ => false,
        }
    }

    /// Alt + left drag on a character moves it on the ground (Shift keeps
    /// to the main direction of the drag). True when the event was used.
    fn character_drag_input(&mut self, event: &WindowEvent, egui_wants: bool) -> bool {
        match event {
            WindowEvent::MouseInput { state: ElementState::Pressed, button: MouseButton::Left, .. }
                if self.modifiers.alt_key() && !egui_wants =>
            {
                let Some(at) = self.pointer.position.filter(|p| self.in_viewport(*p)) else {
                    return false;
                };
                let (Some(camera), Some(row)) = (self.camera, self.pick_character(at)) else {
                    return false;
                };
                let (Some(start), Some(placement)) =
                    (self.cast[row].as_ref().map(|cast| cast.offset), self.placement_of(row))
                else {
                    return false;
                };
                self.commit(true);
                self.char_drag = Some(CharDrag { row, camera, from: at, start, placement });
                self.status_dirty = true;
                true
            }
            WindowEvent::CursorMoved { position, .. } if self.char_drag.is_some() => {
                self.pointer.position = Some(*position);
                let Some(drag) = &self.char_drag else { return false };
                let vh = self.viewport[3].max(1);
                let metres = drag.camera.metres_per_pixel(vh) as f64;
                let (mut dx, mut dy) = (position.x - drag.from.x, position.y - drag.from.y);
                if self.modifiers.shift_key() {
                    if dx.abs() >= dy.abs() {
                        dy = 0.0;
                    } else {
                        dx = 0.0;
                    }
                }
                // Across the picture along the camera's right; up the
                // picture away from the camera; both on the ground.
                let flat = |v: Vec3| Vec3::new(v.x, 0.0, v.z).normalize_or_zero();
                let right = flat(drag.camera.right);
                let away = flat(drag.camera.forward);
                let world = drag.start + right * (dx * metres) as f32 + away * (-dy * metres) as f32;
                let (frame, _) = self.scene_frame();
                let local = frame.inverse().transform_point3(world);
                let placement = settings::Placement { x: local.x, z: local.z, ..drag.placement }.clamped();
                let row = drag.row;
                if let Some(character) = self.settings.characters.get_mut(row) {
                    character.placement = Some(placement);
                }
                self.arrange();
                self.change_source = "mouse";
                self.status_dirty = true;
                true
            }
            WindowEvent::MouseInput { state: ElementState::Released, button: MouseButton::Left, .. }
                if self.char_drag.is_some() =>
            {
                self.char_drag = None;
                self.change_source = "mouse";
                self.commit(true);
                self.status_dirty = true;
                true
            }
            _ => false,
        }
    }

    /// The character under a point of the window (physical): the visible
    /// one whose box on screen contains it, the smallest when several do.
    fn pick_character(&self, at: PhysicalPosition<f64>) -> Option<usize> {
        let [vx, vy, vw, vh] = self.viewport;
        let point = egui::pos2((at.x as f32 - vx as f32) / vw.max(1) as f32, (at.y as f32 - vy as f32) / vh.max(1) as f32);
        self.character_screen_bounds(false).into_iter()
            .filter(|(_, rect)| rect.contains(point))
            .min_by(|(_, a), (_, b)| a.area().total_cmp(&b.area()))
            .map(|(row, _)| row)
    }

    /// Unclipped character boxes in normalized viewport coordinates. The
    /// bubble layout also counts a head box: if every corner touches the
    /// body in a close shot, prefer the one that still leaves the face clear.
    fn character_screen_bounds(&self, include_heads: bool) -> Vec<(usize, egui::Rect)> {
        let Some(camera) = self.camera else { return Vec::new() };
        let project = |min: Vec3, max: Vec3| {
            let mut rect = egui::Rect::NOTHING;
            for i in 0..8 {
                let corner = Vec3::new(
                    if i & 1 == 0 { min.x } else { max.x },
                    if i & 2 == 0 { min.y } else { max.y },
                    if i & 4 == 0 { min.z } else { max.z },
                );
                let clip = camera.view_proj * corner.extend(1.0);
                if clip.w <= 1e-4 {
                    continue;
                }
                let ndc = clip.truncate() / clip.w;
                rect.extend_with(egui::pos2(ndc.x * 0.5 + 0.5, 0.5 - ndc.y * 0.5));
            }
            rect
        };
        let mut boxes = Vec::new();
        for (row, cast) in self.cast.iter().enumerate() {
            let Some(cast) = cast else { continue };
            if !self.row_visible(row) { continue; }
            let place = cast.place();
            let subject = cast.shown.gpu_model.subject.transformed(place);
            let rect = project(subject.min, subject.max);
            if rect.is_positive() {
                boxes.push((row, rect));
            }
            if include_heads && let Some(head) = cast.anim.as_ref()
                .and_then(|anim| anim.bone_position(rig::HumanoidBone::Head, &cast.shown.gpu_model, place))
                .or(subject.head)
            {
                let radius = (subject.max.y - subject.min.y) * 0.09;
                let center = head + Vec3::Y * (radius * 0.4);
                let rect = project(center - Vec3::splat(radius), center + Vec3::splat(radius));
                if rect.is_positive() { boxes.push((row, rect)); }
            }
        }
        boxes
    }

    /// The reload button: start a build (the window hands over to the new
    /// version in `poll_reload` once it is done).
    fn reload(&mut self) {
        if !self.reloader.status().available {
            return;
        }
        if let Err(error) = self.reloader.start() {
            self.notice(fill(self.strings().reload_cannot, &error));
        }
        self.status_dirty = true;
    }

    /// Hand over to the new build when it is ready; show a failed build.
    fn poll_reload(&mut self) {
        let status = self.reloader.status();
        if let Some(error) = &status.error
            && self.reload_error.as_ref() != Some(error)
        {
            self.reload_error = Some(error.clone());
            self.notice(fill(self.strings().reload_failed, error));
            self.status_dirty = true;
        }
        if !self.reloader.take_ready() {
            return;
        }
        match self.hand_over() {
            Ok(()) => self.quit = true,
            Err(error) => {
                eprintln!("warning: reload: {error}");
                self.notice(fill(self.strings().reload_cannot, &error));
                self.reloader.fail(error);
            }
        }
        self.status_dirty = true;
    }

    /// Pass a tracking request on, remembering what runs (for the reload).
    fn track(&mut self, request: crate::tracking::Request) {
        use crate::tracking::Request;
        let slot = match &request {
            Request::StartBody { character, .. } | Request::StopBody { character } => Some((true, *character)),
            Request::StartFace { character, .. } | Request::StopFace { character } => Some((false, *character)),
            _ => None,
        };
        if let Some(slot) = slot {
            self.running_tracking.retain(|t| t.slot() != slot);
            if let Some(started) = crate::reload::Tracking::from_request(&request) {
                self.running_tracking.push(started);
            }
        }
        self.tracking.handle(request);
    }

    /// Start the new build with this window's state; it opens in its place.
    fn hand_over(&mut self) -> Res<()> {
        let source = self.reloader.source().ok_or("no source")?.to_path_buf();
        let window = self.window.as_ref().ok_or("no window")?;
        // Transparent mode resizes the window around the characters; the new
        // window opens in the normal mode at the default size.
        let fullscreen = window.fullscreen().is_some();
        let normal = self.floating.is_none() && !fullscreen;
        let maximized = match &self.floating {
            Some(floating) => floating.was_maximized,
            None => !fullscreen && window.is_maximized(),
        };
        let geometry = normal && !maximized;
        let mut state = self.snapshot();
        if let Some(floating) = &self.floating {
            // Transparent mode frames the view itself; the new window enters
            // it again from the normal view.
            let mouse = state.camera.mouse;
            state.camera = CameraSettings::from(&floating.normal_view);
            state.camera.mouse = mouse;
        }
        let resume = crate::reload::Resume {
            state,
            saved: self.saved_state.clone(),
            workspace: self.workspace.clone(),
            pinned: self.pinned,
            fullscreen,
            transparent: self.floating.is_some(),
            overlay: self.shell.overlay,
            open_card: self.shell.open_card.clone(),
            folded: self.shell.folded.iter().cloned().collect(),
            tracking: self.running_tracking.clone(),
            position: window
                .outer_position()
                .ok()
                .filter(|_| geometry)
                .map(|p| [p.x, p.y]),
            size: Some(window.inner_size())
                .filter(|_| geometry)
                .map(|s| [s.width, s.height]),
            maximized,
            port: server::port(),
            left_open: self.shell.left_open,
            right_open: self.shell.right_open,
            right_width: self.shell.right_width,
        };
        let mut args = vec![
            "--models".to_string(),
            self.options.models_dir.display().to_string(),
            "--vsync".to_string(),
            if self.settings.display.vsync { "on" } else { "off" }.to_string(),
        ];
        if !self.options.focus {
            args.extend(["--focus".to_string(), "off".to_string()]);
        }
        crate::reload::launch(&source, &resume, &args)
    }

    /// Close, or ask first when there are unsaved changes.
    /// One step of the chat panel's mouse (`POST /panel/pointer`), as the
    /// same move of the window's own mouse (see `pointer_moved`).
    fn panel_pointer(&mut self, pointer: crate::control::PanelPointer) {
        use crate::control::PanelPointer as P;
        match pointer {
            P::Rotate { dx, dy } => orbit::rotate(&mut self.view, dx, dy),
            P::Light { dx, dy } => orbit::turn_light(&mut self.lighting, dx, dy),
            P::Pan { dx, dy, height } => {
                let Some(camera) = &self.camera else { return };
                // Pixels of the panel's picture, scaled to the window's.
                let scale = self.viewport[3].max(1) as f32 / height.max(1.0);
                orbit::pan(&mut self.view, camera, dx * scale, dy * scale, self.viewport[3].max(1));
            }
            P::Zoom { notches } => orbit::zoom(&mut self.view, notches),
            P::Reset => orbit::reset(&mut self.view),
        }
        // Steps closer together than this are one undo step, as the wheel's.
        self.wheel_until = Some(Instant::now() + WHEEL_MERGE);
        self.change_source = "mouse";
        self.status_dirty = true;
    }

    // -- Auto UI: the suggestion bubbles (src/auto_ui.rs) ---------------------

    /// The character the suggestion cards are about: the first row that is
    /// loaded and shown.
    fn auto_ui_row(&self) -> Option<usize> {
        (0..self.cast.len()).find(|&row| self.cast[row].is_some() && self.row_visible(row))
    }

    /// Read live stage facts and the device names the user explicitly enumerated.
    fn auto_ui_facts(&self) -> crate::auto_ui::Facts {
        use crate::auto_ui::{Character, Facts, Source};
        let row = self.auto_ui_row();
        let character = match row {
            Some(row) => Character::Shown { rigged: self.cast[row].as_ref().is_some_and(|c| c.anim.is_some()) },
            None if self.cast.iter().any(Option::is_some) => Character::Hidden,
            None => Character::None,
        };
        // A worker that runs is not yet tracking: usable motion is frames
        // arriving now.
        let source = |status: Option<&crate::tracking::SourceStatus>| match status {
            Some(st) if st.error.is_some() => Source::Error,
            Some(st) if st.running && !st.waiting && st.fps > 0.0 => Source::Receiving,
            Some(st) if st.running => Source::Waiting,
            _ => Source::Off,
        };
        let tracking = self.tracking.status();
        let tracked = row.unwrap_or(0);
        let hundredths = |value: f32| (value * 100.0).round() as i32;
        let view = &self.view;
        let preset = match view.preset {
            Preset::Body => 0,
            Preset::Face => 1,
            Preset::Fixed(_) => 2,
        };
        Facts {
            loading: self.stage_loading.is_some(),
            character,
            model: row.and_then(|row| self.cast[row].as_ref()).map(|c| c.shown.name.clone()),
            models_available: self.model_entries.len(),
            face: source(tracking.face.get(&tracked)),
            body: match tracking.body.get(&tracked) {
                Some(st) if st.webcam && source(Some(st)) == Source::Receiving && !crate::tracking::slot(tracked).body_is_fresh() => Source::Waiting,
                status => source(status),
            },
            webcam_source: tracking.body.get(&tracked).is_some_and(|st| st.webcam),
            phone_pairing: true,
            // Webcam capture is Media Foundation (src/tracking_capture.rs).
            webcam: cfg!(target_os = "windows"),
            scene: self.stage.as_ref().filter(|_| self.settings.scene.visible).map(|stage| stage.name.clone()),
            props: !self.props.is_empty(),
            scenes_available: self.scenes.len(),
            view: [
                preset,
                hundredths(view.yaw_degrees),
                hundredths(view.pitch_degrees),
                hundredths(view.distance * 10.0),
                hundredths(view.pan.x * 10.0),
                hundredths(view.pan.y * 10.0),
                hundredths(view.pan.z * 10.0),
            ],
            // The one on stage stays in the list: the picker marks it.
            characters: self.model_entries.iter()
                .map(|entry| crate::auto_ui::Named { name: entry.name.clone(), title: entry.title.clone() }).collect(),
            scenes: self.scenes.iter().filter(|name| !self.stage.as_ref().is_some_and(|stage| &stage.name == *name))
                .map(|name| crate::auto_ui::Named {
                    name: name.clone(), title: Path::new(name).file_stem().and_then(|s| s.to_str()).unwrap_or(name).to_owned()
                }).collect(),
            cameras: tracking.cameras.iter().enumerate().map(|(i, name)| crate::auto_ui::Named { name: i.to_string(), title: name.clone() }).collect(),
            pairing: tracking.face.get(&tracked).is_some_and(|face| (face.running || face.error.is_some()) && face.label.starts_with("iFacialMocap")),
        }
    }

    /// Run the suggestion rules, a few times a second (`force`: now), and
    /// publish the list. A handful of comparisons; no drawing, no readback.
    fn auto_ui_tick(&mut self, force: bool) {
        let now = Instant::now();
        if !force && self.auto_ui_checked.is_some_and(|at| now.duration_since(at) < AUTO_UI_EVERY) {
            return;
        }
        self.auto_ui_checked = Some(now);
        let facts = self.auto_ui_facts();
        self.auto_ui.update(&facts, now);
        self.auto_ui_publish();
    }

    /// Save what the rules want remembered, and hand the list to the
    /// control interface and the cards over the 3D view.
    fn auto_ui_publish(&mut self) {
        if self.auto_ui.take_unsaved() {
            self.prefs.auto_ui = self.auto_ui.memory().clone();
            // Another window may have saved since this one read the file:
            // only this part of it is replaced.
            let mut file: Preferences = std::fs::read_to_string(&self.preferences)
                .ok()
                .and_then(|text| serde_json::from_str(&text).ok())
                .unwrap_or_else(|| self.prefs.clone());
            file.auto_ui = self.prefs.auto_ui.clone();
            file.save(&self.preferences);
        }
        let mut snapshot = self.auto_ui.snapshot(self.lang(), self.hidden);
        snapshot.feature_tip = snapshot.enabled && self.feature_tip_until.is_some_and(|until| Instant::now() < until);
        snapshot.chat_available = crate::bubble_chat::lock(&self.end.chat).available(Instant::now());
        let view = egui::Rect::from_min_max(egui::Pos2::ZERO, egui::pos2(1.0, 1.0));
        let boxes = self.character_screen_bounds(true);
        let quantize = |v: f32| (v * 512.0).round() / 512.0;
        snapshot.menu.capture_row = self.auto_ui_row();
        snapshot.menu.primary_actor = snapshot.menu.capture_row.and_then(|row| {
            let (_, body) = boxes.iter().find(|(index, _)| *index == row)?;
            if !body.intersects(view) { return None; }
            let cast = self.cast[row].as_ref()?;
            let projected_bone = |bone| {
                let point = cast.anim.as_ref()?.bone_position(bone, &cast.shown.gpu_model, cast.place())?;
                let clip = self.camera?.view_proj * point.extend(1.0);
                (clip.w > 1e-4).then(|| egui::pos2(0.5 + clip.x / clip.w * 0.5, 0.5 - clip.y / clip.w * 0.5))
            };
            let shoulders = projected_bone(rig::HumanoidBone::LeftUpperArm)
                .zip(projected_bone(rig::HumanoidBone::RightUpperArm))
                .map(|(a, b)| [a.x.min(b.x), (a.y + b.y) * 0.5, a.x.max(b.x)].map(quantize));
            Some(crate::auto_ui::PrimaryActor { bounds: [body.left(), body.top(), body.right(), body.bottom()].map(quantize), shoulders })
        });
        snapshot.menu.avoid = boxes.into_iter().filter_map(|(_, rect)| {
            let rect = rect.intersect(view);
            // Ignore subpixel camera drift when publishing renderer-independent bounds.
            rect.is_positive().then(|| [rect.min.x, rect.min.y, rect.max.x, rect.max.y].map(quantize))
        }).collect();
        // A tracked head nods and turns all the time; the bubbles sized from
        // these boxes kept resizing with it. Keep what was shown until a box
        // moves clearly (2% of the view), e.g. the camera reframes.
        const SLACK: f32 = 0.02;
        let near = |a: &[f32], b: &[f32]| a.len() == b.len() && a.iter().zip(b).all(|(x, y)| (x - y).abs() <= SLACK);
        let shown = &self.auto_ui_shown.menu;
        if snapshot.menu.avoid.len() == shown.avoid.len()
            && snapshot.menu.avoid.iter().zip(&shown.avoid).all(|(a, b)| near(a, b))
        {
            snapshot.menu.avoid = shown.avoid.clone();
        }
        if let (Some(now), Some(was)) = (&mut snapshot.menu.primary_actor, &shown.primary_actor)
            && near(&now.bounds, &was.bounds)
            && match (&now.shoulders, &was.shoulders) {
                (Some(a), Some(b)) => near(a, b),
                (a, b) => a.is_none() && b.is_none(),
            }
        {
            *now = was.clone();
        }
        if snapshot != self.auto_ui_shown {
            self.end.publish_suggestions(snapshot.clone());
            self.auto_ui_shown = snapshot;
        }
    }

    fn control_suggestion(&mut self, request: crate::control::SuggestionRequest) -> crate::control::SuggestionReply {
        use crate::control::SuggestionRequest;
        let changes_menu = matches!(request, SuggestionRequest::ReplaceBubbles { .. });
        let runs_action = matches!(request, SuggestionRequest::Run { from_panel: false, .. });
        let previous = self.auto_ui.revision();
        let reply = self.suggestion_request(request);
        let changed = ["changed", "requested", "starting", "pairing"].iter().any(|key| reply.body.get(key).is_some());
        self.operated_if(reply.status == 200 && (changes_menu && self.auto_ui.revision() != previous || runs_action && changed));
        reply
    }

    /// A click on a suggestion bubble (into a round, back, a leaf's
    /// action), closing one, folding the bubbles away, "show suggestions
    /// again" or the Auto UI switch: from the bubbles over the 3D view,
    /// the chat panel or the control interface. Everything is checked
    /// here, on the window thread, against the menu and the lists of
    /// characters and scenes as they are at this moment.
    fn suggestion_request(&mut self, request: crate::control::SuggestionRequest) -> crate::control::SuggestionReply {
        use crate::control::{SuggestionReply, SuggestionRequest};
        use serde_json::json;
        let now = Instant::now();
        self.auto_ui_tick(true);
        let refused = |refusal: crate::auto_ui::Refusal| (refusal.status(), refusal.message().to_string());
        let outcome = match request {
            SuggestionRequest::Visit { round, revision } => self.auto_ui.visit(&round, revision)
                .map(|()| json!({ "visited": round })).map_err(refused),
            SuggestionRequest::AcknowledgeWelcome { from_panel } => {
                self.auto_ui.acknowledge_welcome(from_panel);
                Ok(json!({ "welcome_seen": true }))
            }
            SuggestionRequest::ReturnToChat => crate::agents::return_to_chat(&self.end.agents, crate::agents::open_chat)
                .map(|()| json!({"opened": true})),
            SuggestionRequest::Chat { text } => crate::bubble_chat::lock(&self.end.chat)
                .offer(&text, now).map(|()| json!({"queued": true})).map_err(|msg| (409, msg.to_string())),
            SuggestionRequest::ReplaceBubbles { revision, options } => self.auto_ui.replace_options(revision, options, now)
                .map(|()| json!({"revision": self.auto_ui.revision()})).map_err(|(code, msg)| (code, msg.to_string())),
            SuggestionRequest::Enable(on) => {
                self.auto_ui.set_enabled(on, now);
                Ok(json!({ "enabled": on }))
            }
            SuggestionRequest::Reset => {
                self.auto_ui.reset(now);
                Ok(json!({ "reset": true }))
            }
            SuggestionRequest::Dismiss { id, revision } => match self.auto_ui.check(&id, revision) {
                Ok(id) => {
                    self.auto_ui.dismiss(id, now);
                    Ok(json!({ "dismissed": id.as_str() }))
                }
                Err(refusal) => Err(refused(refusal)),
            },
            SuggestionRequest::Run { id, revision, choice, from_panel } => match self.auto_ui.check_run(&id, revision) {
                Ok(id) => self.run_suggestion(id, choice.as_deref(), from_panel, now),
                Err(refusal) => Err(refused(refusal)),
            },
            SuggestionRequest::Enter { round, revision } => match self.auto_ui.enter(&round, revision) {
                Ok(()) => {
                    if crate::auto_ui::Id::ALL.iter().any(|id| id.round() == round) {
                        let _ = self.auto_ui.visit(&round, revision);
                    }
                    if round == crate::auto_ui::Id::TrackBody.round() {
                        self.tracking.handle(crate::tracking::Request::ListCameras);
                    }
                    Ok(json!({ "path": self.auto_ui.path() }))
                },
                Err(refusal) => Err(refused(refusal)),
            },
            SuggestionRequest::Back => {
                self.auto_ui.back();
                Ok(json!({ "path": self.auto_ui.path() }))
            }
            SuggestionRequest::Collapse { collapsed, from_panel } => {
                self.auto_ui.set_collapsed(from_panel, collapsed);
                Ok(json!({ "collapsed": collapsed }))
            }
        };
        // What the action changed is part of the answer.
        self.auto_ui_tick(true);
        self.status_dirty = true;
        let suggestions = serde_json::to_value(&self.auto_ui_shown).unwrap_or_default();
        match outcome {
            Ok(mut body) => {
                body["ok"] = json!(true);
                body["suggestions"] = suggestions;
                SuggestionReply { status: 200, body }
            }
            Err((status, error)) => SuggestionReply { status, body: json!({ "error": error, "suggestions": suggestions }) },
        }
    }

    /// Apply explicitly selected bubble actions. Browsing and listing never
    /// starts tracking, changes assets or opens the full settings panel.
    fn run_suggestion(&mut self, id: crate::auto_ui::Id, choice: Option<&str>, from_panel: bool, now: Instant) -> Result<serde_json::Value, (u16, String)> {
        use crate::auto_ui::{FRAMING_BODY, FRAMING_FACE, FRAMING_KEEP, Id};
        use crate::tracking::{BodySource, FaceSource, Request};
        use serde_json::json;
        let row = self.auto_ui_row().unwrap_or(0);
        match (id, choice) {
            (Id::PairPhone, Some("start")) => {
                self.shell.tracking.select_iphone_auto(row);
                self.track(Request::StartFace { character: row, source: FaceSource::Phone(None) });
                self.status_dirty = true;
                Ok(json!({ "row": row, "pairing": { "waiting": true, "pc_address": crate::phone_pair::pc_address(None) } }))
            }
            (Id::PairPhone, Some("stop")) => {
                if !self.tracking.status().face.get(&row).is_some_and(|st| st.running && st.label.starts_with("iFacialMocap")) {
                    return Err((409, "this character is not looking for an iPhone".into()));
                }
                self.track(Request::StopFace { character: row });
                Ok(json!({"row":row, "pairing":{"waiting":false}}))
            }
            (Id::PairPhone, Some(_)) => Err((400, "choose start or stop for iPhone pairing".into())),
            (Id::TrackBody, Some("list")) => {
                self.tracking.handle(Request::ListCameras);
                let status = self.tracking.status();
                if let Some(error) = status.camera_error { return Err((409, error)); }
                let options: Vec<_> = status.cameras.into_iter().enumerate().map(|(i,name)| json!({"name":i.to_string(),"title":name})).collect();
                Ok(json!({ "options": options }))
            }
            (Id::TrackBody, Some("stop")) => {
                if !self.tracking.status().body.get(&row).is_some_and(|st| st.running && st.webcam) {
                    return Err((409, "this character has no running webcam".into()));
                }
                self.track(Request::StopBody { character: row });
                Ok(json!({"row":row, "stopped":true}))
            }
            (Id::TrackBody, Some(camera)) => {
                let old = self.tracking.status();
                let index: usize = camera.parse().map_err(|_| (400, "select a listed webcam".to_owned()))?;
                let name = old.cameras.get(index).ok_or_else(|| (409, "refresh the webcam list".to_owned()))?.clone();
                self.tracking.handle(Request::ListCameras);
                if self.tracking.status().cameras.get(index) != Some(&name) { return Err((409, "the webcam list changed; select again".into())); }
                self.shell.tracking.select_webcam(row);
                self.track(Request::StartBody { character: row, source: BodySource::Camera { index, name: name.clone() } });
                self.status_dirty = true;
                Ok(json!({ "row":row, "camera":name, "starting":true }))
            }
            (Id::PairPhone | Id::TrackBody | Id::AddCharacter | Id::ChangeCharacter | Id::ChangeScene, None) => {
                if !from_panel {
                    self.auto_ui.enter(id.round(), self.auto_ui.revision()).map_err(|err| (err.status(),err.message().into()))?;
                }
                Ok(json!({ "round": id.round() }))
            }
            (Id::AddCharacter | Id::ChangeCharacter, Some(name)) => {
                if !self.model_entries.iter().any(|entry| entry.name == name) {
                    return Err((400, format!("no character named {name} in the list (GET /api/models)")));
                }
                let row = if id == Id::AddCharacter { self.settings.characters.iter().position(|c| c.model.is_none()).unwrap_or(0) } else { row };
                self.commit(true);
                let mut target = self.snapshot();
                let Some(slot) = target.characters.get_mut(row) else {
                    return Err((409, format!("character row {row} does not exist")));
                };
                slot.model = Some(name.to_string());
                slot.visible = true;
                self.failed_models.clear();
                // As choosing a model in the character card does.
                self.restore(&target, true);
                self.change_source = "panel";
                self.commit(true);
                if !self.cast.get(row).and_then(Option::as_ref).is_some_and(|c| c.shown.name == name) {
                    return Err((409, self.last_error.clone().unwrap_or_else(|| format!("{name} could not be loaded"))));
                }
                if id == Id::ChangeCharacter {
                    self.auto_ui.complete(id, now);
                }
                Ok(json!({ "changed": { "character": name }, "row": row }))
            }
            (Id::ChangeScene, Some(name)) => {
                if !self.scenes.iter().any(|scene| scene == name) {
                    return Err((400, format!("no scene named {name} in the list (`scenes` of GET /api/window)")));
                }
                self.commit(true);
                let mut target = self.snapshot();
                target.scene.file = Some(name.to_string());
                target.scene.visible = true;
                self.failed_models.remove(&format!("scene:{name}"));
                self.restore(&target, false);
                self.change_source = "panel";
                self.commit(true);
                // Scene loading is asynchronous. A successful arrival is noticed by
                // the engine; a failed import must leave the picker available to retry.
                if self.stage.as_ref().is_some_and(|stage| stage.name == name) {
                    Ok(json!({ "changed": { "scene": name } }))
                } else if self.stage_loading.as_ref().is_some_and(|(pending, _)| pending == name) {
                    Ok(json!({ "requested": { "scene": name }, "loading": true }))
                } else {
                    Err((409, self.last_error.clone().unwrap_or_else(|| format!("{name} could not be loaded"))))
                }
            }
            // The card over the 3D view and the panel show the choices
            // themselves; asked without one, say what they are.
            (Id::CheckFraming, None) => Ok(json!({ "choices": [FRAMING_BODY, FRAMING_FACE, FRAMING_KEEP] })),
            (Id::CheckFraming, Some(choice)) => {
                let preset = match choice {
                    FRAMING_BODY => Some(Preset::Body),
                    FRAMING_FACE => Some(Preset::Face),
                    FRAMING_KEEP => None,
                    _ => return Err((400, format!("choice must be {FRAMING_BODY}, {FRAMING_FACE} or {FRAMING_KEEP}"))),
                };
                if let Some(preset) = preset {
                    self.commit(true);
                    orbit::set_preset(&mut self.view, preset);
                    self.change_source = "panel";
                    self.commit(true);
                }
                self.auto_ui.complete(id, now);
                Ok(json!({ "changed": { "framing": choice } }))
            }
        }
    }

    /// Bring the window back from the tray (or forward): shown, on the
    /// taskbar, not minimised, in front with the keyboard focus.
    fn show_window(&mut self) {
        self.end.panels.lock().unwrap_or_else(|e| e.into_inner()).managed = false;
        let Some(window) = self.window.clone() else { return };
        if self.hidden {
            crate::tray::cloak(&window, false);
            self.hidden = false;
        }
        window.set_visible(true);
        if window.is_minimized() == Some(true) {
            window.set_minimized(false);
        }
        window.focus_window();
        self.status_dirty = true;
        self.publish();
        window.request_redraw();
    }

    /// Out of sight again, back to the tray icon (the close button of a
    /// window started with `--hidden`). False without a tray icon.
    fn hide_to_tray(&mut self) -> bool {
        let Some(window) = self.window.clone() else { return false };
        if self.tray.is_none() || self.hidden {
            return self.hidden;
        }
        if window.fullscreen().is_some() {
            window.set_fullscreen(None);
        }
        self.hidden = crate::tray::cloak(&window, true);
        self.status_dirty = true;
        self.publish();
        self.hidden
    }

    /// The tray menu's quit: as the close button of a window that is not
    /// in the tray; with unsaved changes the window comes back to ask.
    fn tray_quit(&mut self) {
        if self.unsaved() {
            self.show_window();
            self.request_close();
        } else {
            self.quit = true;
            self.request_redraw();
        }
    }

    /// The window's own close button (and Alt+F4): back to the tray when it
    /// was started there, otherwise close.
    fn close_button(&mut self) {
        if !self.hide_to_tray() {
            self.request_close();
        }
    }

    fn request_close(&mut self) {
        if self.unsaved() {
            self.shell.close_prompt = true;
            self.status_dirty = true;
            if let Some(window) = &self.window {
                window.request_redraw();
            }
        } else {
            self.quit = true;
        }
    }

    /// Decide on the window thread after preceding edits have been applied.
    /// Holding the lease lock commits the close decision before another panel
    /// can register. A failed save leaves the scene open and recoverable.
    fn close_panel_renderer(&mut self) {
        let shared = self.end.panels.clone();
        let mut panels = shared.lock().unwrap_or_else(|e| e.into_inner());
        if !self.hidden || !panels.ready(Instant::now()) { return; }
        if self.unsaved() {
            match settings::save_panel_recovery(&self.workspaces_dir, &self.flow_dir(), self.snapshot()) {
                Ok(folder) => self.remember_workspace(&folder),
                Err(error) => {
                    eprintln!("warning: panel autosave failed: {error}");
                    self.last_error = Some(error);
                    drop(panels);
                    self.show_window();
                    self.request_close();
                    return;
                }
            }
        }
        panels.managed = false;
        self.quit = true;
    }

    fn save_workspace(&mut self, folder: &Path) {
        let name = settings::workspace_name(&folder.display().to_string());
        // Saving somewhere else: relative paths in the workflow follow.
        let old_base = self.flow_dir();
        if !same_folder(&old_base.display().to_string(), &folder.display().to_string())
            && let Some(flow) = self.settings.flow.as_mut()
        {
            animate::rebase_flow(flow, &old_base, folder);
            self.committed.flow = self.settings.flow.clone();
        }
        match settings::save_workspace_folder(folder, &self.snapshot()) {
            Ok(()) => {
                // Saving names the workspace but is not an undo step.
                self.workspace = Some(settings::plain_path(&folder.display().to_string()));
                self.settings.workspace = self.workspace.clone();
                self.committed.workspace = self.workspace.clone();
                self.remember_workspace(folder);
                self.saved_state = self.snapshot();
                self.notice(fill(self.strings().notice_saved, &name));
            }
            Err(error) => {
                eprintln!("warning: {error}");
                self.notice(fill(self.strings().notice_cannot_save, &name));
                self.last_error = Some(error);
            }
        }
        self.status_dirty = true;
    }

    /// Put a folder at the top of the recent list and save the list.
    fn remember_workspace(&mut self, folder: &Path) {
        let path = settings::plain_path(&folder.display().to_string());
        self.prefs.recent.retain(|p| !same_folder(p, &path));
        self.prefs.recent.insert(0, path);
        self.prefs.recent.truncate(RECENT);
        self.prefs.save(&self.preferences);
        self.refresh_workspaces();
    }

    /// The left menu's list: recent folders first, then the folders inside
    /// `workspaces`; only folders that hold a workspace, each once.
    fn refresh_workspaces(&mut self) {
        let mut list: Vec<(String, String)> = Vec::new();
        let in_dir = settings::list_workspaces(&self.workspaces_dir)
            .into_iter()
            .map(|name| self.workspaces_dir.join(name));
        let recent = self.prefs.recent.iter().map(PathBuf::from);
        for folder in recent.chain(in_dir) {
            let path = settings::plain_path(&folder.display().to_string());
            if settings::is_workspace(&folder) && !list.iter().any(|(_, p)| same_folder(p, &path)) {
                list.push((settings::workspace_name(&path), path));
            }
        }
        self.workspaces = list;
    }

    /// A workspace of the left menu by name or path (for the control
    /// interface, which never opens a system dialog).
    fn find_workspace(&self, key: &str) -> Option<PathBuf> {
        self.workspaces
            .iter()
            .find(|(name, path)| name == key || same_folder(path, key))
            .map(|(_, path)| PathBuf::from(path))
    }

    fn release_egui_pointer(&mut self) {
        if let Some(egui) = &mut self.egui {
            let pos = egui
                .ctx
                .input(|i| i.pointer.latest_pos())
                .unwrap_or_default();
            egui.state
                .egui_input_mut()
                .events
                .push(egui::Event::PointerButton {
                    pos,
                    button: egui::PointerButton::Primary,
                    pressed: false,
                    modifiers: egui::Modifiers::default(),
                });
        }
        self.pointer.left = false;
    }

    /// Draw and show one frame.
    fn frame(&mut self) {
        // Test sources given on the command line start once, with the first frame.
        if let Some(path) = self.options.track_video.take() {
            self.track(crate::tracking::Request::StartBody {
                character: 0,
                source: crate::tracking::BodySource::VideoFile(path),
            });
        }
        if let Some(path) = self.options.track_face.take() {
            self.track(crate::tracking::Request::StartFace {
                character: 0,
                source: crate::tracking::FaceSource::Recording(path),
            });
        }
        // After a reload: what was running in the window this one replaced.
        for source in std::mem::take(&mut self.resume_tracking) {
            self.track(source.request());
        }
        self.handle_commands();
        self.sync_shot();
        self.poll_reload();
        self.poll_stage();
        self.poll_streaming();
        self.auto_ui_tick(false);
        // Test input marks the whole frame, including the UI pass that turns
        // a drag on the top bar into a window move, so that nothing it
        // causes reaches the system.
        let injected = !self.input_queue.is_empty();
        if injected {
            self.run_injected();
            self.injecting = true;
            self.last_injected = Some(Instant::now());
        } else if self.injected_pointer && self.last_injected.is_none_or(|at| at.elapsed() > Duration::from_secs(3)) {
            // Back to the real cursor some time after the test input.
            self.injected_pointer = false;
        }
        // Transparent mode: size and place the window first, and the surface
        // with it (without waiting for the resize event), so this frame is
        // laid out and drawn for the size the window has now. (Sizing it
        // after the layout meant either a frame shown stretched or a frame
        // left out: a hitch every time the window changed size.)
        let resized = self.float_window();
        if self.floating.is_some()
            && let (Some(presenter), Some(window)) = (&mut self.presenter, &self.window)
        {
            let size = window.inner_size();
            presenter.resize(size.width, size.height);
        }
        self.trace_frame(resized);
        let ui_started = Instant::now();
        crate::perf::mark_start();
        let ui_frame = self.build_ui();
        self.injecting = false;
        let ui_time = ui_started.elapsed();
        crate::perf::mark("ui");
        self.commit(false);
        crate::perf::mark("commit");
        self.animate();
        crate::perf::mark("animate");
        let probe = self.probe_point();
        if self.quit || self.gpu.is_none() || self.presenter.is_none() {
            if let Some(mut ui_frame) = ui_frame {
                ui_frame.textures.clear();
            }
            return;
        }
        let view = self.floating_view();
        let crop = self.floating_crop();
        let screen_shot = self.screen_camera();
        let canvas = self.output_canvas();
        // A transparent background for the picture output, or transparent mode.
        if let Some(gpu) = &self.gpu {
            let mut gpu = lock_gpu(gpu);
            gpu.transparent = self.floating.is_some() || (gpu.output.settings.active() && gpu.output.settings.transparent);
        }
        let (Some(gpu), Some(presenter)) = (&self.gpu, &mut self.presenter) else {
            return;
        };
        // Waiting for the display happens here or in `present`, never while
        // the shared GPU is locked.
        let mut spent = Spent {
            ui: ui_time,
            ..Spent::default()
        };
        let started = Instant::now();
        let acquired = presenter.acquire();
        spent.acquire = started.elapsed();
        crate::perf::mark("acquire (wait)");
        let frame = match acquired {
            Acquired::Frame(frame) => frame,
            Acquired::Skip(why) => {
                if let Some(ui_frame) = ui_frame {
                    self.pending_textures = ui_frame.textures;
                }
                if self.skipped != Some(why) {
                    self.skipped = Some(why);
                    self.status_dirty = true;
                }
                self.stats.restart();
                if self.status_dirty {
                    self.publish();
                }
                // Do not spin while there is nothing to draw into.
                std::thread::sleep(Duration::from_millis(8));
                return;
            }
        };
        let started = Instant::now();
        let mut models = visible_models(
            self.stage.as_ref(),
            &self.props,
            &self.settings,
            &self.cast,
            self.floating.is_some(),
            self.crowd.as_ref().map(|crowd| &crowd.0),
        );
        // Street traffic (borrowing only that field: the frame changes others).
        if let Some((traffic, _)) = self.traffic.as_ref().filter(|_| self.floating.is_none()) {
            models.extend(traffic.models());
        }
        if let Some(pet) = self.pet.as_ref().filter(|_| self.floating.is_none()) {
            models.push(&pet.gpu_model);
        }
        let post = self.settings.post();
        // Each character model learns its row (its slot for per-character
        // shaders) and its shader: MToon or "PBR 寫實".
        {
            let gpu = lock_gpu(gpu);
            for (row, cast) in self.cast.iter().enumerate() {
                if let Some(cast) = cast {
                    let probe = gpu.probe_light(&cast.shown.gpu_model);
                    gpu.set_character(&cast.shown.gpu_model, row, post.character(row), probe);
                }
            }
            // The crowd and the riders: scene-lit MToon too (not the
            // authored shade colour unlit; see `Gpu::set_crowd_character`).
            if let Some(crowd) = &self.crowd {
                for m in crowd.0.models() {
                    gpu.set_crowd_character(m, post.character(0));
                }
            }
            if let Some((traffic, _)) = &self.traffic {
                for m in traffic.models() {
                    gpu.set_crowd_character(m, post.character(0));
                }
            }
        }
        // Render debug view (crate::debug_view): which one; in the ID views
        // the pixel under the mouse is read back and named in the corner.
        {
            let mut gpu = lock_gpu(gpu);
            let view = self.settings.display.debug_view;
            gpu.debug_view = view;
            // Contact occlusion of the characters and the pet from their
            // bones (render/screen_gi.rs): oriented body parts.
            let floating = self.floating.is_some();
            let capsules = contact_capsules(&self.cast, self.pet.as_ref().filter(|_| !floating).map(|p| &p.pet), |row| {
                shows_row(&self.settings, row, floating)
            });
            let eye = self.camera.as_ref().map_or(Vec3::ZERO, |c| c.eye);
            gpu.set_contact_capsules(Some(capsules), eye);
            if crate::debug_view::picks(view) {
                let [vx, vy, vw, vh] = self.viewport;
                gpu.debug_pick = self.pointer.position.and_then(|c| {
                    let (px, py) = (c.x - vx as f64, c.y - vy as f64);
                    (px >= 0.0 && py >= 0.0 && px < vw as f64 && py < vh as f64).then_some((px as u32, py as u32))
                });
                let label = match (gpu.debug_pick, gpu.debug_pick_value) {
                    (Some(_), Some(bytes)) => {
                        let mut others: Vec<(&str, &render::GpuModel)> = Vec::new();
                        if let Some(crowd) = &self.crowd {
                            others.extend(crowd.0.models().map(|m| ("crowd", m)));
                        }
                        if let Some((traffic, _)) = &self.traffic {
                            others.extend(traffic.models().into_iter().map(|m| ("traffic", m)));
                        }
                        if let Some(pet) = &self.pet {
                            others.push(("pet", &pet.gpu_model));
                        }
                        Some(debug_pick_label(&self.props, &self.cast, &others, view, bytes))
                    }
                    _ => None,
                };
                crate::debug_view::set_pick_label(label);
            } else if gpu.debug_pick.is_some() || gpu.debug_pick_value.is_some() {
                gpu.debug_pick = None;
                gpu.debug_pick_value = None;
                crate::debug_view::set_pick_label(None);
            }
        }
        crate::perf::mark("models");
        let scene = WindowScene {
            post: &post,
            subject: self.framing,
            models,
            probe,
            view: &view,
            light: &self.lighting,
            background: self.settings.display.background,
            stage: stage_look(&self.settings, self.stage.is_some()),
            samples: self.settings.display.samples(),
            viewport: self.viewport,
            crop,
            canvas,
        };
        // The prop screen's picture first (its own submit, before the
        // window frame writes the shared camera uniforms again).
        if let (Some((camera, samples, with_crowd)), Some(subject)) = (screen_shot, &scene.subject)
            && !scene.models.is_empty()
        {
            let crowd = self.crowd.as_ref().map(|crowd| &crowd.0);
            let models: Vec<&render::GpuModel> = scene
                .models
                .iter()
                .copied()
                .filter(|m| with_crowd || !crowd.is_some_and(|c| c.models().any(|c| std::ptr::eq(*m, c))))
                .collect();
            let drawn = lock_gpu(gpu).draw_screen(
                &models,
                subject,
                camera,
                scene.light,
                scene.background,
                samples,
                scene.post,
            );
            self.screen.drawn(drawn);
            crate::perf::mark("screen");
        }
        let drawn = {
            let mut gpu = lock_gpu(gpu);
            match (&mut self.egui, &ui_frame) {
                (Some(egui), Some(ui_frame)) => {
                    let mut paint = EguiPaint {
                        renderer: &mut egui.renderer,
                        frame: ui_frame,
                    };
                    gpu.draw_window(presenter, &frame, &scene, Some(&mut paint))
                }
                _ => gpu.draw_window(presenter, &frame, &scene, None),
            }
        };
        spent.cpu = started.elapsed() + ui_time;
        crate::perf::mark("submit");
        match drawn {
            Ok(report) => {
                let started = Instant::now();
                presenter.present(frame);
                spent.present = started.elapsed();
                crate::perf::mark("present");
                self.camera = report.camera;
                self.report = report;
                let now = (self.snapshot(), self.viewport);
                self.settled = if self.drawn.as_ref() == Some(&now) { self.settled.saturating_add(1) } else { 0 };
                self.drawn = Some(now);
                if self.skipped.take().is_some() {
                    self.status_dirty = true;
                }
            }
            Err(error) => {
                // Dropping the frame gives the surface texture back unshown.
                drop(frame);
                if self.last_error.as_deref() != Some(error.as_str()) {
                    eprintln!("error: {error}");
                    self.last_error = Some(error);
                    self.status_dirty = true;
                }
            }
        }
        if let Some(mut ui_frame) = ui_frame {
            if let Some(egui) = &mut self.egui {
                for id in &ui_frame.textures.free {
                    egui.renderer.free_texture(id);
                }
            }
            // Uploaded in `prepare`, freed above.
            ui_frame.textures.clear();
        }
        #[cfg(feature = "benchmark")]
        crate::perf::trace::frame(spent.acquire, spent.cpu, spent.ui, spent.present, &self.report);
        if self.stats.record(spent) {
            self.update_title();
            self.status_dirty = true;
        }
        if self.status_dirty {
            self.publish();
        }
    }

    // -- Input -----------------------------------------------------------------

    /// Whether a physical position is inside the 3D view and not under a
    /// popup of the interface (a drop-down list, a colour picker).
    fn in_viewport(&self, position: PhysicalPosition<f64>) -> bool {
        let [x, y, w, h] = self.viewport;
        let inside = position.x >= x as f64
            && position.y >= y as f64
            && position.x < (x + w) as f64
            && position.y < (y + h) as f64;
        if !inside {
            return false;
        }
        match &self.egui {
            Some(egui) => {
                let ppp = egui.ctx.pixels_per_point() as f64;
                // The right panel's resize handle reaches a few points into
                // the 3D view (it straddles the panel's edge, or hugs the
                // window's right edge while the panel is closed). It sits on
                // the background layer like the panel, so the layer check
                // below misses it: dragging it would also turn the camera.
                if self.floating.is_none() {
                    let grab = egui.ctx.global_style().interaction.resize_grab_radius_side as f64 * ppp;
                    if position.x >= (x + w) as f64 - grab {
                        return false;
                    }
                }
                let point = egui::pos2((position.x / ppp) as f32, (position.y / ppp) as f32);
                !egui.ctx.layer_id_at(point).is_some_and(|layer| {
                    layer.order != egui::Order::Background
                        && layer.id != ui::perf_overlay_id()
                        && layer.id != ui::agents_overlay_id()
                })
            }
            None => true,
        }
    }

    /// The window edge at a position, when the window can be resized there.
    fn edge_at(&self, position: PhysicalPosition<f64>) -> Option<ResizeDirection> {
        let window = self.window.as_ref()?;
        if window.is_maximized() || window.fullscreen().is_some() {
            return None;
        }
        let size = window.inner_size();
        let band = EDGE * window.scale_factor();
        let left = position.x < band;
        let right = position.x >= size.width as f64 - band;
        let top = position.y < band;
        let bottom = position.y >= size.height as f64 - band;
        Some(match (left, right, top, bottom) {
            (true, _, true, _) => ResizeDirection::NorthWest,
            (_, true, true, _) => ResizeDirection::NorthEast,
            (true, _, _, true) => ResizeDirection::SouthWest,
            (_, true, _, true) => ResizeDirection::SouthEast,
            (true, ..) => ResizeDirection::West,
            (_, true, ..) => ResizeDirection::East,
            (_, _, true, _) => ResizeDirection::North,
            (_, _, _, true) => ResizeDirection::South,
            _ => return None,
        })
    }

    fn pointer_moved(&mut self, position: PhysicalPosition<f64>) {
        if self.trace_input {
            eprintln!(
                "[input] move ({:.0}, {:.0}) left={} middle={} right={}",
                position.x, position.y, self.pointer.left, self.pointer.middle, self.pointer.right
            );
        }
        let Some(previous) = self.pointer.position.replace(position) else {
            return;
        };
        let dx = (position.x - previous.x) as f32;
        let dy = (position.y - previous.y) as f32;
        if dx == 0.0 && dy == 0.0 {
            return;
        }
        let pointer = &self.pointer;
        let moving = pointer.right || pointer.middle || (pointer.left && self.modifiers.shift_key());
        // Logical pixels, so the feel is the same on a high-density display.
        let scale = self
            .window
            .as_ref()
            .map_or(1.0, |window| window.scale_factor()) as f32;
        if moving {
            if let Some(camera) = &self.camera {
                orbit::pan(&mut self.view, camera, dx, dy, self.viewport[3].max(1));
                self.change_source = "mouse";
                self.status_dirty = true;
            }
        } else if pointer.left && self.modifiers.control_key() {
            orbit::turn_light(&mut self.lighting, dx / scale, dy / scale);
            self.change_source = "mouse";
            self.status_dirty = true;
        } else if pointer.left {
            orbit::rotate(&mut self.view, dx / scale, dy / scale);
            self.change_source = "mouse";
            self.status_dirty = true;
        }
    }

    fn pointer_button(&mut self, state: ElementState, button: MouseButton) {
        let down = state == ElementState::Pressed;
        if down {
            // A new drag measures from where the window is now.
            self.drag_origin = None;
        }
        if self.trace_input {
            eprintln!(
                "[input] {button:?} {} at {:?}",
                if down { "down" } else { "up" },
                self.pointer.position.map(|p| (p.x, p.y))
            );
        }
        match button {
            MouseButton::Left => {
                self.pointer.left = down;
                if down && let Some(position) = self.pointer.position {
                    let now = Instant::now();
                    let double = self.pointer.last_left_press.is_some_and(|(when, where_)| {
                        now.duration_since(when) < DOUBLE_CLICK
                            && (position.x - where_.x).abs() < DOUBLE_CLICK_PIXELS
                            && (position.y - where_.y).abs() < DOUBLE_CLICK_PIXELS
                    });
                    if double {
                        orbit::reset(&mut self.view);
                        self.change_source = "mouse";
                        self.status_dirty = true;
                        self.pointer.last_left_press = None;
                    } else {
                        self.pointer.last_left_press = Some((now, position));
                    }
                }
            }
            MouseButton::Middle => self.pointer.middle = down,
            MouseButton::Right => self.pointer.right = down,
            _ => {}
        }
    }

    fn wheel(&mut self, delta: MouseScrollDelta) {
        let notches = match delta {
            MouseScrollDelta::LineDelta(_, lines) => lines,
            MouseScrollDelta::PixelDelta(pixels) => (pixels.y / PIXELS_PER_NOTCH) as f32,
        };
        if self.trace_input {
            eprintln!("[input] wheel {notches:+.2} notches");
        }
        self.zoom_wheel(notches);
    }

    fn zoom_wheel(&mut self, notches: f32) {
        orbit::zoom(&mut self.view, notches);
        self.wheel_until = Some(Instant::now() + WHEEL_MERGE);
        self.change_source = "mouse";
        self.status_dirty = true;
    }

    /// A key press or release, real or injected.
    fn key(&mut self, logical: Key, physical: PhysicalKey, pressed: bool, repeat: bool) {
        if let PhysicalKey::Code(code) = physical {
            // Waiting for the key of a shortcut (shortcuts page).
            if self.shell.capture.is_some() {
                if pressed && !repeat && !is_modifier(code) {
                    self.capture_key(code);
                }
                return;
            }
            // Every key also goes to the workflow (its Key Bind nodes).
            let command = cfg!(target_os = "macos") && self.modifiers.super_key();
            self.flow.input(flow::InputEvent::Key(flow::KeyEvent {
                key: format!("{code:?}"),
                state: if pressed { flow::KeyState::Pressed } else { flow::KeyState::Released },
                repeat,
                modifiers: flow::Modifiers {
                    ctrl: self.modifiers.control_key() || command,
                    shift: self.modifiers.shift_key(),
                    alt: self.modifiers.alt_key(),
                    logo: self.modifiers.super_key() && !command,
                },
            }));
        }
        if !pressed {
            return;
        }
        // An expression shortcut of a character on screen wins over the
        // window's own shortcut on the same key.
        if let PhysicalKey::Code(code) = physical
            && self.expression_key(code)
        {
            return;
        }
        let command = self.modifiers.control_key() || self.modifiers.super_key();
        if command {
            let PhysicalKey::Code(code) = physical else {
                return;
            };
            let window = self.window.clone();
            match code {
                KeyCode::KeyZ if self.modifiers.shift_key() => self.act_key(Action::Redo, &window),
                KeyCode::KeyZ => self.act_key(Action::Undo, &window),
                KeyCode::KeyY => self.act_key(Action::Redo, &window),
                KeyCode::KeyC if !repeat => self.act_key(Action::Copy, &window),
                KeyCode::KeyV if !repeat => self.act_key(Action::Paste, &window),
                KeyCode::KeyX if !repeat => self.act_key(Action::Cut, &window),
                KeyCode::KeyB if !repeat => self.shell.left_open = !self.shell.left_open,
                KeyCode::KeyJ if !repeat => self.shell.right_open = !self.shell.right_open,
                KeyCode::KeyS if !repeat => {
                    let action = if self.workspace.is_some() {
                        Action::SaveWorkspace
                    } else {
                        Action::NewWorkspace
                    };
                    self.act_key(action, &window);
                }
                _ => return,
            }
            self.status_dirty = true;
            return;
        }
        if repeat {
            return;
        }
        match logical.as_ref() {
            Key::Character("1") => orbit::set_preset(&mut self.view, Preset::Body),
            Key::Character("2") => orbit::set_preset(&mut self.view, Preset::Face),
            Key::Character("r" | "R") | Key::Named(NamedKey::Home) => orbit::reset(&mut self.view),
            Key::Character("l" | "L") => self.lighting = Lighting::studio(),
            Key::Character("v" | "V") => {
                let mut target = self.snapshot();
                target.display.vsync = !target.display.vsync;
                self.restore(&target, false);
            }
            Key::Named(NamedKey::ArrowRight | NamedKey::PageDown) => self.step_model(1),
            Key::Named(NamedKey::ArrowLeft | NamedKey::PageUp) => self.step_model(-1),
            Key::Named(NamedKey::F5) => {
                self.reload();
                return;
            }
            Key::Named(NamedKey::F3) => {
                self.shell.overlay = (self.shell.overlay + 1) % 3;
                self.status_dirty = true;
                return;
            }
            // Render debug views (crate::debug_view): next, Shift: back.
            Key::Named(NamedKey::F4) => {
                let mut target = self.snapshot();
                target.display.debug_view = crate::debug_view::step(target.display.debug_view, self.modifiers.shift_key());
                self.restore(&target, false);
            }
            Key::Named(NamedKey::F11) => {
                if let Some(window) = &self.window {
                    let next = match window.fullscreen() {
                        Some(_) => None,
                        None => Some(Fullscreen::Borderless(None)),
                    };
                    window.set_fullscreen(next);
                }
                self.status_dirty = true;
                return;
            }
            Key::Named(NamedKey::Escape) => {
                if let Some(window) = &self.window
                    && window.fullscreen().is_some()
                {
                    window.set_fullscreen(None);
                }
                self.status_dirty = true;
                return;
            }
            _ => return,
        }
        self.change_source = "keyboard";
        self.status_dirty = true;
    }

    fn act_key(&mut self, action: Action, window: &Option<Arc<Window>>) {
        if let Some(window) = window {
            self.act(action, window);
        }
    }

    /// Hand an event to egui. True when egui wants it for itself.
    fn egui_event(&mut self, event: &WindowEvent) -> bool {
        match (&mut self.egui, &self.window) {
            (Some(egui), Some(window)) => egui.state.on_window_event(window, event).consumed,
            _ => false,
        }
    }

    /// Mouse, wheel, focus and modifier events, real or injected. Both go
    /// through here, so a test exercises the same decisions as a person.
    fn input_event(&mut self, event: WindowEvent) {
        // A left press on the window's edge resizes it; nothing else sees it.
        if let WindowEvent::MouseInput {
            state: ElementState::Pressed,
            button: MouseButton::Left,
            ..
        } = &event
            && let Some(direction) = self.edge
            && let Some(window) = self.window.clone()
        {
            if self.injecting {
                // Injected input only shows that the window would resize.
                self.note_window_drag(format!("resize-{}", direction_name(direction)));
            } else {
                let _ = window.drag_resize_window(direction);
            }
            self.release_egui_pointer();
            return;
        }

        let egui_wants = self.egui_event(&event);
        if let WindowEvent::CursorMoved { .. } = &event {
            self.injected_pointer = self.injecting;
        }
        if self.floating.is_some() {
            if let WindowEvent::CursorMoved { position, .. } = &event
                && !self.pointer.dragging()
            {
                self.pointer.position = Some(*position);
            }
            if !egui_wants && self.floating_input(&event) {
                return;
            }
        }
        if self.character_drag_input(&event, egui_wants) {
            return;
        }
        match event {
            WindowEvent::ScaleFactorChanged { .. } => self.status_dirty = true,
            WindowEvent::Focused(false) => {
                // A button released outside the window is never reported,
                // nor is a key: the workflow's shortcuts drop held keys.
                self.pointer = Pointer::default();
                self.flow.input(flow::InputEvent::FocusLost);
                self.shell.capture = None;
            }
            WindowEvent::ModifiersChanged(modifiers) => self.modifiers = modifiers.state(),
            WindowEvent::CursorMoved { position, .. } => {
                let edge = if self.pointer.dragging() {
                    None
                } else {
                    self.edge_at(position)
                };
                if edge.is_none()
                    && self.edge.is_some()
                    && !self.injecting
                    && let Some(window) = &self.window
                {
                    window.set_cursor(CursorIcon::Default);
                }
                self.edge = edge;
                if self.pointer.dragging() {
                    let position = self.steady_position(position);
                    self.pointer_moved(position);
                } else {
                    self.drag_origin = None;
                    self.pointer.position = Some(position);
                }
            }
            WindowEvent::CursorLeft { .. } => {
                if !self.pointer.dragging() {
                    self.pointer.position = None;
                }
                self.edge = None;
            }
            WindowEvent::MouseInput { state, button, .. } => {
                let pressed = state == ElementState::Pressed;
                let in_view = self
                    .pointer
                    .position
                    .is_some_and(|position| self.in_viewport(position));
                // A press starts a 3D drag only inside the viewport; a release
                // always ends one.
                if !pressed || (in_view && !egui_wants && self.settings.camera.mouse) {
                    self.pointer_button(state, button);
                }
            }
            WindowEvent::MouseWheel { delta, .. } => {
                let in_view = self
                    .pointer
                    .position
                    .is_some_and(|position| self.in_viewport(position));
                if in_view && !egui_wants && self.settings.camera.mouse {
                    if cfg!(target_os = "macos")
                        && let MouseScrollDelta::PixelDelta(pixels) = delta
                        && !self.modifiers.control_key()
                    {
                        let scale = self.window.as_ref().map_or(1.0, |window| window.scale_factor());
                        if self.trace_input {
                            eprintln!("[input] precise orbit ({}, {})", pixels.x, pixels.y);
                        }
                        orbit::rotate(&mut self.view, (pixels.x / scale) as f32, (pixels.y / scale) as f32);
                        self.wheel_until = Some(Instant::now() + WHEEL_MERGE);
                        self.change_source = "mouse";
                        self.status_dirty = true;
                    } else {
                        self.wheel(delta);
                    }
                }
            }
            WindowEvent::PinchGesture { delta, .. }
                if cfg!(target_os = "macos")
                    && !egui_wants
                    && self.settings.camera.mouse
                    && self.pointer.position.is_some_and(|position| self.in_viewport(position)) =>
            {
                self.zoom_wheel((delta * 12.0) as f32);
            }
            WindowEvent::KeyboardInput { event, .. } => {
                // Inside a text field the keys edit the text.
                if !self.typing() {
                    self.key(event.logical_key, event.physical_key, event.state.is_pressed(), event.repeat);
                }
            }
            _ => {}
        }
    }

    /// Whether this key, with the modifiers held, is an expression shortcut
    /// of a character row that is drawn.
    fn expression_key(&self, code: KeyCode) -> bool {
        let Some(flow) = self.settings.flow.as_ref() else {
            return false;
        };
        let key = format!("{code:?}");
        animate::shortcuts(flow).iter().any(|s| {
            !s.key.is_empty()
                && s.key.eq_ignore_ascii_case(&key)
                && s.ctrl == self.modifiers.control_key()
                && s.shift == self.modifiers.shift_key()
                && s.alt == self.modifiers.alt_key()
                && self.row_visible(s.group)
        })
    }

    /// The key pressed for the shortcut waiting on the shortcuts page:
    /// stored on its workflow node (one undo step). Esc cancels; Delete or
    /// Backspace clears the key.
    fn capture_key(&mut self, code: KeyCode) {
        let Some(id) = self.shell.capture.take() else {
            return;
        };
        self.status_dirty = true;
        if code == KeyCode::Escape {
            return;
        }
        let clear = matches!(code, KeyCode::Delete | KeyCode::Backspace);
        let mut target = self.snapshot();
        let Some(flow) = target.flow.as_mut() else {
            return;
        };
        let key = if clear { String::new() } else { format!("{code:?}") };
        animate::set_shortcut_param(flow, &id, "key", serde_json::json!(key));
        animate::set_shortcut_param(flow, &id, "ctrl", serde_json::json!(!clear && self.modifiers.control_key()));
        animate::set_shortcut_param(flow, &id, "shift", serde_json::json!(!clear && self.modifiers.shift_key()));
        animate::set_shortcut_param(flow, &id, "alt", serde_json::json!(!clear && self.modifiers.alt_key()));
        self.commit(true);
        self.restore(&target, false);
        self.change_source = "keyboard";
        self.commit(true);
    }

    fn typing(&self) -> bool {
        self.egui
            .as_ref()
            .is_some_and(|egui| egui.ctx.text_edit_focused())
    }

    fn note_window_drag(&mut self, what: String) {
        self.window_drag = Some(what);
        self.window_drags += 1;
        self.status_dirty = true;
    }

    /// Carry out queued test input up to the next frame break.
    fn run_injected(&mut self) {
        self.injecting = true;
        while let Some(step) = self.input_queue.pop_front() {
            let device_id = winit::event::DeviceId::dummy();
            match step {
                InputStep::Frame => break,
                InputStep::Move(x, y) => {
                    if let Some(actor) = &self.input_actor {
                        crate::agents::lock(&self.end.agents).set_cursor(&actor.id, [x as f32, y as f32], Instant::now());
                    }
                    self.input_event(WindowEvent::CursorMoved {
                        device_id,
                        position: PhysicalPosition::new(x, y),
                    })
                }
                InputStep::Button(button, down) => self.input_event(WindowEvent::MouseInput {
                    device_id,
                    state: if down {
                        ElementState::Pressed
                    } else {
                        ElementState::Released
                    },
                    button: match button {
                        control::Button::Left => MouseButton::Left,
                        control::Button::Right => MouseButton::Right,
                        control::Button::Middle => MouseButton::Middle,
                    },
                }),
                InputStep::ScrollPixels(x, y) => self.input_event(WindowEvent::MouseWheel {
                    device_id,
                    delta: MouseScrollDelta::PixelDelta(PhysicalPosition::new(x, y)),
                    phase: winit::event::TouchPhase::Moved,
                }),
                InputStep::Wheel(notches) => self.input_event(WindowEvent::MouseWheel {
                    device_id,
                    delta: MouseScrollDelta::LineDelta(0.0, notches),
                    phase: winit::event::TouchPhase::Moved,
                }),
                InputStep::Modifiers { ctrl, shift, alt } => {
                    let state = modifier_state(ctrl, shift, alt);
                    self.input_event(WindowEvent::ModifiersChanged(state.into()));
                }
                InputStep::KeyState { key, pressed } => {
                    let (logical, code) = key_from_name(&key);
                    if !self.typing() {
                        self.key(logical, PhysicalKey::Code(code), pressed, false);
                    }
                }
                InputStep::Blur => self.input_event(WindowEvent::Focused(false)),
                InputStep::WindowMoves(allow) => self.inject_moves_window = allow,
                InputStep::Key { key, ctrl, shift, alt } => {
                    let held = self.modifiers;
                    let state = held | modifier_state(ctrl, shift, alt);
                    self.input_event(WindowEvent::ModifiersChanged(state.into()));
                    self.inject_key(&key);
                    self.input_event(WindowEvent::ModifiersChanged(held.into()));
                }
            }
        }
        self.injecting = false;
        self.status_dirty = true;
    }

    /// A key press and release: to egui as key events (and text), to the
    /// window's own shortcuts through [`Viewer::key`].
    fn inject_key(&mut self, name: &str) {
        let (logical, code) = key_from_name(name);
        let modifiers = self.modifiers;
        if let Some(egui) = &mut self.egui {
            let egui_modifiers = egui::Modifiers {
                alt: modifiers.alt_key(),
                ctrl: modifiers.control_key(),
                shift: modifiers.shift_key(),
                mac_cmd: false,
                command: modifiers.control_key(),
            };
            let input = egui.state.egui_input_mut();
            if let Some(key) = egui::Key::from_name(name) {
                for pressed in [true, false] {
                    input.events.push(egui::Event::Key {
                        key,
                        physical_key: None,
                        pressed,
                        repeat: false,
                        modifiers: egui_modifiers,
                    });
                }
            }
            if let Key::Character(text) = &logical
                && !modifiers.control_key()
            {
                input.events.push(egui::Event::Text(text.to_string()));
            }
        }
        if !self.typing() {
            self.key(logical.clone(), PhysicalKey::Code(code), true, false);
            self.key(logical, PhysicalKey::Code(code), false, false);
        }
    }
}

/// Windows turns Alt (alone, or with a key that is no menu mnemonic) into
/// the system menu command `SC_KEYMENU`: a beep, and the next key goes to
/// the (absent) menu. Alt+1… are expression shortcuts here, so the window
/// swallows that command; the key events themselves still arrive.
#[cfg(target_os = "windows")]
fn keep_alt_out_of_the_menu(window: &Window) {
    use windows_sys::Win32::Foundation::{HWND, LPARAM, LRESULT, WPARAM};
    use windows_sys::Win32::UI::Shell::{DefSubclassProc, SetWindowSubclass};
    use windows_sys::Win32::UI::WindowsAndMessaging::{SC_KEYMENU, WM_SYSCOMMAND};
    use winit::raw_window_handle::{HasWindowHandle, RawWindowHandle};

    unsafe extern "system" fn procedure(
        hwnd: HWND,
        message: u32,
        wparam: WPARAM,
        lparam: LPARAM,
        _id: usize,
        _data: usize,
    ) -> LRESULT {
        if message == WM_SYSCOMMAND && (wparam & 0xFFF0) as u32 == SC_KEYMENU {
            return 0;
        }
        // SAFETY: passes the message on to the window's own procedure.
        unsafe { DefSubclassProc(hwnd, message, wparam, lparam) }
    }

    if let Ok(handle) = window.window_handle()
        && let RawWindowHandle::Win32(win32) = handle.as_raw()
    {
        // SAFETY: the handle is this live window's; the procedure is a
        // plain function that lives as long as the program.
        unsafe {
            SetWindowSubclass(win32.hwnd.get() as HWND, Some(procedure), 1, 0);
        }
    }
}

/// Move and resize the window in one step (physical pixels; the window has
/// no frame, so this is also its inner area). Two separate calls showed the
/// characters jump between them.
#[cfg(target_os = "windows")]
fn set_window_rect(window: &Window, x: i32, y: i32, width: u32, height: u32) {
    use winit::raw_window_handle::{HasWindowHandle, RawWindowHandle};
    use windows_sys::Win32::UI::WindowsAndMessaging::{
        SWP_NOACTIVATE, SWP_NOOWNERZORDER, SWP_NOZORDER, SetWindowPos,
    };
    if let Ok(handle) = window.window_handle()
        && let RawWindowHandle::Win32(win32) = handle.as_raw()
    {
        // SAFETY: the handle is this live window's; SetWindowPos only reads
        // its arguments.
        unsafe {
            SetWindowPos(
                win32.hwnd.get() as _,
                std::ptr::null_mut(),
                x,
                y,
                width as i32,
                height as i32,
                SWP_NOZORDER | SWP_NOOWNERZORDER | SWP_NOACTIVATE,
            );
        }
    }
}

#[cfg(not(target_os = "windows"))]
fn set_window_rect(window: &Window, x: i32, y: i32, width: u32, height: u32) {
    let _ = window.request_inner_size(winit::dpi::PhysicalSize::new(width, height));
    window.set_outer_position(PhysicalPosition::new(x, y));
}

/// The cursor on the desktop (physical pixels), wherever it is.
#[cfg(target_os = "windows")]
fn global_cursor() -> Option<(i32, i32)> {
    let mut point = windows_sys::Win32::Foundation::POINT { x: 0, y: 0 };
    // SAFETY: GetCursorPos writes into the POINT it is given.
    let ok = unsafe { windows_sys::Win32::UI::WindowsAndMessaging::GetCursorPos(&mut point) };
    (ok != 0).then_some((point.x, point.y))
}

#[cfg(not(target_os = "windows"))]
fn global_cursor() -> Option<(i32, i32)> {
    None
}

/// The box around all monitors (physical: left, top, right, bottom), or
/// none when the system lists none.
fn desktop_bounds(window: &Window) -> Option<[i32; 4]> {
    window.available_monitors().fold(None, |acc: Option<[i32; 4]>, m| {
        let (p, s) = (m.position(), m.size());
        let r = [p.x, p.y, p.x + s.width as i32, p.y + s.height as i32];
        Some(match acc {
            Some(a) => [a[0].min(r[0]), a[1].min(r[1]), a[2].max(r[2]), a[3].max(r[3])],
            None => r,
        })
    })
}

/// Where the normal window goes when transparent mode ends: its 3D area's
/// centre on `centre` (physical, desktop), at its old logical size in the
/// scale of the monitor there. A centre on no monitor (unplugged, off the
/// desktop) uses the primary one; the window is kept inside the monitor.
fn place_normal_window(
    window: &Window,
    centre: (f64, f64),
    size: LogicalSize<f64>,
    view_centre: (f64, f64),
) -> (PhysicalPosition<i32>, LogicalSize<f64>) {
    let monitors: Vec<_> = window.available_monitors().collect();
    let inside = |m: &winit::monitor::MonitorHandle| {
        let p = m.position();
        let s = m.size();
        centre.0 >= p.x as f64
            && centre.1 >= p.y as f64
            && centre.0 < p.x as f64 + s.width as f64
            && centre.1 < p.y as f64 + s.height as f64
    };
    let monitor = monitors
        .iter()
        .find(|m| inside(m))
        .cloned()
        .or_else(|| window.primary_monitor())
        .or_else(|| monitors.first().cloned());
    let Some(monitor) = monitor else {
        return (PhysicalPosition::new(centre.0 as i32, centre.1 as i32), size);
    };
    let scale = monitor.scale_factor();
    let origin = monitor.position();
    let area = monitor.size();
    let width = size.width * scale;
    let height = size.height * scale;
    let (cx, cy) = if inside(&monitor) {
        centre
    } else {
        (origin.x as f64 + area.width as f64 / 2.0, origin.y as f64 + area.height as f64 / 2.0)
    };
    let mut x = cx - view_centre.0 * scale;
    let mut y = cy - view_centre.1 * scale;
    // Inside the monitor (top-left first: the top bar must stay reachable).
    x = x.min(origin.x as f64 + area.width as f64 - width).max(origin.x as f64);
    y = y.min(origin.y as f64 + area.height as f64 - height).max(origin.y as f64);
    (PhysicalPosition::new(x.round() as i32, y.round() as i32), size)
}

/// Two spellings of one folder (case and separators on Windows).
fn same_folder(a: &str, b: &str) -> bool {
    let norm = |p: &str| {
        let p = settings::plain_path(p);
        let p = p.trim_end_matches(['/', '\\']).replace('\\', "/");
        if cfg!(windows) { p.to_lowercase() } else { p }
    };
    norm(a) == norm(b)
}

/// `character/2/expressions` → 2.
fn expression_card_index(key: &str) -> Option<usize> {
    key.strip_prefix("character/")?
        .strip_suffix("/expressions")?
        .parse()
        .ok()
}

/// `character/2/model` → 2.
fn character_index(key: &str) -> Option<usize> {
    key.strip_prefix("character/")?
        .strip_suffix("/model")?
        .parse()
        .ok()
}

fn clip_json(clip: &CardClip) -> String {
    let value = match clip {
        CardClip::Language(language) => serde_json::json!({ "language": language }),
        CardClip::Quality(display) => serde_json::json!({ "display": display }),
        CardClip::Camera(camera) => serde_json::json!({ "camera": camera }),
        CardClip::Light(light) => serde_json::json!({ "light": light }),
        CardClip::Character(character) => serde_json::json!({ "character": character }),
        CardClip::AiValues(card) | CardClip::AiCard(card) => serde_json::json!({ "card": card }),
        CardClip::Shortcuts(list) => serde_json::json!({
            "shortcuts": list
                .iter()
                .map(|s| serde_json::json!({
                    "key": s.key, "ctrl": s.ctrl, "shift": s.shift, "alt": s.alt,
                    "expression": s.expression, "mode": s.mode,
                }))
                .collect::<Vec<_>>()
        }),
    };
    serde_json::to_string_pretty(&value).unwrap_or_default()
}

fn modifier_state(ctrl: bool, shift: bool, alt: bool) -> ModifiersState {
    let mut state = ModifiersState::empty();
    state.set(ModifiersState::CONTROL, ctrl);
    state.set(ModifiersState::SHIFT, shift);
    state.set(ModifiersState::ALT, alt);
    state
}

/// A key name of injected input as winit would report it.
/// Keys that only modify others: a shortcut is never just one of these.
fn is_modifier(code: KeyCode) -> bool {
    matches!(
        code,
        KeyCode::ShiftLeft
            | KeyCode::ShiftRight
            | KeyCode::ControlLeft
            | KeyCode::ControlRight
            | KeyCode::AltLeft
            | KeyCode::AltRight
            | KeyCode::SuperLeft
            | KeyCode::SuperRight
    )
}

/// Keys the test input can name by their W3C code (`KeyA`, `Digit1`, `F5`,
/// `Space`, ...), besides the short names below.
const NAMED_CODES: &[KeyCode] = &[
    KeyCode::KeyA, KeyCode::KeyB, KeyCode::KeyC, KeyCode::KeyD, KeyCode::KeyE, KeyCode::KeyF,
    KeyCode::KeyG, KeyCode::KeyH, KeyCode::KeyI, KeyCode::KeyJ, KeyCode::KeyK, KeyCode::KeyL,
    KeyCode::KeyM, KeyCode::KeyN, KeyCode::KeyO, KeyCode::KeyP, KeyCode::KeyQ, KeyCode::KeyR,
    KeyCode::KeyS, KeyCode::KeyT, KeyCode::KeyU, KeyCode::KeyV, KeyCode::KeyW, KeyCode::KeyX,
    KeyCode::KeyY, KeyCode::KeyZ, KeyCode::Digit0, KeyCode::Digit1, KeyCode::Digit2,
    KeyCode::Digit3, KeyCode::Digit4, KeyCode::Digit5, KeyCode::Digit6, KeyCode::Digit7,
    KeyCode::Digit8, KeyCode::Digit9, KeyCode::F1, KeyCode::F2, KeyCode::F3, KeyCode::F4,
    KeyCode::F5, KeyCode::F6, KeyCode::F7, KeyCode::F8, KeyCode::F9, KeyCode::F10, KeyCode::F11,
    KeyCode::F12, KeyCode::Space, KeyCode::Numpad0, KeyCode::Numpad1, KeyCode::Numpad2,
    KeyCode::Numpad3, KeyCode::Numpad4, KeyCode::Numpad5, KeyCode::Numpad6, KeyCode::Numpad7,
    KeyCode::Numpad8, KeyCode::Numpad9, KeyCode::Minus, KeyCode::Equal, KeyCode::End,
];

fn key_from_name(name: &str) -> (Key, KeyCode) {
    // Single letters and digits by their codes (`s` is `KeyS`).
    let long = match name.chars().next() {
        Some(c) if name.len() == 1 && c.is_ascii_alphabetic() => format!("Key{}", c.to_ascii_uppercase()),
        Some(c) if name.len() == 1 && c.is_ascii_digit() => format!("Digit{c}"),
        _ => name.to_string(),
    };
    let name = long.as_str();
    if let Some(&code) = NAMED_CODES
        .iter()
        .find(|code| format!("{code:?}").eq_ignore_ascii_case(name))
    {
        let text = format!("{code:?}");
        let logical = if let Some(c) = text.strip_prefix("Key").or_else(|| text.strip_prefix("Digit")) {
            Key::Character(c.to_lowercase().as_str().into())
        } else {
            match code {
                KeyCode::F1 => Key::Named(NamedKey::F1),
                KeyCode::F2 => Key::Named(NamedKey::F2),
                KeyCode::F3 => Key::Named(NamedKey::F3),
                KeyCode::F4 => Key::Named(NamedKey::F4),
                KeyCode::F5 => Key::Named(NamedKey::F5),
                KeyCode::F6 => Key::Named(NamedKey::F6),
                KeyCode::F7 => Key::Named(NamedKey::F7),
                KeyCode::F8 => Key::Named(NamedKey::F8),
                KeyCode::F9 => Key::Named(NamedKey::F9),
                KeyCode::F10 => Key::Named(NamedKey::F10),
                KeyCode::F11 => Key::Named(NamedKey::F11),
                KeyCode::F12 => Key::Named(NamedKey::F12),
                KeyCode::Space => Key::Named(NamedKey::Space),
                KeyCode::End => Key::Named(NamedKey::End),
                _ => Key::Unidentified(winit::keyboard::NativeKey::Unidentified),
            }
        };
        return (logical, code);
    }
    let named = |key: NamedKey, code: KeyCode| (Key::Named(key), code);
    match name {
        "F3" => named(NamedKey::F3, KeyCode::F3),
        "F11" => named(NamedKey::F11, KeyCode::F11),
        "Escape" => named(NamedKey::Escape, KeyCode::Escape),
        "ArrowLeft" => named(NamedKey::ArrowLeft, KeyCode::ArrowLeft),
        "ArrowRight" => named(NamedKey::ArrowRight, KeyCode::ArrowRight),
        "Home" => named(NamedKey::Home, KeyCode::Home),
        "PageUp" => named(NamedKey::PageUp, KeyCode::PageUp),
        "PageDown" => named(NamedKey::PageDown, KeyCode::PageDown),
        "Enter" => named(NamedKey::Enter, KeyCode::Enter),
        "Tab" => named(NamedKey::Tab, KeyCode::Tab),
        "Backspace" => named(NamedKey::Backspace, KeyCode::Backspace),
        other => {
            let lower = other.to_lowercase();
            let code = match lower.as_str() {
                "a" => KeyCode::KeyA,
                "b" => KeyCode::KeyB,
                "c" => KeyCode::KeyC,
                "j" => KeyCode::KeyJ,
                "l" => KeyCode::KeyL,
                "r" => KeyCode::KeyR,
                "v" => KeyCode::KeyV,
                "x" => KeyCode::KeyX,
                "y" => KeyCode::KeyY,
                "z" => KeyCode::KeyZ,
                "1" => KeyCode::Digit1,
                "2" => KeyCode::Digit2,
                _ => KeyCode::Fn,
            };
            (Key::Character(lower.as_str().into()), code)
        }
    }
}

fn direction_name(direction: ResizeDirection) -> &'static str {
    match direction {
        ResizeDirection::East => "east",
        ResizeDirection::North => "north",
        ResizeDirection::NorthEast => "north-east",
        ResizeDirection::NorthWest => "north-west",
        ResizeDirection::South => "south",
        ResizeDirection::SouthEast => "south-east",
        ResizeDirection::SouthWest => "south-west",
        ResizeDirection::West => "west",
    }
}

impl ApplicationHandler<()> for Viewer {
    fn resumed(&mut self, event_loop: &ActiveEventLoop) {
        if self.window.is_some() {
            return;
        }
        if let Err(error) = self.open(event_loop) {
            self.fatal = Some(error);
            event_loop.exit();
        }
    }

    /// A command arrived from the HTTP thread.
    fn user_event(&mut self, event_loop: &ActiveEventLoop, _event: ()) {
        if self.can_draw() {
            // The next frame picks it up.
            self.request_redraw();
        } else {
            // Nothing is being drawn (minimised or hidden): answer here.
            self.handle_commands();
            self.publish();
            if self.quit { event_loop.exit(); }
        }
    }

    fn window_event(&mut self, event_loop: &ActiveEventLoop, _id: WindowId, event: WindowEvent) {
        match &event {
            WindowEvent::CloseRequested => self.close_button(),
            WindowEvent::Resized(size) => {
                if let Some(presenter) = &mut self.presenter {
                    presenter.resize(size.width, size.height);
                }
                self.stats.restart();
                self.egui_event(&event);
                self.publish();
                self.request_redraw();
            }
            WindowEvent::Occluded(hidden) => {
                self.occluded = *hidden;
                self.stats.restart();
                self.publish();
                self.request_redraw();
            }
            WindowEvent::RedrawRequested => {
                if self.can_draw() {
                    self.frame();
                    if self.quit {
                        event_loop.exit();
                        return;
                    }
                    // Keep drawing: this is a live view, not a still picture.
                    self.request_redraw();
                }
            }
            _ => self.input_event(event),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn chat_returns_to_the_last_successful_operator_even_after_leave() {
        use crate::agents::{JoinRequest, lock};
        use crate::control::{LightPatch, SuggestionRequest};

        let (link, end) = control::link(|| {});
        let registry = link.agents().clone();
        let empty = std::env::temp_dir().join(format!("yugodo-no-models-chat-test-{}", std::process::id()));
        let options = Options {
            models_dir: empty.join("models"), model: None, width: 400, height: 240, vsync: false,
            workspace: None, focus: false, track_video: None, track_face: None, resume: None, hidden: true,
        };
        let mut viewer = Viewer::new(options, link.clone(), end, empty.join("workspaces"));
        let register = |session: &str, target: Option<&str>| {
            let now = Instant::now();
            let mut registry = lock(&registry);
            let view = registry.join(JoinRequest { name: session.into(), session: Some(session.into()),
                chat_url: target.map(str::to_owned), ..Default::default() }, now).unwrap();
            registry.touch(&view.id, now).unwrap()
        };
        let first_url = "codex://threads/11111111-1111-4111-8111-111111111111";
        let second_url = "https://claude.ai/chat/22222222-2222-4222-8222-222222222222";
        let first = register("first", Some(first_url));
        let second = register("second", Some(second_url));
        let aim = |azimuth| Command::Light(LightPatch { azimuth: Some(azimuth), ..Default::default() });
        let run = |viewer: &mut Viewer, cmd| {
            link.send(cmd).unwrap();
            viewer.handle_commands();
        };
        let last = || lock(&registry).last_chat().map(str::to_owned);
        assert_eq!(last(), None);
        run(&mut viewer, Command::As(first.clone(), Box::new(aim(crate::light::STUDIO_AZIMUTH))));
        assert_eq!(last(), None);
        run(&mut viewer, Command::As(first.clone(), Box::new(aim(47.0))));
        assert_eq!(last().as_deref(), Some(first_url));
        let (discard, _) = std::sync::mpsc::channel();
        run(&mut viewer, Command::As(second.clone(), Box::new(Command::Frames(discard))));
        assert_eq!(last().as_deref(), Some(first_url));
        let (reply, result) = std::sync::mpsc::channel();
        run(&mut viewer, Command::As(second.clone(), Box::new(Command::Undo(reply))));
        assert!(result.recv().unwrap().is_ok());
        assert_eq!(last().as_deref(), Some(second_url));
        let (reply, result) = std::sync::mpsc::channel();
        run(&mut viewer, Command::As(first.clone(), Box::new(Command::Workspace("unknown".into(), reply))));
        assert!(result.recv().unwrap().is_err());
        run(&mut viewer, Command::PanelGesture(Box::new(Command::As(first.clone(), Box::new(aim(61.0))))));
        assert!(lock(&registry).leave(&second.id));
        assert_eq!(last().as_deref(), Some(second_url));
        crate::agents::return_to_chat(&registry, |url| {
            assert_eq!(url, second_url);
            Ok(())
        }).unwrap();
        assert_eq!(crate::agents::return_to_chat(&registry, |_| Err("no handler".into())).unwrap_err().0, 503);
        let unknown = register("third", None);
        run(&mut viewer, Command::As(unknown, Box::new(aim(-19.0))));
        assert_eq!(last(), None);
        assert_eq!(viewer.suggestion_request(SuggestionRequest::ReturnToChat).status, 409);
        run(&mut viewer, Command::As(first, Box::new(aim(33.0))));
        run(&mut viewer, aim(14.0));
        assert_eq!(last(), None);
    }


    /// The transparent window around its picture: all of it inside the
    /// desktop; at an edge only the part on the desktop, and where that part
    /// starts in the picture; never bigger than the desktop.
    #[test]
    fn the_transparent_window_stops_at_the_desktop_edge() {
        let desktop = Some([0, 0, 7680, 2160]);
        let whole = float_rect((1000.0, 1000.0), (600.0, 800.0), desktop, 0);
        assert_eq!(whole, FloatRect { x: 700, y: 600, width: 600, height: 800, at: [0, 0] });
        // Half past the top: the lower half (cut in whole 64-pixel steps:
        // 384 of the 400 past the edge), from 384 down in the picture.
        let top = float_rect((1000.0, 0.0), (600.0, 800.0), desktop, 0);
        assert_eq!(top, FloatRect { x: 700, y: -16, width: 600, height: 416, at: [0, 384] });
        // Past the left and the bottom.
        let corner = float_rect((100.0, 2100.0), (600.0, 800.0), desktop, 0);
        assert_eq!(corner, FloatRect { x: -8, y: 1700, width: 408, height: 480, at: [192, 0] });
        // Bigger than the desktop: about the desktop, the middle of the picture.
        let huge = float_rect((3840.0, 1080.0), (9000.0, 6000.0), desktop, 0);
        assert_eq!(huge, FloatRect { x: -20, y: 0, width: 7720, height: 2160, at: [640, 1920] });
        // Moving along the edge, the size changes once a step, not each pixel.
        let sizes: std::collections::BTreeSet<u32> =
            (0..64).map(|i| float_rect((1000.0, i as f64), (600.0, 800.0), desktop, 0).height).collect();
        assert!(sizes.len() <= 2, "{sizes:?}");
        // The menu on the right keeps room on the desktop.
        let right = float_rect((7500.0, 1000.0), (600.0, 800.0), desktop, 190);
        assert_eq!((right.x, right.width + 190), (7200, 480));
        // Dragged all the way off: a sliver stays at the edge.
        let gone = float_rect((9000.0, 1000.0), (600.0, 800.0), desktop, 0);
        assert!(gone.x + gone.width as i32 <= 7680 && gone.width >= 24, "{gone:?}");
        // No monitors listed: the whole picture.
        let free = float_rect((0.0, 0.0), (600.0, 800.0), None, 0);
        assert_eq!(free, FloatRect { x: -300, y: -400, width: 600, height: 800, at: [0, 0] });
    }

    /// Where and how big transparent mode starts is checked: a usable
    /// start is kept as it is; one too big for the work area is made to fit;
    /// one off the work area is moved onto it; numbers that are not numbers
    /// fall back to the default.
    #[test]
    fn transparent_mode_never_starts_broken() {
        let work = Some([0, 0, 3840, 2100]);
        let picture = (1.0, 1.8); // metres
        // Fine as it is: unchanged.
        assert_eq!(float_start(Some(400.0), (1500.0, 1000.0), picture, 1.75, work), (400.0, (1500.0, 1000.0)));
        // Bigger than the screen (a maximised, zoomed-in normal window):
        // smaller, inside the work area.
        let (ppm, centre) = float_start(Some(2500.0), (1500.0, 1000.0), picture, 1.75, work);
        assert!(ppm < 2500.0 && picture.1 * ppm * 1.75 <= 0.9 * 2100.0 + 1e-6, "{ppm}");
        assert!(centre.1 - picture.1 * ppm * 1.75 / 2.0 >= -1e-6);
        // Off the top and past the right edge: moved onto the work area.
        let (ppm, centre) = float_start(Some(400.0), (3900.0, -500.0), picture, 1.75, work);
        assert_eq!(ppm, 400.0);
        let (w, h) = (picture.0 * 400.0 * 1.75, picture.1 * 400.0 * 1.75);
        assert!((centre.0 - (3840.0 - w / 2.0)).abs() < 1e-6 && (centre.1 - h / 2.0).abs() < 1e-6, "{centre:?}");
        // Broken numbers.
        for bad in [None, Some(f64::NAN), Some(f64::INFINITY), Some(0.0), Some(-5.0), Some(1e9)] {
            let (ppm, centre) = float_start(bad, (f64::NAN, 1000.0), picture, 1.75, work);
            assert!((30.0..=3000.0).contains(&ppm), "{bad:?}: {ppm}");
            assert!(picture.1 * ppm * 1.75 <= 0.9 * 2100.0 + 1e-6, "{bad:?}: {ppm} too big");
            assert!(centre.0.is_finite() && centre.1.is_finite(), "{bad:?}");
        }
        // Not numbers at all: the default.
        assert_eq!(float_start(Some(f64::NAN), (1500.0, 1000.0), picture, 1.75, work).0, FLOAT_DEFAULT_PPM);
        // No monitors listed: only the numbers.
        assert_eq!(float_start(Some(f64::NAN), (5.0, 6.0), picture, 1.0, None), (FLOAT_DEFAULT_PPM, (5.0, 6.0)));
    }

    #[test]
    fn card_keys() {
        assert_eq!(character_index("character/0/model"), Some(0));
        assert_eq!(character_index("character/3/model"), Some(3));
        assert_eq!(character_index("character/0/face"), None);
        assert_eq!(character_index("camera"), None);
    }

    #[test]
    fn clips_are_json() {
        let text = clip_json(&CardClip::Light(LightSettings::default()));
        let value: serde_json::Value = serde_json::from_str(&text).unwrap();
        assert!(value["light"]["direction"].is_array());
    }

    #[test]
    fn injected_key_names() {
        assert_eq!(key_from_name("F3").1, KeyCode::F3);
        assert_eq!(key_from_name("Z"), (Key::Character("z".into()), KeyCode::KeyZ));
        assert_eq!(modifier_state(true, true, false), ModifiersState::CONTROL | ModifiersState::SHIFT);
    }
}

/// What the characters stand on when no scene is loaded: the studio floor.
/// (A terrain would be another `ground::Ground` handed to the same places.)
fn ground() -> crate::ground::FlatGround {
    crate::ground::FlatGround::default()
}

/// [`App::stage_look`] from its parts (`scene`: a scene file is shown).
fn stage_look(settings: &Settings, scene: bool) -> Option<render::stage::StageLook> {
    use crate::ground::Ground;
    (settings.display.studio() && !scene).then(|| render::stage::StageLook {
        background: settings.display.background,
        floor: settings.ik.foot_grounding.then(|| ground().height_at(0.0, 0.0)),
    })
}

/// Body parts of the shown characters and the pet as capsules for their
/// contact occlusion (`render::Gpu::set_contact_capsules`): per character
/// hips→chest, chest→head, both thighs and shins, both upper arms; the cat
/// pelvis→chest, chest→head, the tail's first half and each leg. From the
/// bones as they are posed this frame, so a seated character darkens the
/// seat under its thighs and a lying cat the floor along its body.
fn contact_capsules(
    cast: &[Option<Cast>],
    pet: Option<&crate::pet::Pet>,
    shown: impl Fn(usize) -> bool,
) -> Vec<render::Capsule> {
    use rig::HumanoidBone as B;
    let mut out = Vec::new();
    for (row, c) in cast.iter().enumerate() {
        let Some(c) = c else { continue };
        if !shown(row) {
            continue;
        }
        let Some(anim) = c.anim.as_ref() else { continue };
        let place = c.place();
        let at = |b: B| anim.bone_position(b, &c.shown.gpu_model, place);
        let chest = at(B::UpperChest).or_else(|| at(B::Chest)).or_else(|| at(B::Spine));
        let parts: [(Option<Vec3>, Option<Vec3>, f32); 8] = [
            (at(B::Hips), chest, 0.13),
            (chest, at(B::Head), 0.11),
            (at(B::LeftUpperLeg), at(B::LeftLowerLeg), 0.08),
            (at(B::LeftLowerLeg), at(B::LeftFoot), 0.055),
            (at(B::RightUpperLeg), at(B::RightLowerLeg), 0.08),
            (at(B::RightLowerLeg), at(B::RightFoot), 0.055),
            (at(B::LeftUpperArm), at(B::LeftLowerArm), 0.05),
            (at(B::RightUpperArm), at(B::RightLowerArm), 0.05),
        ];
        for (a, b, radius) in parts {
            if let (Some(a), Some(b)) = (a, b) {
                out.push(render::Capsule { a, b, radius });
            }
        }
    }
    if let Some(pet) = pet {
        use crate::pet as p;
        let palette = pet.palette();
        let joint = |j: usize| palette.get(j).map(|m| m.transform_point3(p::rest(j)));
        let mut add = |a: usize, b: usize, radius: f32| {
            if let (Some(a), Some(b)) = (joint(a), joint(b)) {
                out.push(render::Capsule { a, b, radius });
            }
        };
        add(p::PELVIS, p::CHEST, 0.07);
        add(p::CHEST, p::HEAD, 0.055);
        add(p::TAIL0, p::TAIL0 + p::TAIL_SEGMENTS / 2, 0.025);
        // Front legs five joints each, hind legs four (see pet.rs).
        for (first, last) in [(0, 4), (5, 9), (10, 13), (14, 17)] {
            add(p::LEG0 + first, p::LEG0 + last, 0.025);
        }
    }
    out
}

/// The Yugodo logo mark ("Y." from docs/brand) for the taskbar, Alt+Tab and
/// the Dock-less platforms; the .exe's own icon comes from build.rs.
fn app_icon() -> Option<winit::window::Icon> {
    let bytes = include_bytes!("../assets/app-icon/yugodo-icon-256.png");
    let image = image::load_from_memory(bytes).ok()?.into_rgba8();
    let (width, height) = image.dimensions();
    winit::window::Icon::from_rgba(image.into_raw(), width, height).ok()
}
