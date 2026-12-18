//! The window's user interface, drawn with egui over the 3D view.
//!
//! * Top bar: left-menu button, workspace name, title, card-panel button,
//!   minimise / maximise / close. Empty space drags the window; a double
//!   click maximises.
//! * Left menu (folds away): new workspace, open folder (the system's folder
//!   dialog), save; Edit and Settings as drop-down lists; the workspace
//!   folders below as a foldable list.
//! * Card panel on the right (folds away, width can be dragged): one
//!   category per row, rows fold away, each card is one line (icon, name,
//!   switch, current value) and opens in place; one card is open at a time.
//!   Cards for features that do not exist yet are grey.
//! * Performance overlay in the corner of the 3D view (F3).
//!
//! Each card is keyed by the id of its node ([`crate::nodes`]); the cards of
//! a character row carry that character's id (`character/0/...`).
//!
//! All text comes from the language's table ([`crate::i18n`]) and all
//! colours from one [`Theme`]; the default theme is grey only (state shows as
//! brightness and line weight, not hue). The 3D background is a setting of
//! its own and not part of the theme.
//!
//! The UI edits a [`Settings`] snapshot and returns [`Action`]s for things
//! only the window can do. It never touches the GPU or the window itself, so
//! everything here is plain egui code.

use crate::animate;
use crate::i18n::{Lang, Strings, fill};
use crate::perf::{PerfStatus, format_bytes};
use crate::settings::{self, AiCard, AiParam, Character, ParamKind, Settings};
use egui::{
    Align, Align2, Color32, CornerRadius, FontFamily, FontId, Frame, Layout, Margin, Pos2, Rect,
    RichText, Sense, Stroke, Ui, UiBuilder, Vec2,
};
use serde_json::Value;
use std::collections::BTreeSet;

mod bubble_content;
mod bubble_intro;
mod bubble_layout;

/// The performance overlay's area; the window lets clicks through it.
pub fn perf_overlay_id() -> egui::Id {
    egui::Id::unique("perf-overlay")
}

/// The AI badges and cursors over the 3D view; the window lets clicks
/// through it.
pub fn agents_overlay_id() -> egui::Id {
    egui::Id::unique("agents-overlay")
}

/// Where [`card_panel`] leaves the AI marks for [`card`] to find.
fn agent_marks_id() -> egui::Id {
    egui::Id::unique("agent-marks")
}

/// Where [`card`] leaves the rectangle of each card it drew (visible ones).
fn card_rects_id() -> egui::Id {
    egui::Id::unique("card-rects")
}

type CardRects = std::collections::HashMap<String, Rect>;

/// One AI cursor's move to a card, timed by the UI clock (seconds).
#[derive(Debug, Clone, Copy)]
struct CursorMove {
    from: Pos2,
    to: Pos2,
    start: f64,
    duration: f64,
    /// How far the path bows to the side, as a share of its length.
    bend: f32,
    /// When the change it goes to was made (UI clock): a new change starts
    /// a new move, even to the same card.
    event: f64,
    /// When it arrived and clicked.
    clicked: Option<f64>,
}

/// Slow start, faster middle, slow end.
fn ease_in_out(p: f32) -> f32 {
    if p < 0.5 { 4.0 * p * p * p } else { 1.0 - (-2.0 * p + 2.0).powi(3) / 2.0 }
}

impl CursorMove {
    fn still(at: Pos2, now: f64) -> CursorMove {
        CursorMove { from: at, to: at, start: now, duration: 0.0, bend: 0.0, event: f64::NEG_INFINITY, clicked: Some(f64::NEG_INFINITY) }
    }

    fn progress(&self, now: f64) -> f32 {
        if self.duration <= 0.0 { 1.0 } else { ((now - self.start) / self.duration).clamp(0.0, 1.0) as f32 }
    }

    /// Where the cursor is. Keyed like hand animation: the start, an
    /// in-between (breakdown) halfway along and off to one side so the way is
    /// an arc, a point a little past the card (overshoot), and the card.
    /// The arc takes the first 78 % of the time with ease-in-out; the last
    /// 22 % settles back from the overshoot.
    fn at(&self, now: f64) -> Pos2 {
        const TRAVEL: f32 = 0.78;
        let p = self.progress(now);
        let line = self.to - self.from;
        let length = line.length();
        if length < 0.5 {
            return self.to;
        }
        let direction = line / length;
        let over = self.to + direction * (length * 0.04).min(7.0);
        let breakdown = self.from + line * 0.5 + Vec2::new(-line.y, line.x) * self.bend;
        // The quadratic curve from the start to the overshoot that passes
        // through the breakdown at its middle.
        let control = breakdown + (breakdown - (self.from + (over - self.from) * 0.5));
        if p < TRAVEL {
            let s = ease_in_out(p / TRAVEL);
            let a = self.from + (control - self.from) * s;
            let b = control + (over - control) * s;
            a + (b - a) * s
        } else {
            let s = ease_in_out((p - TRAVEL) / (1.0 - TRAVEL));
            over + (self.to - over) * s
        }
    }
}

/// The AI that just changed this card, if one did.
fn agent_mark(ctx: &egui::Context, key: &str) -> Option<crate::agents::Mark> {
    let marks: Option<std::sync::Arc<Vec<(String, crate::agents::Mark)>>> =
        ctx.data(|d| d.get_temp(agent_marks_id()));
    marks?.iter().find(|(node, _)| node == key).map(|(_, mark)| mark.clone())
}

/// Height of the top bar, logical pixels.
pub const TOP_BAR: f32 = 34.0;
const LEFT_WIDTH: f32 = 236.0;
const CARD_HEIGHT: f32 = 26.0;

/// Every colour of the interface. A future theme is another value of this.
pub struct Theme {
    pub background: Color32,
    pub bar: Color32,
    /// A section container on the card panel: one step lighter than the
    /// panel, with a low-contrast border.
    pub section: Color32,
    pub section_line: Color32,
    pub card: Color32,
    pub card_hover: Color32,
    pub card_open: Color32,
    pub line: Color32,
    pub text: Color32,
    pub weak: Color32,
    pub disabled: Color32,
    /// Selected, active, emphasised.
    pub strong: Color32,
    pub icon_box: Color32,
    pub icon_box_planned: Color32,
    pub icon_text: Color32,
    pub switch_on: Color32,
    pub switch_off: Color32,
    pub knob_on: Color32,
    pub knob_off: Color32,
    pub button: Color32,
    pub button_hover: Color32,
    pub button_active: Color32,
    pub close_hover: Color32,
    pub selection: Color32,
    pub field: Color32,
    pub overlay_background: Color32,
    pub overlay_text: Color32,
}

/// The default theme: greys only.
pub static GREY: Theme = Theme {
    background: Color32::from_rgb(0x13, 0x13, 0x13),
    bar: Color32::from_rgb(0x1d, 0x1d, 0x1d),
    section: Color32::from_rgb(0x1b, 0x1b, 0x1b),
    section_line: Color32::from_rgb(0x2a, 0x2a, 0x2a),
    card: Color32::from_rgb(0x25, 0x25, 0x25),
    card_hover: Color32::from_rgb(0x2f, 0x2f, 0x2f),
    card_open: Color32::from_rgb(0x20, 0x20, 0x20),
    line: Color32::from_rgb(0x34, 0x34, 0x34),
    text: Color32::from_rgb(0xdc, 0xdc, 0xdc),
    weak: Color32::from_rgb(0x8e, 0x8e, 0x8e),
    disabled: Color32::from_rgb(0x5c, 0x5c, 0x5c),
    strong: Color32::from_rgb(0xf4, 0xf4, 0xf4),
    icon_box: Color32::from_rgb(0x3a, 0x3a, 0x3a),
    icon_box_planned: Color32::from_rgb(0x2a, 0x2a, 0x2a),
    icon_text: Color32::from_rgb(0xd0, 0xd0, 0xd0),
    switch_on: Color32::from_rgb(0xc8, 0xc8, 0xc8),
    switch_off: Color32::from_rgb(0x3c, 0x3c, 0x3c),
    knob_on: Color32::from_rgb(0x1d, 0x1d, 0x1d),
    knob_off: Color32::from_rgb(0x8a, 0x8a, 0x8a),
    button: Color32::from_rgb(0x2c, 0x2c, 0x2c),
    button_hover: Color32::from_rgb(0x38, 0x38, 0x38),
    button_active: Color32::from_rgb(0x46, 0x46, 0x46),
    close_hover: Color32::from_rgb(0x50, 0x50, 0x50),
    selection: Color32::from_rgb(0x55, 0x55, 0x55),
    field: Color32::from_rgb(0x11, 0x11, 0x11),
    overlay_background: Color32::from_rgba_premultiplied(0, 0, 0, 180),
    overlay_text: Color32::from_rgb(0xdc, 0xdc, 0xdc),
};

/// The theme in use.
pub fn theme() -> &'static Theme {
    &GREY
}

/// The keys of every shortcut; what each does is in the language table
/// ([`Strings::shortcut_actions`], same order).
pub const SHORTCUT_KEYS: [&str; 18] = [
    "左鍵拖曳 / Left drag (3D)",
    "右鍵、中鍵、Shift+左鍵拖曳 / Right, middle, Shift+left drag",
    "滾輪 / Wheel",
    "Ctrl+左鍵拖曳 / Ctrl+left drag",
    "連按兩下、R、Home / Double click, R, Home",
    "1 / 2",
    "L",
    "← / →",
    "V",
    "F3",
    "F5",
    "F11 / Esc",
    "Ctrl+Z",
    "Ctrl+Y, Ctrl+Shift+Z",
    "Ctrl+C / Ctrl+V",
    "Ctrl+X",
    "Ctrl+B",
    "Ctrl+J",
];

/// The key column in one language: the part before or after the slash.
fn shortcut_key(lang: Lang, index: usize) -> &'static str {
    let text = SHORTCUT_KEYS[index];
    match text.split_once(" / ") {
        Some((zh, en)) if text.chars().any(|c| !c.is_ascii()) => match lang {
            Lang::ZhTw => zh,
            Lang::En => en,
        },
        _ => text,
    }
}

/// Things the UI asks the window to do.
#[derive(Debug, Clone, PartialEq)]
pub enum Action {
    Minimize,
    ToggleMaximize,
    Close,
    /// Rebuild from source and swap this window for the new build.
    Reload,
    /// The user started dragging the top bar.
    DragWindow,
    Undo,
    Redo,
    /// Switch to the workspace in this folder.
    LoadWorkspace(String),
    /// Pick a folder in the system dialog and switch to it.
    OpenFolder,
    /// Pick a folder in the system dialog and save the current state there.
    NewWorkspace,
    SaveWorkspace,
    RefreshLists,
    Copy,
    Paste,
    Cut,
    /// Start the spring bones over.
    /// Pick a .vrm in the system dialog, copy it into the workspace and
    /// show it in character row N.
    ImportModel(usize),
    /// Enter (true) or leave transparent mode.
    Transparent(bool),
    /// Keep the window on top, or not.
    Pin(bool),
    /// Transparent mode: show or hide the floating settings panel.
    FloatingPanel(bool),
    /// Save, then close (asks for a folder when the workspace has none).
    SaveAndClose,
    /// Close without saving.
    CloseNow,
    /// Start the spring bones of character row N over.
    ResetSprings(usize),
    /// Start, stop or calibrate live tracking (body and face cards).
    Tracking(crate::tracking::Request),
    /// A suggestion bubble was clicked or closed, the bubbles were folded
    /// away, or the Auto UI switch or "show suggestions again" was used
    /// (src/auto_ui.rs).
    Suggestion(crate::control::SuggestionRequest),
    /// The scene card's bake buttons.
    Bake(crate::render::scene_pbr::scene_bake::BakeRequest),
    /// Camera card: fix the camera where it is now (it stops following the
    /// characters).
    FixView,
    /// Camera card: keep the camera as it is now under this name.
    SaveView(String),
    /// Camera card: go to this saved view (its shot rig comes along).
    RecallView(String),
    /// Camera card: give this saved view a shot rig holding the current
    /// light (true), or take its rig away (false).
    ViewRig(String, bool),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LeftPage {
    Main,
    Shortcuts,
    /// About and licenses.
    About,
}

/// State of the UI that is not part of the settings (and is not undone).
pub struct Shell {
    pub left_open: bool,
    pub right_open: bool,
    pub right_width: f32,
    /// Node id of the card that is open (shows its details).
    pub open_card: Option<String>,
    /// Node id of the card that copy, paste and cut act on: the open card,
    /// or the last one clicked.
    pub selected_card: Option<String>,
    pub folded: BTreeSet<String>,
    /// 0 off, 1 brief, 2 detailed.
    pub overlay: u8,
    pub left_page: LeftPage,
    /// The list of workspace folders in the left menu is unfolded.
    pub workspaces_open: bool,
    /// A short message at the bottom of the card panel, with when it was set.
    pub notice: Option<(String, f64)>,
    /// The shortcut (workflow node id) waiting for its new key.
    pub capture: Option<String>,
    /// The "save the changes?" question is open (closing with unsaved
    /// changes).
    pub close_prompt: bool,
    /// Transparent mode: where the right-click menu is (points), and
    /// whether the settings panel floats beside the characters.
    pub floating_menu: Option<Pos2>,
    pub floating_panel: bool,
    /// The menu was opened by this frame's press (which must not close it).
    pub floating_menu_new: bool,
    /// Object list: unfolded entries (`row:key`) and the search text of
    /// each character row.
    pub outline_open: BTreeSet<String>,
    pub outline_search: std::collections::BTreeMap<usize, String>,
    /// Body and face cards: chosen source, phone IP, file paths.
    pub tracking: crate::tracking_ui::CardState,
    /// Shader cards: the preset name being typed, per character row.
    pub preset_name: std::collections::BTreeMap<usize, String>,
    /// Camera card: the name being typed for a view to save.
    pub view_name: String,
    /// The tutorial, while it is open (src/tutorial.rs).
    pub tutorial: Option<crate::tutorial::Tutorial>,
    /// A card to scroll into view when it is next drawn (a suggestion
    /// opened it).
    pub reveal_card: Option<String>,
    /// The suggestion bubbles over the 3D view.
    pub auto_ui: AutoUiShell,
}

/// What the suggestion bubbles keep between frames (not saved): only how
/// they are drawn. Which round the window is in is the engine's.
#[derive(Default)]
pub struct AutoUiShell {
    /// The round on screen and its bubbles: kept so they can fold away
    /// when the engine has moved on to another round, or to none.
    round: &'static str,
    bubbles: Vec<crate::auto_ui::Bubble>,
    /// Since when that round is folding away (seconds of the UI's clock),
    /// and when it came in.
    entered: f64,
    /// When the pointer was last on the bubbles.
    touched: f64,
    had_focus: bool,
    shortcut_reduced_motion: Option<bool>,
    /// Centre of the user's resting place, relative to the usable viewport.
    ball_anchor: Option<Vec2>,
    ball_drag: Option<BallDrag>,
    chat_unavailable: Option<std::time::Instant>,
    intro: bubble_intro::Intro,
    content: bubble_content::State,
}

struct BallDrag {
    press: Pos2,
    offset: Vec2,
    moved: bool,
}

fn ball_travel(view: Rect) -> Rect {
    view.shrink(bubble::BUTTON / 2.0 + 6.0)
}

fn normalized_ball(view: Rect, center: Pos2) -> Vec2 {
    let travel = ball_travel(view);
    let point = travel.clamp(center) - travel.min;
    Vec2::new(point.x / travel.width().max(1.0), point.y / travel.height().max(1.0))
}

fn ball_center(view: Rect, anchor: Vec2) -> Pos2 {
    let travel = ball_travel(view);
    travel.min + Vec2::new(anchor.x * travel.width(), anchor.y * travel.height())
}

impl AutoUiShell {
    pub(crate) fn chat_return_unavailable(&mut self) {
        self.chat_unavailable = Some(std::time::Instant::now());
    }

    pub(crate) fn confirm_chat_handoff(&mut self) {
        self.content.confirm_handoff();
    }

    fn adopt(&mut self, round: &crate::auto_ui::Round, now: f64) {
        self.round = round.id;
        self.content.change_round();
        self.bubbles.clone_from(&round.bubbles);
        self.entered = now;
    }

    /// Keep a tap, including keyboard activation, distinct from dragging a
    /// mouse or finger. Use the grab offset so picking up an edge never jumps.
    fn drag_ball(&mut self, ctx: &egui::Context, response: &egui::Response, view: Rect, bounds: Rect, center: Pos2) -> bool {
        let (press, point, held, released, focused) = ctx.input(|i| {
            (i.pointer.primary_pressed().then(|| i.pointer.press_origin()).flatten(),
             i.pointer.interact_pos(), i.pointer.primary_down(), i.pointer.primary_released(), i.focused)
        });
        if !focused && !held && !released {
            self.ball_drag = None;
            return false;
        }
        if let Some(press) = press && response.contains_pointer() {
            self.ball_drag = Some(BallDrag { press, offset: center - press, moved: false });
        }
        let Some(drag) = self.ball_drag.as_mut() else { return false };
        if let Some(point) = point && (held || released) {
            drag.moved |= point.distance(drag.press) >= 5.0;
            if drag.moved {
                let inset = (bounds.size() * 0.5 + Vec2::splat(6.0)).min(view.size() * 0.5);
                let target = (point + drag.offset).clamp(view.min + inset, view.max - inset);
                self.ball_anchor = Some(normalized_ball(view, target));
                ctx.set_cursor_icon(egui::CursorIcon::Grabbing);
                ctx.request_repaint();
            }
        }
        let moved = drag.moved;
        if !held { self.ball_drag = None; }
        moved
    }
}

impl Default for Shell {
    fn default() -> Self {
        Shell {
            // Both side panels start closed: the window opens on the character
            // alone, and the top bar buttons (or Ctrl+B / Ctrl+J) bring them in.
            left_open: false,
            right_open: false,
            right_width: 300.0,
            open_card: None,
            selected_card: None,
            folded: BTreeSet::new(),
            overlay: 0,
            left_page: LeftPage::Main,
            workspaces_open: true,
            notice: None,
            capture: None,
            close_prompt: false,
            floating_menu: None,
            floating_panel: false,
            floating_menu_new: false,
            outline_open: BTreeSet::new(),
            outline_search: std::collections::BTreeMap::new(),
            tracking: Default::default(),
            preset_name: std::collections::BTreeMap::new(),
            view_name: String::new(),
            tutorial: None,
            reveal_card: None,
            auto_ui: AutoUiShell::default(),
        }
    }
}

impl Shell {
    pub fn overlay_name(&self) -> &'static str {
        match self.overlay {
            1 => "brief",
            2 => "detailed",
            _ => "off",
        }
    }
}

/// Read-only facts the UI shows.
pub struct UiInfo<'a> {
    pub lang: Lang,
    /// The language Yugodo was installed in, when the installer recorded
    /// it: the tutorial starts in it.
    pub install_lang: Option<Lang>,
    pub models: &'a [crate::catalog::ModelEntry],
    pub models_root: Option<&'a std::path::Path>,
    pub scenes_root: Option<&'a std::path::Path>,
    /// Title of the model on screen (the first character's).
    pub model_title: Option<&'a str>,
    /// Title of each character row's model, when it is loaded.
    pub model_titles: &'a [Option<&'a str>],
    /// The first character row's model name (as the catalog names it).
    pub model_name: Option<&'a str>,
    /// Per character row: the preset expressions its model does not have.
    pub missing_expressions: &'a [Vec<String>],
    /// Per character row: where it stands now (scene-relative values).
    pub placements: &'a [Option<crate::settings::Placement>],
    /// Objects of each character row's model, when it is loaded.
    pub outlines: &'a [Option<std::sync::Arc<crate::model::Outline>>],
    /// Scene files in the scenes folder.
    pub scenes: &'a [String],
    /// The workspace has changes that are not saved.
    pub unsaved: bool,
    pub pinned: bool,
    /// The window can be made transparent.
    pub transparent_capable: bool,
    /// Title of the scene on screen, when one is loaded.
    pub scene_title: Option<&'a str>,
    /// Workspace folders: name shown and full path.
    pub workspaces: &'a [(String, String)],
    /// Folder of the workspace in use.
    pub workspace: Option<&'a str>,
    pub msaa_supported: &'a [u32],
    pub maximized: bool,
    pub perf: &'a PerfStatus,
    pub undo: usize,
    pub redo: usize,
    /// Seconds since the program started, for notices.
    pub now: f64,
    /// Live tracking sources (body and face cards).
    pub tracking: Option<&'a crate::tracking::Status>,
    /// Baked lighting of the scene (scene card).
    pub bake: Option<&'a crate::render::scene_pbr::scene_bake::BakeStatus>,
    /// The reload button (shown only when the source is on this computer).
    pub reload: &'a crate::reload::Status,
    /// The AIs changing the window right now (`src/agents.rs`).
    pub agents: &'a [crate::agents::Badge],
    /// Cards an AI changed in the last seconds: node id (= card key) and
    /// who, in which colour, what.
    pub agent_marks: &'a [(String, crate::agents::Mark)],
    /// Auto UI: the suggestion cards to show now (src/auto_ui.rs).
    pub suggestions: &'a crate::auto_ui::Snapshot,
}

impl UiInfo<'_> {
    fn s(&self) -> &'static Strings {
        self.lang.strings()
    }
}

pub struct UiOutput {
    pub actions: Vec<Action>,
    /// Where the 3D view is, in logical pixels.
    pub viewport: Rect,
    /// Transparent mode: interface areas that take the mouse (menu, panel).
    pub solid: Vec<Rect>,
}

/// Compact style from the theme, and fonts that cover Chinese.
pub fn setup(ctx: &egui::Context) {
    install_fonts(ctx);
    crate::icons::install(ctx);
    // One pass per frame. With more, egui sometimes runs the UI code twice
    // for the same input, and a click would act twice (a toggle would undo
    // itself, a button would add two characters).
    ctx.options_mut(|options| options.max_passes = std::num::NonZeroUsize::MIN);
    let t = theme();
    let mut visuals = egui::Visuals::dark();
    visuals.panel_fill = t.background;
    visuals.window_fill = t.bar;
    visuals.window_stroke = Stroke::new(1.0, t.line);
    visuals.extreme_bg_color = t.field;
    visuals.faint_bg_color = t.card;
    visuals.override_text_color = None;
    visuals.hyperlink_color = t.strong;
    visuals.selection.bg_fill = t.selection;
    // Text on a selected item: brighter, not coloured.
    visuals.selection.stroke = Stroke::new(1.5, t.strong);
    visuals.widgets.noninteractive.fg_stroke = Stroke::new(1.0, t.text);
    visuals.widgets.noninteractive.bg_stroke = Stroke::new(1.0, t.line);
    visuals.widgets.noninteractive.bg_fill = t.bar;
    visuals.widgets.noninteractive.weak_bg_fill = t.bar;
    for (widget, fill, text, edge) in [
        (&mut visuals.widgets.inactive, t.button, t.text, 0.0),
        (&mut visuals.widgets.hovered, t.button_hover, t.strong, 1.0),
        (&mut visuals.widgets.active, t.button_active, t.strong, 1.5),
        (&mut visuals.widgets.open, t.button_active, t.strong, 1.0),
    ] {
        widget.bg_fill = fill;
        widget.weak_bg_fill = fill;
        widget.fg_stroke = Stroke::new(1.0, text);
        widget.bg_stroke = Stroke::new(edge, t.weak);
    }
    for widget in [
        &mut visuals.widgets.noninteractive,
        &mut visuals.widgets.inactive,
        &mut visuals.widgets.hovered,
        &mut visuals.widgets.active,
        &mut visuals.widgets.open,
    ] {
        widget.corner_radius = CornerRadius::same(4);
    }
    ctx.set_visuals(visuals);
    ctx.all_styles_mut(|style| {
        style.spacing.item_spacing = Vec2::new(6.0, 4.0);
        style.spacing.button_padding = Vec2::new(8.0, 3.0);
        style.spacing.interact_size.y = 20.0;
        style.spacing.slider_width = 120.0;
        style.text_styles.insert(egui::TextStyle::Body, FontId::proportional(13.0));
        style.text_styles.insert(egui::TextStyle::Button, FontId::proportional(13.0));
        style.text_styles.insert(egui::TextStyle::Small, FontId::proportional(11.0));
        style.text_styles.insert(egui::TextStyle::Monospace, FontId::monospace(12.0));
    });
}

/// egui's own fonts have no Chinese. Add a system font that does, as a
/// fallback for both families; if none is found the UI still works but
/// Chinese shows as boxes (the console says so).
fn install_fonts(ctx: &egui::Context) {
    const CANDIDATES: &[&str] = &[
        // Windows: Microsoft JhengHei (Traditional Chinese), then YaHei.
        r"C:\Windows\Fonts\msjh.ttc",
        r"C:\Windows\Fonts\msjh.ttf",
        r"C:\Windows\Fonts\msyh.ttc",
        r"C:\Windows\Fonts\mingliu.ttc",
        // macOS.
        "/System/Library/Fonts/PingFang.ttc",
        "/System/Library/Fonts/STHeiti Medium.ttc",
        "/System/Library/Fonts/STHeiti Light.ttc",
        "/System/Library/Fonts/Hiragino Sans GB.ttc",
        "/Library/Fonts/Arial Unicode.ttf",
    ];
    let Some(bytes) = CANDIDATES.iter().find_map(|path| std::fs::read(path).ok()) else {
        eprintln!("warning: no system font with Chinese characters found; the UI text will show boxes");
        return;
    };
    let mut fonts = egui::FontDefinitions::default();
    fonts
        .font_data
        .insert("cjk".to_string(), egui::FontData::from_owned(bytes).into());
    for family in [FontFamily::Proportional, FontFamily::Monospace] {
        fonts
            .families
            .entry(family)
            .or_default()
            .push("cjk".to_string());
    }
    ctx.set_fonts(fonts);
}

/// Build the whole UI for one frame.
pub fn draw(ui: &mut Ui, shell: &mut Shell, settings: &mut Settings, info: &UiInfo) -> UiOutput {
    let t = theme();
    let mut actions = Vec::new();
    if shell.close_prompt {
        close_prompt(ui, shell, info, &mut actions);
    }

    egui::Panel::top("top-bar")
        .exact_size(TOP_BAR)
        .resizable(false)
        .show_separator_line(false)
        .frame(Frame::new().fill(t.bar))
        .show(ui, |ui| top_bar(ui, shell, info, &mut actions));

    let mut left_open = shell.left_open;
    egui::Panel::left("left-menu")
        .resizable(false)
        .exact_size(LEFT_WIDTH)
        .frame(Frame::new().fill(t.bar).inner_margin(Margin::symmetric(10, 10)))
        .show_collapsible(ui, &mut left_open, |ui| {
            left_menu(ui, shell, info, &mut actions)
        });
    shell.left_open = left_open;

    let mut right_open = shell.right_open;
    let right = egui::Panel::right("card-panel")
        .resizable(true)
        .default_size(300.0)
        .size_range(240.0..=600.0)
        .frame(Frame::new().fill(t.background).inner_margin(Margin::symmetric(8, 8)))
        .show_collapsible(ui, &mut right_open, |ui| {
            card_panel(ui, shell, settings, info, &mut actions)
        });
    shell.right_open = right_open;
    shell.right_width = right.map_or(0.0, |r| r.response.rect.width());

    let viewport = ui.available_rect_before_wrap();
    if shell.overlay > 0 {
        perf_overlay(ui.ctx(), viewport, shell.overlay, info);
    }
    if !info.agents.is_empty() {
        agents_overlay(ui.ctx(), viewport, info);
    }
    debug_view_bar(ui.ctx(), viewport, settings);
    crate::tutorial::show(ui.ctx(), viewport, &mut shell.tutorial, info.lang, shell.left_open, info.pinned);
    // Not over the tutorial, the close question or a debug view's toolbar.
    let quiet = shell.tutorial.is_some() || shell.close_prompt || settings.display.debug_view != 0;
    suggestion_bubbles(ui.ctx(), viewport, shell, info, quiet, &mut actions);
    UiOutput { actions, viewport, solid: Vec::new() }
}

/// The suggestion bubbles' areas; kept apart from the cards of the panel.
/// This id is the round button's (fold / unfold); bubble N of the round on
/// screen has `suggestions_id().with(N)`.
pub fn suggestions_id() -> egui::Id {
    egui::Id::unique("auto-ui-bubbles")
}

/// The window's icon for a bubble's icon name (existing card icons); none:
/// a few strokes drawn by hand ([`bubble_glyph`]).
fn bubble_icon(icon: &str) -> Option<&'static str> {
    Some(match icon {
        "smartphone" => "card.face",
        "scan-line" | "webcam" | "activity" => "card.body",
        "layers" => "card.scene",
        "camera" => "card.camera",
        "users" | "user" | "user-plus" => "card.character",
        "sparkles" => "card.ai_feature",
        "copy" => "topbar.restore",
        _ => return None,
    })
}

/// The icons the atlas does not have, as a few strokes in a 16 point box.
fn bubble_glyph(painter: &egui::Painter, icon: &str, rect: Rect, color: Color32) {
    let c = rect.center();
    let stroke = Stroke::new(1.5, color);
    let at = |x: f32, y: f32| c + Vec2::new(x, y);
    match icon {
        "arrow-left" => {
            painter.line_segment([at(-5.5, 0.0), at(5.5, 0.0)], stroke);
            painter.line_segment([at(-5.5, 0.0), at(-1.0, -4.5)], stroke);
            painter.line_segment([at(-5.5, 0.0), at(-1.0, 4.5)], stroke);
        }
        "more" => {
            for x in [-5.0, 0.0, 5.0] {
                painter.circle_filled(at(x, 0.0), 1.4, color);
            }
        }
        "check" => {
            painter.line_segment([at(-5.0, 0.5), at(-1.5, 4.0)], stroke);
            painter.line_segment([at(-1.5, 4.0), at(5.5, -4.0)], stroke);
        }
        "message" => {
            let body = Rect::from_min_max(at(-6.5, -6.0), at(6.5, 3.0));
            painter.rect_stroke(body, CornerRadius::same(3), stroke, egui::StrokeKind::Middle);
            painter.line_segment([at(-3.0, 3.0), at(-5.0, 6.5)], stroke);
            painter.line_segment([at(-5.0, 6.5), at(0.5, 3.0)], stroke);
        }
        "camera" => {
            painter.rect_stroke(Rect::from_center_size(at(0.0, 1.0), Vec2::new(14.0, 10.0)), CornerRadius::same(2), stroke, egui::StrokeKind::Inside);
            painter.line_segment([at(-2.5, -5.5), at(2.5, -5.5)], stroke);
            painter.circle_stroke(at(0.0, 1.0), 2.5, stroke);
        }
        "qr-code" => {
            for (x, y) in [(-4.0, -4.0), (4.0, -4.0), (-4.0, 4.0)] {
                painter.rect_stroke(Rect::from_center_size(at(x, y), Vec2::splat(5.0)), CornerRadius::same(1), stroke, egui::StrokeKind::Middle);
            }
            for (x, y) in [(2.0, 2.0), (6.0, 2.0), (4.0, 4.0), (2.0, 6.0), (6.0, 6.0)] {
                painter.rect_filled(Rect::from_center_size(at(x, y), Vec2::splat(1.8)), CornerRadius::ZERO, color);
            }
        }
        _ => {
            painter.circle_filled(c, 3.0, color);
        }
    }
}

/// The five home shortcuts use the same outline motifs at every UI scale.
fn home_bubble_icon(painter: &egui::Painter, id: &str, rect: Rect, color: Color32) -> bool {
    let unit = rect.width() / 24.0;
    let at = |x, y| rect.min + Vec2::new(x * unit, y * unit);
    let stroke = Stroke::new(1.6 * unit, color);
    let line = |points: &[(f32, f32)]| {
        painter.add(egui::Shape::line(points.iter().map(|&(x, y)| at(x, y)).collect(), stroke));
    };
    let outline = |from, to, radius| {
        painter.rect_stroke(Rect::from_min_max(from, to), CornerRadius::same(radius), stroke, egui::StrokeKind::Inside);
    };
    match id {
        "pair_phone" => {
            outline(at(5.0, 1.0), at(19.0, 23.0), 3);
            line(&[(10.0, 3.2), (14.0, 3.2)]);
            line(&[(10.0, 20.5), (14.0, 20.5)]);
        }
        "track_body" => {
            painter.circle_stroke(at(12.0, 9.5), 8.3 * unit, stroke);
            line(&[(8.2, 17.2), (6.0, 21.5), (18.0, 21.5), (15.8, 17.2)]);
        }
        "change_character" | "add_character" => {
            painter.circle_stroke(at(8.3, 6.0), 3.0 * unit, stroke);
            line(&[(2.5, 15.0), (3.5, 12.8), (5.5, 11.3), (8.0, 11.0), (10.8, 11.5), (12.5, 13.3)]);
            line(&[(15.5, 4.0), (18.0, 5.0), (20.3, 7.1), (21.0, 10.5), (18.5, 8.8)]);
            line(&[(21.0, 10.5), (22.6, 8.0)]);
            line(&[(11.0, 21.7), (8.0, 21.0), (5.6, 19.2), (4.4, 16.8), (3.1, 19.3)]);
            line(&[(4.4, 16.8), (7.0, 17.5)]);
        }
        "change_scene" => {
            outline(at(1.2, 3.0), at(22.8, 21.0), 3);
            painter.circle_stroke(at(16.5, 8.2), 1.8 * unit, stroke);
            line(&[(2.5, 17.5), (8.4, 11.5), (16.4, 19.8)]);
        }
        _ => return false,
    }
    true
}

/// Neutral glass remains readable against both the studio and bright scenes.
mod glass {
    use egui::Color32;
    pub const FILL: Color32 = Color32::from_rgba_premultiplied(31, 31, 31, 165);
    pub const FILL_HOVER: Color32 = Color32::from_rgba_premultiplied(49, 49, 49, 205);
    pub const EDGE: Color32 = Color32::from_rgba_premultiplied(88, 88, 88, 136);
    pub const SHINE: Color32 = Color32::from_rgba_premultiplied(72, 72, 72, 92);
    pub const SHADOW: Color32 = Color32::from_rgba_premultiplied(0, 0, 0, 96);
    pub const TEXT: Color32 = Color32::from_gray(242);
    pub const WEAK: Color32 = Color32::from_gray(184);
    pub const ICON: Color32 = Color32::from_gray(220);

    /// Depress only the painted face. Its input rectangle stays in place.
    pub fn button_face(rect: egui::Rect, response: &egui::Response) -> (egui::Rect, Color32) {
        if response.is_pointer_button_down_on() && !response.dragged() {
            let face = egui::Rect::from_min_max(rect.min + egui::vec2(0.0, 2.0), rect.max);
            (face, Color32::from_rgba_premultiplied(64, 64, 64, 217))
        } else {
            (rect, if response.hovered() { FILL_HOVER } else { FILL })
        }
    }
}

/// Sizes of the bubbles, in points.
mod bubble {
    /// Height of a one-line bubble, and the space between two.
    pub const HEIGHT: f32 = 36.0;
    pub const GAP: f32 = 8.0;
    pub const PAD: f32 = 13.0;
    pub const ICON: f32 = 16.0;
    /// The cross that closes a suggestion for good.
    pub const CLOSE: f32 = 18.0;
    /// Side length of the rounded-square menu handle.
    pub const BUTTON: f32 = 42.0;
    /// Seconds without the pointer on the bubbles before they dim, and
    /// what is left of them then.
    pub const IDLE: f64 = 1.5;
    pub const DIMMED: f32 = 0.5;
    /// A round folding away, and the next one coming in.
    pub const IN: f64 = 0.2;
}

/// How bright the bubbles are `idle` seconds after the pointer was last on
/// them: full, then (after [`bubble::IDLE`]) half.
fn bubble_dim(idle: f64) -> f32 {
    if idle >= bubble::IDLE { bubble::DIMMED } else { 1.0 }
}

/// Seconds until the bubbles dim by time alone (the one repaint the wait
/// needs); none once they are dimmed.
fn bubble_wake(idle: f64) -> Option<f64> {
    (idle < bubble::IDLE).then(|| bubble::IDLE - idle)
}

/// The handle is the origin for every round. Its default stays in the
/// clearer side of the stage and a dragged anchor stays where it was dropped.
fn default_ball(view: Rect, primary: Option<crate::auto_ui::PrimaryActor>, avoid: &[[f32; 4]]) -> Pos2 {
    let travel = ball_travel(view);
    if let Some(actor) = primary {
        let [left, top, right, bottom] = actor.bounds;
        let h = (bottom - top) * view.height();
        let [left, y, right] = actor.shoulders.unwrap_or([left, top + (bottom - top) * 0.21, right]);
        let gap = if actor.shoulders.is_some() { (h * 0.24).clamp(23.0, 128.0) } else { (h * 0.09).clamp(23.0, 52.0) };
        let l = view.left() + left * view.width() - gap;
        let r = view.left() + right * view.width() + gap;
        let x = if l >= travel.left() || l - travel.left() >= travel.right() - r { l } else { r };
        return travel.clamp(Pos2::new(x, view.top() + y * view.height()));
    }
    let left = avoid.iter().map(|r| r[0]).fold(1.0, f32::min);
    let right = avoid.iter().map(|r| r[2]).fold(0.0, f32::max);
    let x = if avoid.is_empty() { 0.30 } else if left >= 1.0 - right { left / 2.0 } else { (1.0 + right) / 2.0 };
    ball_travel(view).clamp(view.min + Vec2::new(view.width() * x, view.height() * 0.43))
}

/// Draw the engine's current round in a clear part of the stage. Catalog, pairing and chat
/// controls share the same floating surfaces and keyboard focus order.
fn suggestion_bubbles(ctx: &egui::Context, viewport: Rect, shell: &mut Shell, info: &UiInfo, quiet: bool, actions: &mut Vec<Action>) {
    use crate::control::SuggestionRequest;
    let live = info.suggestions;
    let room = viewport.width() >= 300.0 && viewport.height() >= 260.0;
    if live.enabled && live.feature_tip && !quiet && room {
        bubble_intro::feature_tip(ctx, viewport, info.lang);
    }
    let round = live.menu.current().filter(|_| live.enabled && !quiet && room);
    let now = ctx.input(|i| i.time);
    let state = &mut shell.auto_ui;
    if quiet || round.is_none() || live.menu.collapsed { state.content.release_capture(); }
    let expanded = live.menu.current().filter(|_| live.enabled && !live.menu.collapsed).map(|r| r.id);
    if !quiet || expanded.is_none() {
        state.intro.observe(expanded.is_some(), live.menu.welcome_seen, now, || bubble_intro::reduced_motion(ctx));
    }
    let present = ctx.animate_bool_with_time(suggestions_id().with("present"), round.is_some(), 0.22);
    if present <= 0.0 {
        if round.is_none() {
            *state = AutoUiShell { ball_anchor: state.ball_anchor, intro: std::mem::take(&mut state.intro), ..AutoUiShell::default() };
        }
        return;
    }
    if let Some(round) = round {
        if state.round == round.id {
            state.bubbles.clone_from(&round.bubbles);
        } else {
            state.adopt(round, now);
            state.touched = now;
        }
    }
    let swapping = now - state.entered < bubble::IN;
    let swap = ease_in_out(((now - state.entered) / bubble::IN).clamp(0.0, 1.0) as f32);
    let slide = 10.0 * (1.0 - swap);
    let collapsed = live.menu.collapsed;
    let fold = ease_in_out(ctx.animate_bool_with_time(suggestions_id().with("fold"), collapsed, 0.22));

    let lang = info.lang;
    let s = info.s();
    let home = state.round == crate::auto_ui::ROOT && state.bubbles.iter().all(|b| matches!(b.kind, "enter" | "chat_link"));
    let chat_unavailable = state.chat_unavailable.is_some_and(|at| at.elapsed().as_secs_f32() < 3.0);
    if chat_unavailable {
        ctx.request_repaint_after(std::time::Duration::from_millis(200));
    }
    let requested = state.ball_anchor.map_or_else(
        || default_ball(viewport, live.menu.primary_actor, &live.menu.avoid),
        |anchor| ball_center(viewport, anchor),
    );
    let intro = state.intro.layout(ctx, lang);
    let shortcuts = &live.menu.shortcuts;
    let home_shortcuts = !collapsed && state.round == crate::auto_ui::ROOT && intro.is_none() && !shortcuts.is_empty();
    let (rows, column) = if let Some((_, size)) = &intro {
        (Vec::new(), bubble_layout::column(viewport, requested, std::iter::once(*size), 6.0))
    } else {
        let room = if state.ball_anchor.is_some() && !collapsed {
            ((requested - viewport.min).min(viewport.max - requested) * 2.0 - Vec2::splat(12.0)).max(Vec2::ZERO)
        } else { viewport.size() };
        let tray_space = if home_shortcuts { SHORTCUT_SIZE + bubble::GAP } else { 0.0 };
        let (rows, gap) = bubble_layout::measure(ctx, viewport, room - Vec2::new(0.0, tray_space), state, info, home, chat_unavailable);
        let sizes: Vec<_> = home_shortcuts.then(|| Vec2::new(shortcut_width(shortcuts.len()), SHORTCUT_SIZE))
            .into_iter().chain(rows.iter().map(|row| row.size)).collect();
        let column = bubble_layout::column(viewport, requested, sizes.into_iter(), gap);
        (rows, column)
    };
    let corner = column.button;
    let center = if collapsed && state.ball_anchor.is_some() { requested } else { column.bounds.center() };
    if state.ball_anchor.is_none() && (live.menu.primary_actor.is_some() || !live.menu.avoid.is_empty()) {
        state.ball_anchor = Some(normalized_ball(viewport, center));
    }
    let button_center = corner.center() + (center - corner.center()) * fold;
    let button_rect = Rect::from_center_size(button_center, Vec2::splat(bubble::BUTTON));
    let show_options = !state.intro.showing() && fold < 1.0 && !collapsed;

    // The pointer on the bubbles (or between them) keeps them bright.
    let tray = home_shortcuts.then(|| column.rows[0]);
    let reach = if collapsed { button_rect } else { column.bounds };
    let keyboard_active = ctx.memory(|m| m.focused()).and_then(|id| ctx.read_response(id)).is_some_and(|r| reach.contains(r.rect.center()));
    let had_focus = std::mem::replace(&mut state.had_focus, keyboard_active);
    if swapping || keyboard_active || ctx.pointer_hover_pos().is_some_and(|p| reach.expand(12.0).contains(p)) {
        state.touched = now;
    }
    let idle = bubble_dim(now - state.touched) < 1.0;
    if let Some(wait) = bubble_wake(now - state.touched) {
        // One repaint when the wait is over; none while it lasts.
        ctx.request_repaint_after(std::time::Duration::from_secs_f64(wait + 0.02));
    }
    if swapping {
        ctx.request_repaint();
    }
    let dim = ctx.animate_bool_with_time(suggestions_id().with("idle"), idle, 0.6);
    let shown = ease_in_out(present) * (1.0 + (bubble_dim(bubble::IDLE) - 1.0) * dim);
    let usable = round.is_some();

    if !collapsed && round.is_some() && let Some((galley, _)) = intro {
        if state.intro.draw(ctx, column.rows[0], galley, lang, now) {
            actions.push(Action::Suggestion(SuggestionRequest::AcknowledgeWelcome { from_panel: false }));
        }
    } else if show_options {
        for (i, ((b, row), rect)) in state.bubbles.iter().zip(rows).zip(column.rows.into_iter().skip(usize::from(home_shortcuts))).enumerate() {
            let bubble_layout::Row { galley, size, interactive_content } = row;
            let start = rect.min;
            // Folding: towards the button, fading.
            let toward_ball = center - size * 0.5 - start;
            let pos = start + toward_ball * (fold + (1.0 - fold) * slide.abs() / 25.0);
            let (clicked, closed) = egui::Area::new(suggestions_id().with(i))
                .order(egui::Order::Middle)
                .fixed_pos(pos)
                .interactable(usable && !collapsed)
                .show(ctx, |ui| {
                    ui.set_opacity(shown * swap * (1.0 - fold));
                    if b.kind == "chat_link" {
                        (chat_link(ui, suggestions_id().with(i), galley, size, b.label.get(lang)), false)
                    } else if interactive_content {
                        if let Some(request) = state.content.draw(ui, b, size, info, &mut shell.tracking)
                            && usable && !collapsed {
                            actions.push(Action::Suggestion(request));
                        }
                        if state.content.take_import() && usable && !collapsed {
                            actions.push(Action::ImportModel(0));
                        }
                        (false, false)
                    } else {
                        suggestion_bubble(ui, suggestions_id().with(i), b, galley, size, lang, s, home)
                    }
                })
                .inner;
            if !usable || collapsed {
                continue;
            }
            if closed {
                actions.push(Action::Suggestion(SuggestionRequest::Dismiss { id: b.id.clone(), revision: live.revision }));
            } else if clicked {
                state.touched = now;
                match (b.kind, &b.round, &b.run, &b.prompt) {
                    ("chat_link", ..) => actions.push(Action::Suggestion(SuggestionRequest::ReturnToChat)),
                    ("enter", Some(round), ..) => actions.push(Action::Suggestion(SuggestionRequest::Enter { round: round.to_string(), revision: live.revision })),
                    ("back", ..) => actions.push(Action::Suggestion(SuggestionRequest::Back)),
                    ("action", _, Some(run), _) => {
                        actions.push(Action::Suggestion(SuggestionRequest::Run { id: run.id.to_string(), revision: live.revision, choice: run.choice.clone(), from_panel: false }));
                    }
                    ("prompt", _, _, Some(prompt)) => {
                        state.content.select_prompt(b, prompt.get(lang), &state.bubbles);
                    }
                    _ => {}
                }
            }
        }
    }

    // The handle travels between the group centre and its upper left corner.
    let toggled = egui::Area::new(suggestions_id())
        .order(egui::Order::Middle)
        .fixed_pos(button_rect.min)
        .interactable(round.is_some())
        .show(ctx, |ui| {
            ui.set_opacity(shown);
            let (_, rect) = ui.allocate_space(button_rect.size());
            let response = ui.interact(rect, suggestions_id().with("toggle"), Sense::click_and_drag());
            let label = if collapsed { s.auto_ui_unfold } else { s.auto_ui_fold };
            let hint = match (lang, collapsed) {
                (Lang::ZhTw, true) => "點選展開，拖曳移動",
                (Lang::ZhTw, false) => "點選收合，拖曳移動泡泡",
                (Lang::En, true) => "Click to expand, drag to move",
                (Lang::En, false) => "Click to collapse, drag to move the bubbles",
            };
            response.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, true, label));
            if ui.is_rect_visible(rect) {
                let painter = ui.painter();
                let (rect, fill) = glass::button_face(rect, &response);
                let c = rect.center();
                let radius = CornerRadius::same(12);
                painter.add(egui::epaint::Shadow { offset: [0, 3], blur: 12, spread: 0, color: glass::SHADOW }.as_shape(rect, radius));
                painter.rect_filled(rect, radius, fill);
                painter.rect_stroke(rect, radius, Stroke::new(1.0, glass::EDGE), egui::StrokeKind::Inside);
                let stroke = Stroke::new(1.5, glass::ICON);
                if collapsed {
                    painter.circle_stroke(c, 7.5, stroke);
                    painter.circle_filled(c, 3.8, glass::TEXT);
                } else {
                    painter.line_segment([c + Vec2::new(-5.0, 2.0), c + Vec2::new(0.0, -3.0)], stroke);
                    painter.line_segment([c + Vec2::new(0.0, -3.0), c + Vec2::new(5.0, 2.0)], stroke);
                    painter.line_segment([c + Vec2::new(-5.0, 5.0), c + Vec2::new(5.0, 5.0)], stroke);
                }
                if response.has_focus() { painter.rect_stroke(rect.shrink(2.0), CornerRadius::same(10), Stroke::new(1.5, glass::TEXT), egui::StrokeKind::Inside); }
            }
            let press = state.ball_drag.as_ref().map(|drag| drag.press);
            let moved = state.drag_ball(ctx, &response, viewport, column.bounds, center);
            let clicked = (response.clicked() && !moved).then(|| {
                if ctx.input(|i| i.pointer.primary_released()) {
                    press.or(response.interact_pointer_pos()).unwrap_or(rect.center())
                } else { rect.center() }
            });
            let cursor = if moved { egui::CursorIcon::Grabbing } else { egui::CursorIcon::Grab };
            response.on_hover_cursor(cursor).on_hover_text(hint);
            clicked
        })
        .inner;
    if let Some(tray) = tray && usable && fold <= 0.01 {
        let reduce = shortcuts.iter().any(|s| s.active)
            && *state.shortcut_reduced_motion.get_or_insert_with(|| bubble_intro::reduced_motion(ctx));
        if let Some(round) = draw_shortcuts(ctx, tray, shortcuts, lang, shown, now, reduce) {
            state.touched = now;
            actions.push(Action::Suggestion(SuggestionRequest::Enter { round: round.into(), revision: live.revision }));
        }
    }
    if let Some(pressed) = toggled && round.is_some() {
        let resting = normalized_ball(viewport, if collapsed { pressed } else { center });
        state.ball_anchor = Some(resting);
        state.touched = now;
        actions.push(Action::Suggestion(SuggestionRequest::Collapse { collapsed: !collapsed, from_panel: false }));
    }
    if usable && !collapsed && !live.menu.path.is_empty() && (had_focus || keyboard_active || ctx.pointer_hover_pos().is_some_and(|p| reach.contains(p)))
        && ctx.input_mut(|i| i.consume_key(egui::Modifiers::NONE, egui::Key::Escape)) {
        actions.push(Action::Suggestion(SuggestionRequest::Back));
    }
}

const SHORTCUT_SIZE: f32 = 32.0;
const SHORTCUT_GAP: f32 = 4.0;

fn shortcut_width(count: usize) -> f32 {
    (count as f32 * (SHORTCUT_SIZE + SHORTCUT_GAP) - SHORTCUT_GAP).max(0.0)
}

fn draw_shortcuts(ctx: &egui::Context, tray: Rect, items: &[crate::auto_ui::Shortcut], lang: Lang,
    opacity: f32, now: f64, reduce: bool) -> Option<&'static str> {
    let area = suggestions_id().with("shortcuts");
    egui::Area::new(area).fixed_pos(tray.min).order(egui::Order::Middle).movable(false).show(ctx, |ui| {
        let (bounds, _) = ui.allocate_exact_size(tray.size(), Sense::hover());
        let mut clicked = None;
        for (index, item) in items.iter().enumerate() {
            let rect = Rect::from_min_size(bounds.min + Vec2::new(index as f32 * (SHORTCUT_SIZE + SHORTCUT_GAP), 0.0), Vec2::splat(SHORTCUT_SIZE));
            let response = ui.interact(rect, area.with(item.round), Sense::click()).on_hover_cursor(egui::CursorIcon::PointingHand);
            let status = match (lang, item.active) {
                (Lang::ZhTw, true) => "運作中", (Lang::ZhTw, false) => "閒置",
                (Lang::En, true) => "Active", (Lang::En, false) => "Idle",
            };
            let label = format!("{} · {status}", item.label.get(lang));
            response.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, true, &label));
            let mut painter = ui.painter().clone();
            painter.set_opacity(opacity * if item.active || response.hovered() || response.has_focus() { 1.0 } else { 0.62 });
            let (face, fill) = glass::button_face(rect, &response);
            let corner = CornerRadius::same(if item.active { 8 } else { 16 });
            painter.rect_filled(face, corner, fill);
            painter.rect_stroke(face, corner, Stroke::new(1.0, if response.has_focus() { Color32::WHITE } else { glass::EDGE }), egui::StrokeKind::Inside);
            let icon = Rect::from_center_size(face.center(), Vec2::splat(16.0));
            if !home_bubble_icon(&painter, item.id, icon, glass::ICON) { bubble_glyph(&painter, item.icon, icon, glass::ICON); }
            let light = if item.active && !reduce {
                ctx.request_repaint_after(std::time::Duration::from_millis(60));
                Color32::from_gray((180.0 + 75.0 * (now * std::f64::consts::PI / 1.6).cos()) as u8)
            } else if item.active { Color32::WHITE } else { Color32::GRAY };
            painter.circle_filled(face.right_top() + Vec2::new(-5.5, 5.5), 2.5, light);
            if response.clicked() { clicked = Some(item.round); }
            response.on_hover_text(label);
        }
        clicked
    }).inner
}

fn chat_link(ui: &mut Ui, id: egui::Id, galley: std::sync::Arc<egui::Galley>, size: Vec2, label: &str) -> bool {
    let (rect, _) = ui.allocate_exact_size(size, Sense::hover());
    let response = ui.interact(rect, id.with("run"), Sense::click()).on_hover_cursor(egui::CursorIcon::PointingHand);
    response.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Link, true, label));
    let start = rect.center() - galley.size() * 0.5;
    if response.hovered() || response.has_focus() {
        let y = start.y + galley.size().y;
        ui.painter().hline(start.x..=start.x + galley.size().x, y, Stroke::new(1.0, glass::WEAK));
    }
    ui.painter().galley(start, galley, glass::WEAK);
    response.clicked()
}

/// One bubble: icon and label (click: what the bubble does), and for a
/// suggestion a small cross (click: do not show it again). The hint shows
/// on hover. Whether it was clicked, and whether it was closed.
fn suggestion_bubble(ui: &mut Ui, id: egui::Id, b: &crate::auto_ui::Bubble, galley: std::sync::Arc<egui::Galley>, size: Vec2, lang: Lang, s: &Strings, home: bool) -> (bool, bool) {
    let (rect, _) = ui.allocate_exact_size(size, Sense::hover());
    let close_rect = Rect::from_center_size(Pos2::new(rect.right() - 6.0 - bubble::CLOSE / 2.0, rect.center().y), Vec2::splat(bubble::CLOSE + 4.0));
    let main_rect = if b.dismiss { Rect::from_min_max(rect.min, Pos2::new(close_rect.left(), rect.bottom())) } else { rect };
    let main = ui.interact(main_rect, id.with("run"), Sense::click());
    let label = b.label.get(lang);
    main.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, true, label));
    let close = b.dismiss.then(|| {
        let close = ui.interact(close_rect, id.with("close"), Sense::click());
        close.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, true, format!("{}: {label}", s.auto_ui_dismiss)));
        close
    });
    let close_hovered = close.as_ref().is_some_and(|c| c.hovered());
    if ui.is_rect_visible(rect) {
        let hovered = main.hovered() || close_hovered;
        if hovered {
            ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
        }
        let painter = ui.painter();
        let (rect, fill) = glass::button_face(rect, &main);
        let radius = CornerRadius::same((rect.height() / 2.0) as u8);
        painter.add(egui::epaint::Shadow { offset: [0, 4], blur: 14, spread: 0, color: glass::SHADOW }.as_shape(rect, radius));
        painter.rect_filled(rect, radius, fill);
        painter.rect_stroke(rect, radius, if main.has_focus() { Stroke::new(1.6, glass::TEXT) } else { Stroke::new(1.0, glass::EDGE) }, egui::StrokeKind::Inside);
        // The light edge along the top of the glass.
        if !home {
            painter.line_segment([Pos2::new(rect.left() + 16.0, rect.top() + 1.0), Pos2::new(rect.right() - 16.0, rect.top() + 1.0)], Stroke::new(1.0, glass::SHINE));
        }
        let icon_size = if home { rect.height() * 0.43 } else { bubble::ICON };
        let icon_rect = Rect::from_center_size(Pos2::new(rect.left() + bubble::PAD + icon_size / 2.0, rect.center().y), Vec2::splat(icon_size));
        let (icon, tint) = (b.icon, if b.kind == "back" { glass::WEAK } else if home { glass::TEXT } else { glass::ICON });
        let drawn = (home && home_bubble_icon(painter, &b.id, icon_rect, tint)) ||
            bubble_icon(icon).is_some_and(|role| crate::icons::get(ui.ctx()).is_some_and(|icons| icons.has(role) && icons.paint(ui, role, icon_rect, tint, 0.0)));
        if !drawn {
            bubble_glyph(painter, icon, icon_rect, tint);
        }
        painter.galley(Pos2::new(icon_rect.right() + 8.0, rect.center().y - galley.size().y / 2.0), galley, glass::TEXT);
        if b.dismiss {
            // The cross: quiet until the pointer is on the bubble.
            let c = close_rect.center();
            if close_hovered || close.as_ref().is_some_and(|r| r.has_focus()) {
                painter.circle_filled(c, bubble::CLOSE / 2.0, glass::FILL_HOVER);
            }
            let arm = 3.2;
            let stroke = Stroke::new(1.3, if close_hovered { glass::TEXT } else if hovered { glass::WEAK } else { glass::WEAK.gamma_multiply(0.5) });
            painter.line_segment([c + Vec2::new(-arm, -arm), c + Vec2::new(arm, arm)], stroke);
            painter.line_segment([c + Vec2::new(-arm, arm), c + Vec2::new(arm, -arm)], stroke);
        }
    }
    let clicked = main.clicked();
    let closed = close.as_ref().is_some_and(|c| c.clicked());
    match (&b.hint, b.kind) {
        (Some(hint), _) => {
            main.on_hover_text(hint.get(lang));
        }
        _ => {}
    }
    if let Some(close) = close {
        close.on_hover_text(s.auto_ui_dismiss);
    }
    (clicked, closed)
}

/// Render debug views (crate::debug_view): a small toolbar in the 3D
/// view's bottom-left corner. Closed it shows the current view (click to
/// open, or "Final" to go back); open, one button per view in four rows,
/// the current one highlighted, a tooltip saying what it shows and which
/// objects it covers. Heat-map views get a legend; the ID views name what
/// is under the mouse.
fn debug_view_bar(ctx: &egui::Context, viewport: Rect, settings: &mut Settings) {
    let t = theme();
    let lang = Lang::from_code(&settings.language);
    let (title, rows) = crate::i18n::debug_view_titles(lang);
    let current = settings.display.debug_view;
    let open_id = egui::Id::unique("debug-view-open");
    // Hidden on the normal picture ("Final"): F4 brings it up with the
    // first debug view, choosing "Final" on it hides it again.
    if current == 0 {
        ctx.data_mut(|d| d.insert_temp(open_id, false));
        return;
    }
    let mut open = ctx.data(|d| d.get_temp::<bool>(open_id)).unwrap_or(false);
    let mut chosen = None;
    egui::Area::new(egui::Id::unique("debug-view-bar"))
        .order(egui::Order::Foreground)
        .pivot(egui::Align2::LEFT_BOTTOM)
        .fixed_pos(egui::pos2(viewport.min.x + 8.0, viewport.max.y - 8.0))
        .show(ctx, |ui| {
            Frame::new()
                .fill(t.bar)
                .stroke(Stroke::new(1.0, t.line))
                .corner_radius(CornerRadius::same(6))
                .inner_margin(Margin::same(6))
                .show(ui, |ui| {
                    ui.set_max_width(460.0);
                    ui.horizontal(|ui| {
                        let (name, tip) = crate::i18n::debug_view_text(lang, current as usize);
                        let head = ui.selectable_label(open || current != 0, format!("{title} · {name}")).on_hover_text(tip);
                        if head.clicked() {
                            open = !open;
                        }
                        if current != 0 && ui.small_button(crate::i18n::debug_view_text(lang, 0).0).clicked() {
                            chosen = Some(0);
                        }
                    });
                    if open {
                        for (row, views) in crate::debug_view::GROUPS.iter().enumerate() {
                            ui.horizontal_wrapped(|ui| {
                                ui.label(RichText::new(rows[row]).size(11.0).color(t.weak));
                                for &i in *views {
                                    let (name, tip) = crate::i18n::debug_view_text(lang, i as usize);
                                    if ui.selectable_label(current == i, name).on_hover_text(tip).clicked() {
                                        chosen = Some(i);
                                    }
                                }
                            });
                        }
                    }
                    if crate::debug_view::names(current) {
                        let label = crate::debug_view::pick_label().unwrap_or_else(|| "—".to_string());
                        ui.label(RichText::new(label).monospace().size(11.5).color(t.strong));
                    }
                });
        });
    if let Some(i) = chosen {
        settings.display.debug_view = i;
    }
    ctx.data_mut(|d| d.insert_temp(open_id, open));
    debug_view_legend(ctx, viewport, lang, settings.display.debug_view, settings.post().exposure_ev);
}

/// The active debug view's legend, in the 3D view's top-right corner: the
/// view's name, its colour scale with numbers and the unit, what each
/// colour means, and the number under the mouse (also written next to the
/// pointer). Sized to read on a phone screenshot.
fn debug_view_legend(ctx: &egui::Context, viewport: Rect, lang: Lang, current: u32, raw_exposure_ev: f32) {
    if current == 0 || (current as usize) >= crate::debug_view::VIEWS.len() {
        return;
    }
    let t = theme();
    let zh = matches!(lang, Lang::ZhTw);
    let (name, _) = crate::i18n::debug_view_text(lang, current as usize);
    let legend = crate::debug_view::legend(current);
    // The number (or the name, in the ID views) under the mouse.
    let pointer = ctx.pointer_latest_pos().filter(|p| viewport.contains(*p));
    let readout = pointer.and_then(|_| {
        if crate::debug_view::names(current) {
            crate::debug_view::pick_label()
        } else {
            crate::debug_view::probe_text(current, zh)
        }
    });
    let width = 320.0_f32.min((viewport.width() - 24.0).max(160.0));
    egui::Area::new(egui::Id::unique("debug-view-legend"))
        .order(egui::Order::Foreground)
        .interactable(false)
        .pivot(egui::Align2::RIGHT_TOP)
        .fixed_pos(egui::pos2(viewport.max.x - 8.0, viewport.min.y + 8.0))
        .show(ctx, |ui| {
            Frame::new()
                .fill(t.bar.gamma_multiply(0.94))
                .stroke(Stroke::new(1.0, t.line))
                .corner_radius(CornerRadius::same(6))
                .inner_margin(Margin::same(10))
                .show(ui, |ui| {
                    ui.set_width(width);
                    ui.label(RichText::new(name).size(18.0).strong().color(t.strong));
                    // What the grade metered (the final picture's views).
                    if matches!(current, crate::debug_view::UNGRADED | crate::debug_view::EXPOSURE_ZONES)
                        && let Some(text) = crate::debug_view::grade_text(zh)
                    {
                        ui.label(RichText::new(text).monospace().size(14.0).color(t.strong));
                    }
                    // The raw light: what it is shown with (nothing else).
                    if current == crate::debug_view::RAW {
                        let ev = raw_exposure_ev;
                        let text = if zh {
                            format!("線性 · 手動曝光 {ev:+.1} EV · 沒有色調曲線（超過 1 切白）")
                        } else {
                            format!("linear · manual exposure {ev:+.1} EV · no tone curve (clipped above 1)")
                        };
                        ui.label(RichText::new(text).monospace().size(14.0).color(t.strong));
                    }
                    let Some(legend) = &legend else {
                        if let Some(text) = &readout {
                            ui.label(RichText::new(text).monospace().size(14.0).color(t.strong));
                        }
                        return;
                    };
                    let unit = if zh { legend.unit.0 } else { legend.unit.1 };
                    ui.label(RichText::new(unit).size(13.5).color(t.weak));
                    if legend.scale != crate::debug_view::Scale::None {
                        ui.add_space(2.0);
                        let (rect, _) = ui.allocate_exact_size(egui::vec2(width, 18.0), egui::Sense::hover());
                        let steps = 64;
                        for k in 0..steps {
                            let x0 = rect.min.x + rect.width() * k as f32 / steps as f32;
                            let x1 = rect.min.x + rect.width() * (k + 1) as f32 / steps as f32 + 0.5;
                            let [r, g, b] = crate::debug_view::scale_colour(legend.scale, (k as f32 + 0.5) / steps as f32);
                            ui.painter().rect_filled(Rect::from_min_max(egui::pos2(x0, rect.min.y), egui::pos2(x1, rect.max.y)), 0.0, Color32::from_rgb(r, g, b));
                        }
                        ui.painter().rect_stroke(rect, 0.0, Stroke::new(1.0, t.line), egui::StrokeKind::Outside);
                        // Numbers under the bar, a notch at each.
                        let (labels, _) = ui.allocate_exact_size(egui::vec2(width, 18.0), egui::Sense::hover());
                        let last = legend.ticks.len().saturating_sub(1);
                        for (k, (at, text)) in legend.ticks.iter().enumerate() {
                            let x = rect.min.x + rect.width() * at;
                            ui.painter().line_segment([egui::pos2(x, rect.max.y - 5.0), egui::pos2(x, rect.max.y + 3.0)], Stroke::new(1.5, t.strong));
                            let align = if k == 0 && *at < 0.05 {
                                egui::Align2::LEFT_TOP
                            } else if k == last && *at > 0.95 {
                                egui::Align2::RIGHT_TOP
                            } else {
                                egui::Align2::CENTER_TOP
                            };
                            ui.painter().text(egui::pos2(x, labels.min.y + 3.0), align, *text, egui::FontId::proportional(14.0), t.strong);
                        }
                    }
                    for (rgb, zh_text, en_text) in legend.swatches {
                        ui.horizontal(|ui| {
                            let (swatch, _) = ui.allocate_exact_size(egui::vec2(18.0, 18.0), egui::Sense::hover());
                            ui.painter().rect_filled(swatch, 3.0, Color32::from_rgb(rgb[0], rgb[1], rgb[2]));
                            ui.painter().rect_stroke(swatch, 3.0, Stroke::new(1.0, t.line), egui::StrokeKind::Outside);
                            ui.label(RichText::new(if zh { *zh_text } else { *en_text }).size(14.0).color(t.strong));
                        });
                    }
                    if !crate::debug_view::names(current) && crate::debug_view::picks(current) {
                        ui.add_space(2.0);
                        let text = match &readout {
                            Some(text) => format!("{} {text}", if zh { "滑鼠下：" } else { "Under the mouse:" }),
                            None => (if zh { "滑鼠移到畫面上看數值" } else { "Point at the picture for its value" }).to_string(),
                        };
                        ui.label(RichText::new(text).monospace().size(14.0).color(if readout.is_some() { t.strong } else { t.weak }));
                    }
                });
        });
    // Next to the pointer.
    if let (Some(at), Some(text)) = (pointer, &readout) {
        egui::Area::new(egui::Id::unique("debug-view-readout"))
            .order(egui::Order::Tooltip)
            .interactable(false)
            .fixed_pos(at + Vec2::new(16.0, 18.0))
            .constrain_to(viewport)
            .show(ctx, |ui| {
                Frame::new()
                    .fill(Color32::from_black_alpha(215))
                    .corner_radius(CornerRadius::same(4))
                    .inner_margin(Margin::symmetric(7, 4))
                    .show(ui, |ui| {
                        ui.label(RichText::new(text).monospace().size(15.0).color(Color32::WHITE));
                    });
            });
    }
}

/// Width of the settings panel that floats beside the characters.
pub const FLOATING_PANEL: f32 = 300.0;
/// Room the right-click menu needs (it sits right of the click).
pub const FLOATING_MENU: Vec2 = Vec2::new(190.0, 150.0);
/// Room the close prompt needs in transparent mode (right of the characters).
pub const FLOATING_PROMPT: Vec2 = Vec2::new(330.0, 130.0);

/// Transparent mode: no top bar, no menus, only the right-click menu and
/// the settings panel when they are open. Everything else is the 3D view.
pub fn draw_floating(ui: &mut Ui, shell: &mut Shell, settings: &mut Settings, info: &UiInfo) -> UiOutput {
    let t = theme();
    let s = info.s();
    let mut actions = Vec::new();
    let mut solid = Vec::new();
    if shell.floating_panel {
        let panel = egui::Panel::right("floating-panel")
            .resizable(false)
            .exact_size(FLOATING_PANEL)
            .show_separator_line(false)
            .frame(Frame::new().fill(t.background).corner_radius(CornerRadius::same(8)).inner_margin(Margin::symmetric(8, 8)))
            .show(ui, |ui| card_panel(ui, shell, settings, info, &mut actions));
        solid.push(panel.response.rect);
    }
    let mut viewport = ui.available_rect_before_wrap();
    if shell.close_prompt && !shell.floating_panel {
        // The close prompt sits in the room the window adds on the right.
        viewport.max.x = (viewport.max.x - FLOATING_PROMPT.x).max(viewport.min.x + 1.0);
    } else if shell.floating_menu.is_some() && !shell.floating_panel {
        // The menu sits in the room the window adds on the right.
        viewport.max.x = (viewport.max.x - FLOATING_MENU.x).max(viewport.min.x + 1.0);
    }
    if shell.close_prompt {
        shell.floating_menu = None;
        // Over the settings panel when it is open (same place).
        let beside = if shell.floating_panel {
            Rect::from_min_max(viewport.min, egui::pos2(viewport.max.x - 4.0, viewport.max.y))
        } else {
            viewport
        };
        solid.push(floating_close_prompt(ui, shell, info, beside, &mut actions));
    }
    if let Some(at) = shell.floating_menu {
        let area = egui::Area::new(ui.make_persistent_id("floating-menu"))
            .order(egui::Order::Foreground)
            .fixed_pos(at)
            .show(ui.ctx(), |ui| {
                Frame::popup(ui.style()).fill(t.bar).show(ui, |ui| {
                    ui.set_min_width(FLOATING_MENU.x - 20.0);
                    let item = |ui: &mut Ui, text: &str| {
                        ui.add(egui::Button::new(RichText::new(text).size(12.5)).frame(false).min_size(Vec2::new(FLOATING_MENU.x - 24.0, 24.0)))
                            .clicked()
                    };
                    if item(ui, s.menu_opaque) {
                        actions.push(Action::Transparent(false));
                    }
                    if item(ui, s.menu_settings) {
                        actions.push(Action::FloatingPanel(!shell.floating_panel));
                    }
                    // The pin item: the same icon and state as the top bar's.
                    let role = if info.pinned { "topbar.pin_on" } else { "topbar.pin_off" };
                    let color = if info.pinned { t.strong } else { t.weak };
                    let image = crate::icons::get(ui.ctx()).and_then(|icons| icons.image(ui.ctx(), role, 14.0, color));
                    let text = RichText::new(s.menu_pin).size(12.5).color(if info.pinned { t.strong } else { t.text });
                    let button = match image {
                        Some(image) => egui::Button::image_and_text(image, text),
                        None => egui::Button::new(text),
                    };
                    if ui
                        .add(button.frame(false).selected(info.pinned).min_size(Vec2::new(FLOATING_MENU.x - 24.0, 24.0)))
                        .clicked()
                    {
                        actions.push(Action::Pin(!info.pinned));
                    }
                    if item(ui, s.menu_quit) {
                        actions.push(Action::Close);
                    }
                })
            });
        solid.push(area.response.rect);
        // A press outside closes it; choosing an item does too.
        let pressed = ui.ctx().input(|i| i.pointer.any_pressed()) && !shell.floating_menu_new;
        shell.floating_menu_new = false;
        let inside = ui
            .ctx()
            .input(|i| i.pointer.interact_pos())
            .is_some_and(|p| area.response.rect.contains(p));
        if pressed && !inside || !actions.is_empty() {
            shell.floating_menu = None;
        }
    }
    UiOutput { actions, viewport, solid }
}

// ---------------------------------------------------------------------------
// Top bar

#[derive(Clone, Copy)]
enum Icon {
    Menu,
    Panel,
    Pin,
    Transparent,
    Minimize,
    Maximize,
    Restore,
    Close,
}

fn icon_button(ui: &mut Ui, icon: Icon, active: bool, tip: &str) -> egui::Response {
    let t = theme();
    let (rect, response) = ui.allocate_exact_size(Vec2::new(40.0, TOP_BAR), Sense::click());
    let hovered = response.hovered();
    let painter = ui.painter();
    // Pin and transparent mode are round buttons: a filled grey circle
    // while on (and under the pointer), only the icon otherwise.
    let round = matches!(icon, Icon::Pin | Icon::Transparent);
    if round {
        if active || hovered {
            let fill = if active { t.button_active } else { t.button_hover };
            painter.circle_filled(rect.center(), 13.0, fill);
        }
    } else if hovered {
        let fill = if matches!(icon, Icon::Close) {
            t.close_hover
        } else {
            t.button_hover
        };
        painter.rect_filled(rect, 0.0, fill);
    }
    let color = if hovered || active { t.strong } else { t.weak };
    let stroke = Stroke::new(if active { 1.5 } else { 1.2 }, color);
    let c = rect.center();
    let role = match icon {
        Icon::Menu => "topbar.menu",
        Icon::Panel if active => "topbar.panel.close",
        Icon::Panel => "topbar.panel.open",
        Icon::Pin if active => "topbar.pin_on",
        Icon::Pin => "topbar.pin_off",
        Icon::Transparent => "topbar.transparent",
        Icon::Minimize => "topbar.minimize",
        Icon::Maximize => "topbar.maximize",
        Icon::Restore => "topbar.restore",
        Icon::Close => "topbar.close",
    };
    if let Some(icons) = crate::icons::get(ui.ctx())
        && icons.paint(ui, role, Rect::from_center_size(c, Vec2::splat(16.0)), color, 0.0)
    {
        return response.on_hover_text(tip);
    }
    match icon {
        Icon::Menu => {
            for dy in [-4.5, 0.0, 4.5] {
                painter.line_segment([c + Vec2::new(-7.0, dy), c + Vec2::new(7.0, dy)], stroke);
            }
        }
        Icon::Panel => {
            let r = Rect::from_center_size(c, Vec2::new(16.0, 12.0));
            painter.rect_stroke(r, 2.0, stroke, egui::StrokeKind::Inside);
            let split = r.right() - 6.0;
            if active {
                painter.rect_filled(
                    Rect::from_min_max(Pos2::new(split, r.top()), r.max),
                    CornerRadius::same(2),
                    color.gamma_multiply(0.6),
                );
            }
            painter.line_segment([Pos2::new(split, r.top()), Pos2::new(split, r.bottom())], stroke);
        }
        Icon::Minimize => {
            painter.line_segment([c + Vec2::new(-5.5, 0.5), c + Vec2::new(5.5, 0.5)], stroke);
        }
        Icon::Pin => {
            // A push pin: head, body, needle.
            painter.line_segment([c + Vec2::new(-4.0, -6.0), c + Vec2::new(4.0, -6.0)], stroke);
            painter.line_segment([c + Vec2::new(-2.5, -6.0), c + Vec2::new(-2.5, 0.0)], stroke);
            painter.line_segment([c + Vec2::new(2.5, -6.0), c + Vec2::new(2.5, 0.0)], stroke);
            painter.line_segment([c + Vec2::new(-5.5, 0.5), c + Vec2::new(5.5, 0.5)], stroke);
            painter.line_segment([c + Vec2::new(0.0, 0.5), c + Vec2::new(0.0, 7.0)], stroke);
            if !active {
                // pin-off: a slash through it.
                painter.line_segment([c + Vec2::new(-7.0, -7.0), c + Vec2::new(7.0, 7.0)], stroke);
            }
        }
        Icon::Transparent => {
            // A figure in a dashed frame.
            let r = Rect::from_center_size(c, Vec2::splat(14.0));
            let corners = [r.left_top(), r.right_top(), r.right_bottom(), r.left_bottom(), r.left_top()];
            painter.extend(egui::Shape::dashed_line(&corners, stroke, 2.0, 2.0));
            painter.circle_stroke(c + Vec2::new(0.0, -2.5), 2.0, stroke);
            painter.line_segment([c + Vec2::new(-3.5, 5.0), c + Vec2::new(0.0, 1.0)], stroke);
            painter.line_segment([c + Vec2::new(0.0, 1.0), c + Vec2::new(3.5, 5.0)], stroke);
        }
        Icon::Maximize => {
            let r = Rect::from_center_size(c, Vec2::splat(10.0));
            painter.rect_stroke(r, 0.0, stroke, egui::StrokeKind::Inside);
        }
        Icon::Restore => {
            let back = Rect::from_center_size(c + Vec2::new(1.5, -1.5), Vec2::splat(8.0));
            let front = Rect::from_center_size(c + Vec2::new(-1.5, 1.5), Vec2::splat(8.0));
            painter.line_segment([back.left_top(), back.right_top()], stroke);
            painter.line_segment([back.right_top(), back.right_bottom()], stroke);
            painter.rect_stroke(front, 0.0, stroke, egui::StrokeKind::Inside);
        }
        Icon::Close => {
            painter.line_segment([c + Vec2::new(-5.0, -5.0), c + Vec2::new(5.0, 5.0)], stroke);
            painter.line_segment([c + Vec2::new(-5.0, 5.0), c + Vec2::new(5.0, -5.0)], stroke);
        }
    }
    response.on_hover_text(tip)
}

/// The reload button: a circular arrow, with a dot when a newer version
/// exists (amber) or the last build failed (red); it turns while building.
fn reload_button(ui: &mut Ui, info: &UiInfo) -> egui::Response {
    let t = theme();
    let s = info.s();
    let status = info.reload;
    let (rect, response) = ui.allocate_exact_size(Vec2::new(40.0, TOP_BAR), Sense::click());
    let hovered = response.hovered();
    if hovered && !status.building {
        ui.painter().circle_filled(rect.center(), 13.0, t.button_hover);
    }
    let lit = hovered || status.outdated() || status.building;
    let color = if lit { t.strong } else { t.weak };
    // About one turn a second while building.
    let angle = if status.building { (info.now * std::f64::consts::TAU) as f32 } else { 0.0 };
    let c = rect.center();
    let drawn = crate::icons::get(ui.ctx()).is_some_and(|icons| {
        icons.paint(ui, "topbar.reload", Rect::from_center_size(c, Vec2::splat(16.0)), color, angle)
    });
    if !drawn {
        // An open circle with an arrow head.
        let stroke = Stroke::new(1.2, color);
        let points: Vec<Pos2> = (0..=20)
            .map(|i| {
                let a = angle + 0.5 + i as f32 / 20.0 * 5.0;
                c + Vec2::new(a.cos(), a.sin()) * 6.0
            })
            .collect();
        let tip = *points.last().unwrap_or(&c);
        ui.painter().add(egui::Shape::line(points, stroke));
        ui.painter().line_segment([tip, tip + Vec2::new(0.0, -4.0)], stroke);
        ui.painter().line_segment([tip, tip + Vec2::new(4.0, 0.0)], stroke);
    }
    let dot = if status.error.is_some() && !status.building {
        Some(Color32::from_rgb(0xe0, 0x5a, 0x4f))
    } else if status.outdated() && !status.building {
        Some(Color32::from_rgb(0xe8, 0xa6, 0x3a))
    } else {
        None
    };
    if let Some(dot) = dot {
        ui.painter().circle_filled(c + Vec2::new(7.5, -7.0), 3.0, dot);
    }
    let tip = if status.building {
        s.reload_building.to_string()
    } else if let Some(error) = &status.error {
        format!("{}
{}", fill(s.reload_failed, error), s.reload)
    } else if status.source_changed {
        s.reload_source_changed.to_string()
    } else if status.newer_build {
        s.reload_newer_build.to_string()
    } else {
        s.reload.to_string()
    };
    response.on_hover_text(tip)
}

fn top_bar(ui: &mut Ui, shell: &mut Shell, info: &UiInfo, actions: &mut Vec<Action>) {
    let t = theme();
    let s = info.s();
    let bar = ui.max_rect();
    // Added first, so every button placed afterwards wins the clicks.
    let drag = ui.interact(bar, ui.scope_id().with("drag"), Sense::click_and_drag());
    if drag.drag_started() {
        actions.push(Action::DragWindow);
    }
    if drag.double_clicked() {
        actions.push(Action::ToggleMaximize);
    }

    ui.spacing_mut().item_spacing.x = 0.0;
    let mut controls = ui.new_child(
        UiBuilder::new()
            .id_salt("controls")
            .max_rect(bar)
            .layout(Layout::right_to_left(Align::Center)),
    );
    top_bar_controls(&mut controls, shell, info, actions);

    let mut left = ui.new_child(
        UiBuilder::new()
            .id_salt("workspace")
            .max_rect(bar)
            .layout(Layout::left_to_right(Align::Center)),
    );
    let menu = icon_button(&mut left, Icon::Menu, shell.left_open, s.tip_left_menu);
    crate::tutorial::mark_target(ui.ctx(), crate::tutorial::Target::Menu, menu.rect);
    if menu.clicked() {
        shell.left_open = !shell.left_open;
    }

    let gap = 8.0;
    let title_right = controls.min_rect().left() - gap;
    left.add_space(gap);
    let workspace_left = left.cursor().left();
    // A long workspace name can use at most half the space between the buttons.
    let workspace_width = (title_right - workspace_left) / 2.0;
    let status = if info.unsaved {
        let font = FontId::proportional(11.5);
        let status = ui.painter().layout_no_wrap(format!("● {}", s.unsaved), font.clone(), t.weak);
        Some(if status.size().x <= workspace_width / 2.0 {
            status
        } else {
            ui.painter().layout_no_wrap("●".to_string(), font, t.weak)
        })
    } else {
        None
    };
    let status_width = status.as_ref().map_or(0.0, |galley| galley.size().x + gap);
    let mut workspace = left.new_child(UiBuilder::new().max_rect(Rect::from_min_max(
        left.cursor().left_top(),
        Pos2::new(workspace_left + (workspace_width - status_width).max(0.0), bar.bottom()),
    )));
    let name = info
        .workspace
        .map(settings::workspace_name)
        .unwrap_or_else(|| s.unnamed_workspace.to_string());
    let label = workspace
        .add(
            egui::Label::new(RichText::new(&name).color(t.text).size(13.0))
                .truncate()
                .sense(Sense::click())
                .selectable(false)
                .show_tooltip_when_elided(false),
        )
        .on_hover_text(format!("{name}\n{}", s.tip_workspace));
    if label.clicked() {
        shell.left_open = true;
    }
    left.advance_cursor_after_rect(label.rect);
    if let Some(status) = status {
        left.add_space(gap);
        left.add(egui::Label::new(status).selectable(false)).on_hover_text(s.unsaved_tip);
    }

    let title_rect = Rect::from_min_max(
        Pos2::new(left.min_rect().right() + gap, bar.top()),
        Pos2::new(title_right, bar.bottom()),
    );
    if title_rect.width() > 0.0 {
        // Keep the title centred when it fits, using only the space between the groups.
        let build = crate::build_info::Identity::this_build().label();
        let title = match info.model_title {
            Some(model) => format!("{build} · {model}"),
            None => build,
        };
        let mut job = egui::text::LayoutJob::simple_singleline(title.clone(), FontId::proportional(13.0), t.weak);
        job.wrap.max_width = title_rect.width();
        job.wrap.max_rows = 1;
        job.wrap.break_anywhere = true;
        let galley = ui.painter().layout_job(job);
        let x = (bar.center().x - galley.size().x / 2.0)
            .max(title_rect.left())
            .min((title_rect.right() - galley.size().x).max(title_rect.left()));
        let position = Pos2::new(x, bar.center().y - galley.size().y / 2.0);
        if galley.elided {
            let text_rect = Rect::from_min_size(position, galley.size()).intersect(title_rect);
            ui.interact(text_rect, ui.scope_id().with("build-title"), Sense::hover())
                .on_hover_text(title);
        }
        ui.painter().with_clip_rect(title_rect).galley(position, galley, t.weak);
    }
}

fn top_bar_controls(ui: &mut Ui, shell: &mut Shell, info: &UiInfo, actions: &mut Vec<Action>) {
    let s = info.s();
    if icon_button(ui, Icon::Close, false, s.close).clicked() {
        actions.push(Action::Close);
    }
    let (icon, tip) = if info.maximized {
        (Icon::Restore, s.restore)
    } else {
        (Icon::Maximize, s.maximize)
    };
    if icon_button(ui, icon, false, tip).clicked() {
        actions.push(Action::ToggleMaximize);
    }
    if icon_button(ui, Icon::Minimize, false, s.minimize).clicked() {
        actions.push(Action::Minimize);
    }
    ui.add_space(6.0);
    if icon_button(ui, Icon::Panel, shell.right_open, s.tip_card_panel).clicked() {
        shell.right_open = !shell.right_open;
    }
    let pin = icon_button(ui, Icon::Pin, info.pinned, s.tip_pin);
    crate::tutorial::mark_target(ui.ctx(), crate::tutorial::Target::Pin, pin.rect);
    if pin.clicked() {
        actions.push(Action::Pin(!info.pinned));
    }
    let tip = if info.transparent_capable { s.tip_transparent } else { s.transparent_unsupported };
    let transparent = ui
        .add_enabled_ui(info.transparent_capable, |ui| icon_button(ui, Icon::Transparent, false, tip))
        .inner;
    crate::tutorial::mark_target(ui.ctx(), crate::tutorial::Target::Transparent, transparent.rect);
    if transparent.clicked() {
        actions.push(Action::Transparent(true));
    }
    if info.reload.available && reload_button(ui, info).clicked() {
        actions.push(Action::Reload);
    }
}

/// "Save changes?" with save (then close), don't save (close), cancel.
fn close_prompt(ui: &mut Ui, shell: &mut Shell, info: &UiInfo, actions: &mut Vec<Action>) {
    let modal = egui::Modal::new(ui.make_persistent_id("close-prompt")).show(ui.ctx(), |ui| {
        ui.set_width(320.0);
        close_prompt_body(ui, shell, info, actions);
    });
    if modal.should_close() {
        shell.close_prompt = false;
    }
}

/// The question and the three buttons of the close prompt.
fn close_prompt_body(ui: &mut Ui, shell: &mut Shell, info: &UiInfo, actions: &mut Vec<Action>) {
    let t = theme();
    let s = info.s();
    ui.label(RichText::new(s.close_title).size(15.0).color(t.strong));
    ui.add_space(12.0);
    ui.horizontal(|ui| {
        if ui.button(RichText::new(s.save_and_close).size(12.5)).clicked() {
            actions.push(Action::SaveAndClose);
            shell.close_prompt = false;
        }
        if ui.button(RichText::new(s.close_without_saving).size(12.5)).clicked() {
            actions.push(Action::CloseNow);
            shell.close_prompt = false;
        }
        if ui.button(RichText::new(s.cancel).size(12.5)).clicked() {
            shell.close_prompt = false;
        }
    });
}

/// Transparent mode's close prompt: an opaque card in the room the window
/// adds right of the characters, vertically centred on them. No dimmed
/// backdrop (a modal's would cover the whole transparent window in grey),
/// and the rest of the window stays click-through. Escape cancels.
fn floating_close_prompt(ui: &mut Ui, shell: &mut Shell, info: &UiInfo, viewport: Rect, actions: &mut Vec<Action>) -> Rect {
    let t = theme();
    let at = egui::pos2(viewport.max.x + 8.0, (viewport.center().y - FLOATING_PROMPT.y / 2.0).max(viewport.min.y + 8.0));
    let area = egui::Area::new(ui.make_persistent_id("floating-close-prompt"))
        .order(egui::Order::Foreground)
        .fixed_pos(at)
        .show(ui.ctx(), |ui| {
            Frame::popup(ui.style()).fill(t.bar).inner_margin(Margin::same(12)).show(ui, |ui| {
                ui.set_width(FLOATING_PROMPT.x - 40.0);
                close_prompt_body(ui, shell, info, actions);
            })
        });
    if ui.ctx().input(|i| i.key_pressed(egui::Key::Escape)) {
        shell.close_prompt = false;
    }
    area.response.rect
}

// ---------------------------------------------------------------------------
// Left menu

fn section(ui: &mut Ui, text: &str) {
    ui.add_space(6.0);
    ui.label(RichText::new(text).size(11.0).color(theme().weak));
    ui.add_space(2.0);
}

/// One row of the menu: icon, label, and a small arrow when it opens a
/// drop-down list. Brighter when hovered; disabled rows are dim.
fn menu_row(ui: &mut Ui, icon: Option<&str>, label: &str, enabled: bool, dropdown: bool) -> egui::Response {
    let t = theme();
    let sense = if enabled { Sense::click() } else { Sense::hover() };
    let (rect, response) = ui.allocate_exact_size(Vec2::new(ui.available_width(), 30.0), sense);
    let hovered = enabled && response.hovered();
    if hovered {
        ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
        ui.painter().rect_filled(rect, CornerRadius::same(5), t.button_hover);
    }
    let color = if !enabled {
        t.disabled
    } else if hovered {
        t.strong
    } else {
        t.text
    };
    let mut x = rect.left() + 10.0;
    if let Some(role) = icon {
        if let Some(icons) = crate::icons::get(ui.ctx()) {
            icons.paint(
                ui,
                role,
                Rect::from_center_size(Pos2::new(x + 7.0, rect.center().y), Vec2::splat(16.0)),
                color,
                0.0,
            );
        }
        x += 26.0;
    }
    ui.painter().text(
        Pos2::new(x, rect.center().y),
        Align2::LEFT_CENTER,
        label,
        FontId::proportional(13.5),
        color,
    );
    if dropdown {
        let c = Pos2::new(rect.right() - 14.0, rect.center().y);
        let drawn = crate::icons::get(ui.ctx()).is_some_and(|icons| {
            icons.paint(ui, "expander.expanded", Rect::from_center_size(c, Vec2::splat(14.0)), t.weak, 0.0)
        });
        if !drawn {
            ui.painter().add(egui::Shape::convex_polygon(
                vec![c + Vec2::new(-4.0, -2.0), c + Vec2::new(4.0, -2.0), c + Vec2::new(0.0, 2.5)],
                t.weak,
                Stroke::NONE,
            ));
        }
    }
    response
}

/// An entry of a drop-down list, with its icon when it has one.
fn menu_item(ui: &mut Ui, role: Option<&str>, text: &str, enabled: bool) -> egui::Response {
    let t = theme();
    let color = if enabled { t.text } else { t.disabled };
    let image = role
        .zip(crate::icons::get(ui.ctx()))
        .and_then(|(role, icons)| icons.image(ui.ctx(), role, 14.0, color));
    let button = match image {
        Some(image) => egui::Button::image_and_text(image, text),
        None => egui::Button::new(text),
    };
    ui.add_enabled(enabled, button.frame(false))
}

/// The workflow's expression shortcuts: key (click, then press the key),
/// expression and mode, and a remove button; an add button below.
/// Character row `group`'s expression shortcuts (its own Key Bind nodes):
/// key (click, then press the key), expression, mode, remove; add below. A
/// key that another row also uses is marked, and so is an expression this
/// character's model does not have.
fn hotkey_rows(
    ui: &mut Ui,
    flow: &mut Value,
    group: usize,
    capture: &mut Option<String>,
    missing: &[String],
    s: &Strings,
) {
    let t = theme();
    if !flow
        .get("nodes")
        .and_then(Value::as_array)
        .is_some_and(|nodes| nodes.iter().any(|n| n.get("type").and_then(Value::as_str) == Some("keybind.expressions")))
    {
        ui.label(RichText::new(s.hotkeys_none).size(11.0).color(t.disabled));
        return;
    }
    let mut remove = None;
    let others: Vec<String> = animate::shortcuts(flow)
        .iter()
        .filter(|s| s.group != group && !s.key.is_empty())
        .map(animate::Shortcut::label)
        .collect();
    for shortcut in animate::shortcuts_of(flow, group) {
        let id = shortcut.id.clone();
        let duplicate = !shortcut.key.is_empty() && others.contains(&shortcut.label());
        let lacking = missing.contains(&shortcut.expression);
        ui.horizontal(|ui| {
            let waiting = capture.as_deref() == Some(id.as_str());
            let label = if waiting {
                s.hotkeys_press.to_string()
            } else if shortcut.key.is_empty() {
                s.hotkeys_unset.to_string()
            } else {
                shortcut.label()
            };
            let color = if waiting || shortcut.key.is_empty() { t.weak } else { t.text };
            let button = egui::Button::new(RichText::new(label).size(12.0).color(color))
                .min_size(Vec2::new(92.0, 20.0))
                .selected(waiting);
            if ui.add(button).on_hover_text(&id).clicked() {
                *capture = if waiting { None } else { Some(id.clone()) };
            }
            let mut expression = shortcut.expression.clone();
            egui::ComboBox::from_id_salt(("hotkey-expression", &id))
                .selected_text(RichText::new(&expression).size(12.0))
                .width(78.0)
                .show_ui(ui, |ui| {
                    for name in animate::PRESET_EXPRESSIONS {
                        ui.selectable_value(&mut expression, name.to_string(), name);
                    }
                });
            if expression != shortcut.expression {
                animate::set_shortcut_param(flow, &id, "expression", Value::from(expression));
            }
            if ui
                .add(egui::Button::new(RichText::new("×").size(12.0).color(t.weak)).frame(false))
                .clicked()
            {
                remove = Some(id.clone());
            }
        });
        // Mode on its own line: the menu is narrow.
        ui.horizontal(|ui| {
            ui.add_space(4.0);
            let current = animate::SHORTCUT_MODES
                .iter()
                .position(|m| *m == shortcut.mode)
                .unwrap_or(0);
            let mut chosen = current;
            for (index, label) in s.hotkey_modes.iter().enumerate() {
                ui.selectable_value(&mut chosen, index, RichText::new(*label).size(11.0));
            }
            if chosen != current {
                animate::set_shortcut_param(flow, &id, "mode", Value::from(animate::SHORTCUT_MODES[chosen]));
            }
            if duplicate {
                ui.label(RichText::new(s.hotkey_duplicate).size(10.5).color(t.weak))
                    .on_hover_text(s.hotkey_duplicate_tip);
            }
            if lacking {
                ui.label(RichText::new(s.hotkey_missing).size(10.5).color(t.weak));
            }
        });
        ui.add_space(3.0);
    }
    if let Some(id) = remove {
        animate::remove_shortcut(flow, &id);
        if capture.as_deref() == Some(id.as_str()) {
            *capture = None;
        }
    }
    if ui
        .add(egui::Button::new(RichText::new(s.hotkeys_add).size(12.0).color(t.weak)).frame(false))
        .clicked()
        && let Some(id) = animate::add_shortcut(flow, group)
    {
        *capture = Some(id);
    }
    ui.add_space(4.0);
    ui.label(RichText::new(s.hotkeys_note).size(11.0).color(t.disabled));
}

/// A drop-down list under a menu row.
fn dropdown(response: &egui::Response, add: impl FnOnce(&mut Ui)) {
    egui::Popup::menu(response)
        .width(response.rect.width() - 8.0)
        .show(|ui| {
            ui.set_min_width(response.rect.width() - 24.0);
            add(ui);
        });
}

fn left_menu(ui: &mut Ui, shell: &mut Shell, info: &UiInfo, actions: &mut Vec<Action>) {
    let page = &mut shell.left_page;
    let workspaces_open = &mut shell.workspaces_open;
    let t = theme();
    let s = info.s();
    if *page == LeftPage::About {
        if menu_row(ui, None, s.back, true, false).clicked() {
            *page = LeftPage::Main;
        }
        section(ui, s.about);
        ui.label(RichText::new(crate::build_info::Identity::this_build().label()).size(13.0).color(t.text));
        ui.add_space(6.0);
        ui.label(
            RichText::new(fill(s.about_icons, crate::icons::LUCIDE_VERSION))
                .size(12.0)
                .color(t.weak),
        );
        ui.add_space(4.0);
        egui::ScrollArea::vertical().show(ui, |ui| {
            ui.add(
                egui::Label::new(
                    RichText::new(format!("{}\n\nVMCFacial\n{}\n\nMediaPipe canonical face mesh\n{}",
                        crate::icons::LUCIDE_LICENSE,
                        include_str!("../assets/capture-face/LICENSE-VMCFacial"),
                        include_str!("../assets/capture-face/LICENSE-MediaPipe")))
                        .font(FontId::monospace(10.5))
                        .color(t.weak),
                )
                .wrap(),
            );
        });
        return;
    }
    if *page == LeftPage::Shortcuts {
        if menu_row(ui, None, s.back, true, false).clicked() {
            *page = LeftPage::Main;
        }
        section(ui, s.shortcuts);
        egui::ScrollArea::vertical().show(ui, |ui| {
            egui::Grid::new("shortcuts")
                .num_columns(2)
                .spacing(Vec2::new(8.0, 5.0))
                .show(ui, |ui| {
                    for (index, what) in s.shortcut_actions.iter().enumerate() {
                        ui.label(RichText::new(shortcut_key(info.lang, index)).size(12.0).color(t.text));
                        ui.label(RichText::new(*what).size(12.0).color(t.weak));
                        ui.end_row();
                    }
                });
            ui.add_space(6.0);
            ui.label(RichText::new(s.shortcuts_note).size(11.0).color(t.disabled));
            ui.add_space(6.0);
            ui.label(RichText::new(s.hotkeys_in_cards).size(11.0).color(t.weak));
        });
        return;
    }

    ui.spacing_mut().item_spacing.y = 2.0;
    if menu_row(ui, Some("sidebar.workspace.new"), s.new_workspace, true, false)
        .on_hover_text(s.new_workspace_tip)
        .clicked()
    {
        actions.push(Action::NewWorkspace);
    }
    if menu_row(ui, Some("sidebar.workspace.open"), s.open_folder, true, false)
        .on_hover_text(s.open_folder_tip)
        .clicked()
    {
        actions.push(Action::OpenFolder);
    }
    if menu_row(ui, Some("sidebar.save"), s.save, info.workspace.is_some(), false)
        .on_hover_text(s.save_tip)
        .clicked()
    {
        actions.push(Action::SaveWorkspace);
    }
    let edit = menu_row(ui, Some("edit.undo"), s.edit, true, true);
    dropdown(&edit, |ui| {
        if menu_item(ui, Some("edit.undo"), &fill(s.undo_n, info.undo), info.undo > 0)
            .on_hover_text("Ctrl+Z")
            .clicked()
        {
            actions.push(Action::Undo);
        }
        if menu_item(ui, Some("edit.redo"), &fill(s.redo_n, info.redo), info.redo > 0)
            .on_hover_text("Ctrl+Y / Ctrl+Shift+Z")
            .clicked()
        {
            actions.push(Action::Redo);
        }
    });
    if menu_row(ui, Some("sidebar.tutorial"), s.tutorial, true, false)
        .on_hover_text(s.tutorial_tip)
        .clicked()
    {
        shell.tutorial = Some(crate::tutorial::Tutorial::new(crate::tutorial::start_lang(info.install_lang, info.lang)));
    }
    let settings_row = menu_row(ui, Some("sidebar.settings"), s.settings, true, true);
    dropdown(&settings_row, |ui| {
        if menu_item(ui, Some("sidebar.shortcuts"), s.shortcuts, true).clicked() {
            *page = LeftPage::Shortcuts;
        }
        if menu_item(ui, Some("sidebar.refresh"), s.refresh, true)
            .on_hover_text(s.refresh_tip)
            .clicked()
        {
            actions.push(Action::RefreshLists);
        }
        if menu_item(ui, None, s.about, true).clicked() {
            *page = LeftPage::About;
        }
        ui.separator();
        for (name, tip) in [(s.theme, s.not_done), (s.gpu_backend, s.gpu_backend_tip)] {
            menu_item(ui, None, name, false).on_disabled_hover_text(tip);
        }
    });

    // The workspace folders, like a project list: a header that folds.
    ui.add_space(14.0);
    let mut state = fold_state(ui, "workspace-list", *workspaces_open);
    let openness = state.openness(ui.ctx());
    let (rect, header) = ui.allocate_exact_size(Vec2::new(ui.available_width(), 24.0), Sense::click());
    let hovered = header.hovered();
    if hovered {
        ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
        ui.painter().rect_filled(rect, CornerRadius::same(4), t.button_hover);
    }
    let color = if hovered { t.strong } else { t.weak };
    let title = ui.painter().text(
        Pos2::new(rect.left() + 10.0, rect.center().y),
        Align2::LEFT_CENTER,
        s.workspaces,
        FontId::proportional(12.5),
        color,
    );
    paint_chevron(ui, Pos2::new(title.right() + 12.0, rect.center().y), openness, color);
    if openness < 1.0 && !info.workspaces.is_empty() {
        ui.painter().text(
            Pos2::new(title.right() + 26.0, rect.center().y),
            Align2::LEFT_CENTER,
            info.workspaces.len().to_string(),
            FontId::proportional(11.0),
            t.disabled.gamma_multiply(1.0 - openness),
        );
    }
    if header.clicked() {
        *workspaces_open = !*workspaces_open;
        state.set_open(*workspaces_open);
    }
    state.show_body_unindented(ui, |ui| {
    if info.workspaces.is_empty() {
        ui.label(RichText::new(s.no_workspaces).size(12.0).color(t.disabled));
    }
    egui::ScrollArea::vertical().show(ui, |ui| {
        for (name, path) in info.workspaces {
            let current = info.workspace == Some(path.as_str());
            let (rect, response) =
                ui.allocate_exact_size(Vec2::new(ui.available_width(), 28.0), Sense::click());
            if current {
                ui.painter().rect_filled(rect, CornerRadius::same(5), t.button_active);
            } else if response.hovered() {
                ui.painter().rect_filled(rect, CornerRadius::same(5), t.button_hover);
            }
            let color = if current || response.hovered() { t.strong } else { t.text };
            if let Some(icons) = crate::icons::get(ui.ctx()) {
                icons.paint(
                    ui,
                    "sidebar.workspace",
                    Rect::from_center_size(Pos2::new(rect.left() + 17.0, rect.center().y), Vec2::splat(15.0)),
                    color,
                    0.0,
                );
            }
            ui.painter().text(
                Pos2::new(rect.left() + 34.0, rect.center().y),
                Align2::LEFT_CENTER,
                name,
                FontId::proportional(13.0),
                color,
            );
            if response
                .on_hover_cursor(egui::CursorIcon::PointingHand)
                .on_hover_text(path.as_str())
                .clicked()
                && !current
            {
                actions.push(Action::LoadWorkspace(path.clone()));
            }
        }
    });
    });
}

// ---------------------------------------------------------------------------
// Cards

/// A small on / off switch: light track when on, dark when off.
pub(crate) fn switch(ui: &mut Ui, on: &mut bool) -> egui::Response {
    let t = theme();
    let size = Vec2::new(26.0, 14.0);
    let (rect, mut response) = ui.allocate_exact_size(size, Sense::click());
    if response.clicked() {
        *on = !*on;
        response.mark_changed();
    }
    let k = ui.ctx().animate_bool_responsive(response.id, *on);
    let fill = t.switch_off.lerp_to_gamma(t.switch_on, k);
    ui.painter().rect_filled(rect, CornerRadius::same(7), fill);
    if response.hovered() {
        ui.painter().rect_stroke(
            rect,
            CornerRadius::same(7),
            Stroke::new(1.0, t.weak),
            egui::StrokeKind::Outside,
        );
    }
    let x = egui::lerp(rect.left() + 7.0..=rect.right() - 7.0, k);
    ui.painter().circle_filled(
        Pos2::new(x, rect.center().y),
        5.0,
        t.knob_off.lerp_to_gamma(t.knob_on, k),
    );
    response
}

/// A small triangle that turns from pointing right (folded) to pointing
/// down (open) as `openness` goes from 0 to 1.
fn paint_chevron(ui: &Ui, center: Pos2, openness: f32, color: Color32) {
    let angle = openness * std::f32::consts::FRAC_PI_2;
    // The Lucide arrow, turned as the row opens.
    if let Some(icons) = crate::icons::get(ui.ctx())
        && icons.paint(ui, "expander.collapsed", Rect::from_center_size(center, Vec2::splat(14.0)), color, angle)
    {
        return;
    }
    let painter = ui.painter();
    let rotation = egui::emath::Rot2::from_angle(angle);
    let points = [Vec2::new(-2.5, -4.5), Vec2::new(4.0, 0.0), Vec2::new(-2.5, 4.5)]
        .map(|p| center + rotation * p)
        .to_vec();
    painter.add(egui::Shape::convex_polygon(points, color, Stroke::NONE));
}

/// The open / closed state of a card or row, animated by egui.
fn fold_state(ui: &Ui, salt: &str, open: bool) -> egui::collapsing_header::CollapsingState {
    let id = ui.make_persistent_id(("fold", salt));
    let mut state =
        egui::collapsing_header::CollapsingState::load_with_default_open(ui.ctx(), id, open);
    state.set_open(open);
    state
}

/// One card: a line with icon, name, value, switch and a chevron; the
/// details open in place below it with a short animation. Grey cards
/// (`planned`) have no switch; their details say what is planned.
#[allow(clippy::too_many_arguments)]
pub(crate) fn card(
    ui: &mut Ui,
    shell: &mut Shell,
    key: &str,
    icon: &str,
    title: &str,
    value: &str,
    toggle: Option<&mut bool>,
    planned: bool,
    body: impl FnOnce(&mut Ui, &mut Shell),
) {
    let t = theme();
    let width = ui.available_width();
    let (rect, row) = ui.allocate_exact_size(Vec2::new(width, CARD_HEIGHT), Sense::click());
    let open = shell.open_card.as_deref() == Some(key);
    let selected = shell.selected_card.as_deref() == Some(key);
    if shell.reveal_card.as_deref() == Some(key) {
        // A suggestion opened this card: bring it into view.
        row.scroll_to_me(Some(Align::Min));
        shell.reveal_card = None;
    }
    let mut state = fold_state(ui, key, open);
    let openness = state.openness(ui.ctx());
    let hovered = row.hovered();
    if hovered {
        ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
    }
    let fill = if hovered {
        t.card_hover
    } else if open {
        t.card_open
    } else {
        t.card
    };
    let painter = ui.painter_at(rect);
    painter.rect_filled(rect, CornerRadius::same(4), fill);
    // An AI just changed this card: its colour around the card, and what it
    // changed in place of the value.
    let mark = agent_mark(ui.ctx(), key);
    if ui.is_rect_visible(rect) {
        let visible = rect.intersect(ui.clip_rect());
        ui.ctx().data_mut(|d| {
            d.get_temp_mut_or_default::<CardRects>(card_rects_id()).insert(key.to_string(), visible);
        });
    }
    if let Some(mark) = &mark {
        painter.rect_stroke(
            rect.shrink(1.0),
            CornerRadius::same(4),
            Stroke::new(2.0, Color32::from_rgb(mark.color[0], mark.color[1], mark.color[2])),
            egui::StrokeKind::Inside,
        );
        ui.ctx().request_repaint_after(std::time::Duration::from_millis(500));
    }
    if (selected || hovered) && mark.is_none() {
        painter.rect_stroke(
            rect.shrink(0.75),
            CornerRadius::same(4),
            Stroke::new(if selected { 1.5 } else { 1.0 }, if selected { t.weak } else { t.line }),
            egui::StrokeKind::Inside,
        );
    }
    let text_color = if planned {
        if hovered { t.weak } else { t.disabled }
    } else if open || selected || hovered {
        t.strong
    } else {
        t.text
    };
    // The card's icon (a Lucide role), or for AI cards that bring their own
    // short text, that text in a small box.
    let icon_rect = Rect::from_center_size(
        Pos2::new(rect.left() + 15.0, rect.center().y),
        Vec2::splat(18.0),
    );
    let icon_color = if planned {
        t.disabled
    } else if open || selected || hovered {
        t.strong
    } else {
        t.icon_text
    };
    let drawn = crate::icons::get(ui.ctx()).is_some_and(|icons| {
        icons.has(icon) && icons.paint(ui, icon, icon_rect.shrink(1.0), icon_color, 0.0)
    });
    if !drawn {
        painter.rect_filled(
            icon_rect,
            CornerRadius::same(4),
            if planned { t.icon_box_planned } else { t.icon_box },
        );
        painter.text(
            icon_rect.center(),
            Align2::CENTER_CENTER,
            icon,
            FontId::proportional(11.0),
            icon_color,
        );
    }
    // Name.
    let name = painter.text(
        Pos2::new(icon_rect.right() + 7.0, rect.center().y),
        Align2::LEFT_CENTER,
        title,
        FontId::proportional(12.5),
        text_color,
    );

    // Chevron at the right edge, then the switch, then the value cut to the
    // room left.
    let chevron_color = if hovered || open { t.strong } else { t.weak };
    paint_chevron(
        ui,
        Pos2::new(rect.right() - 12.0, rect.center().y),
        openness,
        chevron_color,
    );
    let mut right = rect.right() - 24.0;
    let mut toggled = false;
    if let Some(on) = toggle {
        let switch_rect = Rect::from_min_size(
            Pos2::new(right - 26.0, rect.center().y - 7.0),
            Vec2::new(26.0, 14.0),
        );
        let mut child = ui.new_child(UiBuilder::new().max_rect(switch_rect));
        toggled = switch(&mut child, on).clicked();
        right = switch_rect.left() - 8.0;
    }
    let room = right - name.right() - 10.0;
    let value_color = if planned { t.disabled } else { t.weak };
    let mark_text = mark.as_ref().map(|m| format!("{} · {}", m.name, m.text));
    let value = mark_text.as_deref().unwrap_or(value);
    let value_color = mark.as_ref().map_or(value_color, |m| Color32::from_rgb(m.color[0], m.color[1], m.color[2]));
    if room > 16.0 && !value.is_empty() {
        let width_of = |text: String| {
            ui.painter()
                .layout_no_wrap(text, FontId::proportional(11.5), value_color)
                .size()
                .x
        };
        let text = if width_of(value.to_string()) > room {
            // Cut by characters until it fits, with an ellipsis.
            let mut cut: String = value.to_string();
            while !cut.is_empty() && width_of(format!("{cut}…")) > room {
                cut.pop();
            }
            format!("{cut}…")
        } else {
            value.to_string()
        };
        painter.text(
            Pos2::new(right, rect.center().y),
            Align2::RIGHT_CENTER,
            text,
            FontId::proportional(11.5),
            value_color,
        );
    }

    if row.clicked() && !toggled {
        shell.open_card = if open { None } else { Some(key.to_string()) };
        shell.selected_card = Some(key.to_string());
        state.set_open(!open);
    }
    if toggled {
        shell.selected_card = Some(key.to_string());
    }
    state.show_body_unindented(ui, |ui| {
        Frame::new()
            .fill(t.card_open)
            .stroke(Stroke::new(1.0, t.line))
            .corner_radius(CornerRadius {
                nw: 0,
                ne: 0,
                sw: 4,
                se: 4,
            })
            .inner_margin(Margin {
                left: 10,
                right: 8,
                top: 6,
                bottom: 8,
            })
            .show(ui, |ui| {
                ui.set_width(ui.available_width());
                body(ui, shell);
            });
    });
    ui.add_space(3.0);
}

/// Label on the left, control filling the rest.
pub(crate) fn field(ui: &mut Ui, label: &str, add: impl FnOnce(&mut Ui) -> egui::Response) -> egui::Response {
    ui.horizontal(|ui| {
        let (rect, _) = ui.allocate_exact_size(Vec2::new(64.0, 20.0), Sense::hover());
        ui.painter().text(
            Pos2::new(rect.left(), rect.center().y),
            Align2::LEFT_CENTER,
            label,
            FontId::proportional(12.0),
            theme().weak,
        );
        add(ui)
    })
    .inner
}

fn planned_field(ui: &mut Ui, label: &str, s: &Strings) {
    field(ui, label, |ui| {
        ui.label(RichText::new(s.planned).size(11.5).color(theme().disabled))
    });
}

pub(crate) fn note(ui: &mut Ui, text: &str) {
    ui.label(RichText::new(text).size(11.5).color(theme().disabled));
}

/// A category row: a header bar that looks and acts like a button (hover,
/// hand cursor, chevron), and its cards below with a short open / close
/// animation. Folded, the header says how many cards are inside.
#[allow(clippy::too_many_arguments)]
fn category(
    ui: &mut Ui,
    shell: &mut Shell,
    key: &str,
    title: &str,
    summary: &str,
    _s: &Strings,
    extra: impl FnOnce(&mut Ui),
    body: impl FnOnce(&mut Ui, &mut Shell),
) {
    let t = theme();
    let open = !shell.folded.contains(key);
    let mut state = fold_state(ui, key, open);
    let openness = state.openness(ui.ctx());
    // Each section is a container one grey lighter than the panel; the
    // space between containers separates them (no lines).
    ui.add_space(SECTION_GAP / 2.0);
    Frame::new()
        .fill(t.section)
        .stroke(egui::Stroke::new(1.0, t.section_line))
        .corner_radius(CornerRadius::same(8))
        .inner_margin(Margin::same(6))
        .show(ui, |ui| {
            ui.spacing_mut().item_spacing.y = CARD_GAP;
            let (rect, header) = ui.allocate_exact_size(Vec2::new(ui.available_width(), 22.0), Sense::click());
            let hovered = header.hovered();
            if hovered {
                ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
            }
            let color = if hovered { t.text } else { t.weak };
            paint_chevron(ui, Pos2::new(rect.left() + 7.0, rect.center().y), openness, color);
            // Title: one size down, lighter, a little letter spacing.
            let mut job = egui::text::LayoutJob::default();
            job.append(
                title,
                0.0,
                egui::TextFormat {
                    font_id: FontId::proportional(11.5),
                    color,
                    extra_letter_spacing: 0.8,
                    ..Default::default()
                },
            );
            let galley = ui.painter().layout_job(job);
            ui.painter().galley(
                Pos2::new(rect.left() + 18.0, rect.center().y - galley.size().y / 2.0),
                galley,
                color,
            );
            // Folded: a summary on the right, fading in as it closes. Open:
            // the section's buttons there instead.
            if openness < 1.0 && !summary.is_empty() {
                ui.painter().text(
                    Pos2::new(rect.right() - 4.0, rect.center().y),
                    Align2::RIGHT_CENTER,
                    summary,
                    FontId::proportional(11.0),
                    t.weak.gamma_multiply(1.0 - openness),
                );
            }
            if openness > 0.0 {
                let mut child = ui.new_child(
                    UiBuilder::new()
                        .max_rect(rect.shrink2(Vec2::new(2.0, 0.0)))
                        .layout(Layout::right_to_left(Align::Center)),
                );
                extra(&mut child);
            }
            if header.clicked() {
                if open {
                    shell.folded.insert(key.to_string());
                } else {
                    shell.folded.remove(key);
                }
                state.set_open(!open);
            }
            state.show_body_unindented(ui, |ui| body(ui, shell));
        });
    ui.add_space(SECTION_GAP / 2.0);
}

/// A row with a dashed border that adds something (「＋ 角色」).
fn add_row(ui: &mut Ui, text: &str) -> bool {
    let t = theme();
    let (rect, response) = ui.allocate_exact_size(Vec2::new(ui.available_width(), 24.0), Sense::click());
    let color = if response.hovered() { t.text } else { t.weak };
    let r = rect.shrink(0.5);
    let corners = [r.left_top(), r.right_top(), r.right_bottom(), r.left_bottom(), r.left_top()];
    ui.painter().extend(egui::Shape::dashed_line(&corners, egui::Stroke::new(1.0, t.section_line.gamma_multiply(1.6)), 4.0, 3.0));
    ui.painter().text(rect.center(), Align2::CENTER_CENTER, text, FontId::proportional(12.0), color);
    response.on_hover_cursor(egui::CursorIcon::PointingHand).clicked()
}

/// Space between section containers and between the cards inside one.
const SECTION_GAP: f32 = 10.0;
const CARD_GAP: f32 = 4.0;

/// `3 項・2 開`: how many cards a section holds and how many are on.
fn items_summary(s: &Strings, items: usize, on: Option<usize>) -> String {
    match on {
        Some(on) => format!("{}{}{}", fill(s.items, items), s.summary_join, fill(s.on_count, on)),
        None => fill(s.items, items),
    }
}

fn card_panel(
    ui: &mut Ui,
    shell: &mut Shell,
    settings: &mut Settings,
    info: &UiInfo,
    actions: &mut Vec<Action>,
) {
    let marks = std::sync::Arc::new(info.agent_marks.to_vec());
    ui.ctx().data_mut(|d| {
        d.insert_temp(agent_marks_id(), marks);
        d.insert_temp(card_rects_id(), CardRects::new());
    });
    egui::ScrollArea::vertical()
        .auto_shrink([false, false])
        .show(ui, |ui| {
            ui.spacing_mut().item_spacing.y = 0.0;
            system_row(ui, shell, settings, info, actions);
            character_rows(ui, shell, settings, info, actions);
            scene_rows(ui, shell, settings, info, actions);
            ai_row(ui, shell, settings, info, actions);
            if let Some((text, at)) = &shell.notice {
                if info.now - at < 4.0 {
                    ui.add_space(8.0);
                    ui.label(RichText::new(text).size(11.5).color(theme().weak));
                } else {
                    shell.notice = None;
                }
            }
        });
}

fn system_row(ui: &mut Ui, shell: &mut Shell, settings: &mut Settings, info: &UiInfo, actions: &mut Vec<Action>) {
    let s = info.s();
    let on = usize::from(settings.display.msaa);
    let summary = items_summary(s, 3, Some(on));
    category(ui, shell, "display", s.row_system, &summary, s, |_| {}, |ui, shell| {
        let current = Lang::from_code(&settings.language);
        card(
            ui,
            shell,
            "display/language",
            "card.language",
            s.card_language,
            &format!("{} · {}", current.native_name(), if info.suggestions.enabled { s.auto_ui_on } else { s.auto_ui_off }),
            None,
            false,
            |ui, _| {
                field(ui, s.field_language, |ui| {
                    ui.horizontal(|ui| {
                        let mut response: Option<egui::Response> = None;
                        for lang in Lang::ALL {
                            let r = ui.selectable_label(current == lang, lang.native_name());
                            if r.clicked() {
                                settings.language = lang.code().to_string();
                            }
                            response = Some(match response {
                                Some(prev) => prev | r,
                                None => r,
                            });
                        }
                        response.expect("at least one language")
                    })
                    .inner
                });
                // Auto UI: the suggestion cards over the 3D view. The
                // user's own choice, kept in preferences.json (not in the
                // workspace, not undone).
                let mut auto_ui = info.suggestions.enabled;
                if field(ui, s.auto_ui, |ui| switch(ui, &mut auto_ui)).changed() {
                    actions.push(Action::Suggestion(crate::control::SuggestionRequest::Enable(auto_ui)));
                }
                if ui.add_enabled(info.suggestions.remembered > 0, egui::Button::new(RichText::new(s.auto_ui_reset).size(11.5)).small()).clicked() {
                    actions.push(Action::Suggestion(crate::control::SuggestionRequest::Reset));
                }
                note(ui, s.auto_ui_note);
            },
        );

        let post = settings.post();
        let mut edits: Vec<(String, Value)> = Vec::new();
        let display = &mut settings.display;
        let value = format!(
            "{} · #{}",
            if post.deferred {
                "TAA".to_string()
            } else if display.msaa {
                format!("MSAA {}×", info.perf.msaa_samples.max(1))
            } else {
                s.msaa_off.to_string()
            },
            settings::hex_color(display.background)
        );
        let msaa_before = display.msaa;
        let mut msaa = msaa_before;
        card(ui, shell, "display/quality", "card.quality", s.card_quality, &value, Some(&mut msaa), false, |ui, _| {
            field(ui, s.field_msaa, |ui| {
                ui.horizontal(|ui| {
                    // On / off is the card's own switch; here only the count.
                    // The deferred renderer draws with one sample (TAA
                    // instead), so the count would do nothing there.
                    ui.add_enabled_ui(msaa_before && !post.deferred, |ui| {
                        let mut r: Option<egui::Response> = None;
                        for &count in info.msaa_supported.iter().filter(|&&c| c > 1) {
                            let one = ui.selectable_value(&mut display.msaa_samples, count, format!("{count}×"));
                            r = Some(match r {
                                Some(prev) => prev | one,
                                None => one,
                            });
                        }
                        r.unwrap_or_else(|| ui.label(""))
                    })
                    .inner
                })
                .inner
            });
            if post.deferred {
                ui.label(RichText::new(s.msaa_deferred).size(11.5).weak());
            }
            field(ui, s.field_background, |ui| {
                ui.horizontal(|ui| {
                    let r = ui.color_edit_button_srgb(&mut display.background);
                    ui.label(
                        RichText::new(format!("#{}", settings::hex_color(display.background)))
                            .size(11.5)
                            .color(theme().weak),
                    );
                    if ui.small_button(s.default_button).clicked() {
                        display.background = settings::STUDIO_BACKGROUND;
                    }
                    r
                })
                .inner
            });
            field(ui, s.field_backdrop, |ui| {
                ui.horizontal(|ui| {
                    let a = ui.selectable_value(&mut display.backdrop, settings::BACKDROP_STUDIO.to_string(), s.backdrop_studio);
                    let b = ui.selectable_value(&mut display.backdrop, settings::BACKDROP_FLAT.to_string(), s.backdrop_flat);
                    a | b
                })
                .inner
            });
            field(ui, s.field_vsync, |ui| switch(ui, &mut display.vsync));
            fx_rows(ui, &post, QUALITY_CARD, false, s, &mut edits);
        });
        if msaa != msaa_before {
            settings.display.msaa = msaa;
        }

        // Shaders are per character now: each character row has a Shader
        // card (see `shader_card`).
        for (key, value) in edits {
            settings.set_post(&key, value);
        }

        // Transparent mode: which character rows it shows.
        let shown: Vec<String> = settings
            .transparent_rows
            .iter()
            .map(|row| fill(s.row_character, row + 1))
            .collect();
        let value = if shown.is_empty() { s.none.to_string() } else { shown.join(", ") };
        let rows = settings.characters.len();
        let transparent_rows = &mut settings.transparent_rows;
        card(ui, shell, "display/transparent", "sidebar.settings", s.card_transparent, &value, None, false, |ui, _| {
            ui.label(RichText::new(s.transparent_rows).size(11.5).color(theme().weak));
            for row in 0..rows {
                let mut on = transparent_rows.contains(&row);
                let title = info
                    .model_titles
                    .get(row)
                    .copied()
                    .flatten()
                    .map(|t| format!("{} · {t}", fill(s.row_character, row + 1)))
                    .unwrap_or_else(|| fill(s.row_character, row + 1));
                if field(ui, &title, |ui| switch(ui, &mut on)).changed() {
                    if on {
                        transparent_rows.push(row);
                        transparent_rows.sort_unstable();
                    } else {
                        transparent_rows.retain(|&r| r != row);
                    }
                }
            }
            note(ui, s.transparent_note);
        });
    });
}

/// The `fx` crate's card name for the whole picture's settings.
const QUALITY_CARD: &str = "畫質";

/// Controls for the post-processing parameters of one card, generated from
/// `fx::settings::PARAMS`: a small heading per group, then one row per
/// parameter. Changes are collected in `edits` (key, value).
fn fx_rows(
    ui: &mut Ui,
    post: &fx::Settings,
    card_name: &str,
    advanced: bool,
    s: &Strings,
    edits: &mut Vec<(String, Value)>,
) {
    let params: Vec<&fx::settings::Param> = fx::settings::PARAMS
        .iter()
        .filter(|p| p.card == card_name && p.advanced == advanced && !crate::settings::is_shader_key(p.key))
        .collect();
    param_rows(ui, &params, &|key| post.get(key), &|key| post.get_color(key), "fx", s, edits);
}

/// Rows for `params` (fx parameter descriptions): a small heading per
/// group, then one control per parameter, reading values with `get` /
/// `get_color`. `salt` keeps the controls of different cards apart.
fn param_rows(
    ui: &mut Ui,
    params: &[&fx::settings::Param],
    get: &dyn Fn(&str) -> Option<f64>,
    get_color: &dyn Fn(&str) -> Option<[f32; 3]>,
    salt: &str,
    s: &Strings,
    edits: &mut Vec<(String, Value)>,
) {
    use crate::i18n::fx_en;
    let mut group = "";
    for &param in params {
        // English: names by key; Chinese: the fx crate's own labels.
        let (group_name, label, unit) = if s.english {
            (fx_en::group(param), fx_en::label(param), fx_en::unit(param))
        } else {
            (param.group, param.label, param.unit)
        };
        if group_name != group {
            group = group_name;
            ui.add_space(4.0);
            ui.label(RichText::new(group).size(11.5).color(theme().weak).strong());
        }
        if !param.implemented {
            planned_field(ui, label, s);
            continue;
        }
        let key = param.key.to_string();
        match param.kind {
            fx::settings::Kind::Toggle { .. } => {
                let mut on = get(param.key).unwrap_or(0.0) > 0.5;
                if field(ui, label, |ui| switch(ui, &mut on)).changed() {
                    edits.push((key, Value::from(if on { 1.0 } else { 0.0 })));
                }
            }
            fx::settings::Kind::Float { min, max, step, .. } => {
                let mut value = get(param.key).unwrap_or(min);
                let before = value;
                let changed = field(ui, label, |ui| {
                    let mut slider = egui::Slider::new(&mut value, min..=max).suffix(unit);
                    if step > 0.0 {
                        slider = slider.step_by(step);
                    }
                    ui.add(slider)
                })
                .changed();
                // A slider with a step snaps the value it shows (0.6 can come
                // back as 0.6000000000000001): only a real move is a change,
                // or opening a card would add an undo step and mark the
                // preset as changed.
                if changed && (value - before).abs() > 1e-9 * (1.0 + before.abs()) {
                    edits.push((key, Value::from(value)));
                }
            }
            fx::settings::Kind::Int { min, max, .. } => {
                let mut value = get(param.key).unwrap_or(min as f64) as i64;
                if field(ui, label, |ui| {
                    ui.add(egui::Slider::new(&mut value, min..=max).suffix(unit))
                })
                .changed()
                {
                    edits.push((key, Value::from(value as f64)));
                }
            }
            fx::settings::Kind::Choice { options, .. } => {
                let current = get(param.key).unwrap_or(0.0) as usize;
                let mut chosen = current;
                let name = |index: usize| {
                    let english = if s.english { fx_en::option(param, index) } else { None };
                    english.or_else(|| options.get(index).copied()).unwrap_or("")
                };
                field(ui, label, |ui| {
                    egui::ComboBox::from_id_salt((salt, param.key))
                        .selected_text(name(current))
                        .show_ui(ui, |ui| {
                            for index in 0..options.len() {
                                ui.selectable_value(&mut chosen, index, name(index));
                            }
                        })
                        .response
                });
                if chosen != current {
                    edits.push((key, Value::from(chosen as f64)));
                }
            }
            fx::settings::Kind::Color { .. } => {
                let mut rgb = get_color(param.key).unwrap_or([1.0; 3]);
                if field(ui, label, |ui| ui.color_edit_button_rgb(&mut rgb)).changed() {
                    edits.push((key, Value::from(rgb.iter().map(|&c| c as f64).collect::<Vec<_>>())));
                }
            }
        }
    }
}

fn character_rows(
    ui: &mut Ui,
    shell: &mut Shell,
    settings: &mut Settings,
    info: &UiInfo,
    actions: &mut Vec<Action>,
) {
    let s = info.s();
    let count = settings.characters.len();
    let mut remove = None;
    let mut add = false;
    for index in 0..count {
        let row = format!("character/{index}");
        let title = fill(s.row_character, index + 1);
        let remove_slot = &mut remove;
        let summary = match (&settings.characters[index].model, info.model_titles.get(index).copied().flatten()) {
            (Some(_), Some(title)) => title.to_string(),
            (Some(name), None) => short_model_name(name),
            (None, _) => s.none.to_string(),
        };
        let last = index + 1 == count;
        let add_slot = &mut add;
        category(
            ui,
            shell,
            &row,
            &title,
            &summary,
            s,
            |ui| {
                if count > 1
                    && ui
                        .add(egui::Button::new(RichText::new(s.remove).size(11.0)).small())
                        .clicked()
                {
                    *remove_slot = Some(index);
                }
            },
            |ui, shell| {
                let character = &mut settings.characters[index];
                let shown_title = info.model_titles.get(index).copied().flatten();
                let value = match (&character.model, shown_title) {
                    (Some(_), Some(title)) => title.to_string(),
                    (Some(name), None) => short_model_name(name),
                    (None, _) => s.none.to_string(),
                };
                let visible_before = character.visible;
                let mut visible = visible_before;
                card(
                    ui,
                    shell,
                    &format!("{row}/model"),
                    "card.character",
                    s.card_character,
                    &value,
                    Some(&mut visible),
                    false,
                    |ui, shell| {
                        field(ui, s.field_model, |ui| {
                            let selected = character
                                .model
                                .as_deref()
                                .map(short_model_name)
                                .unwrap_or_else(|| s.none.to_string());
                            egui::ComboBox::from_id_salt(("model", index))
                                .selected_text(selected)
                                .width(ui.available_width() - 4.0)
                                .height(420.0)
                                .show_ui(ui, |ui| {
                                    ui.selectable_value(&mut character.model, None, s.none);
                                    for (custom, heading) in [(true, s.models_custom), (false, s.models_builtin)] {
                                        ui.add_space(4.0);
                                        ui.label(RichText::new(heading).size(11.0).color(theme().weak).strong());
                                        for entry in info.models.iter().filter(|e| e.custom == custom) {
                                            if model_entry(ui, entry, character.model.as_deref() == Some(entry.name.as_str()), s)
                                                .clicked()
                                            {
                                                character.model = Some(entry.name.clone());
                                            }
                                        }
                                    }
                                    ui.separator();
                                    if ui
                                        .add(egui::Button::new(RichText::new(s.add_from_file).size(12.0)).frame(false))
                                        .clicked()
                                    {
                                        actions.push(Action::ImportModel(index));
                                    }
                                })
                                .response
                        });
                        // Where it stands.
                        let now = info.placements.get(index).copied().flatten();
                        if let Some(now) = now {
                            let mut p = character.placement.unwrap_or(now);
                            let before = p;
                            let limit = crate::settings::SCENE_MAX_OFFSET;
                            for (label, value) in [
                                (format!("{} X", s.field_position), &mut p.x),
                                (format!("{} Z", s.field_position), &mut p.z),
                                (s.field_height.to_string(), &mut p.height),
                            ] {
                                field(ui, &label, |ui| {
                                    ui.add(
                                        egui::DragValue::new(value)
                                            .speed(0.01)
                                            .range(-limit..=limit)
                                            .suffix(" m")
                                            .fixed_decimals(2),
                                    )
                                });
                            }
                            field(ui, s.field_facing, |ui| {
                                ui.add(egui::Slider::new(&mut p.yaw, -180.0..=180.0).suffix("°").fixed_decimals(0))
                            });
                            if p != before {
                                character.placement = Some(p);
                            }
                            if character.placement.is_some() {
                                note(ui, s.place_hand_note);
                                if ui.small_button(s.place_auto).clicked() {
                                    character.placement = None;
                                }
                            } else {
                                note(ui, s.place_auto_note);
                            }
                        }
                        if let Some(Some(outline)) = info.outlines.get(index) {
                            outliner(ui, shell, index, outline, &mut character.hidden, s);
                        }
                    },
                );
                if visible != visible_before {
                    settings.characters[index].visible = visible;
                }
                toon_card(ui, shell, &row, index, settings, s);
                shader_card(ui, shell, &row, index, settings, s);
                // Each row's idle and expression cards edit that row's own
                // workflow nodes (`idle`, `idle-1`, ...), when it has them.
                let idle_node = animate::node_id(animate::IDLE_SOURCE, index);
                let expression_node = animate::node_id(animate::EXPRESSION_SOURCE, index);
                let flow_cards = settings.flow.as_ref().is_some_and(|flow| {
                    animate::has_node(flow, &idle_node) || animate::has_node(flow, &expression_node)
                });
                for (suffix, icon, title, plan) in [
                    ("face", "card.face", s.card_face, s.plan_face),
                    ("body", "card.body", s.card_body, s.plan_body),
                    ("expressions", "card.expression_hotkeys", s.card_hotkeys, s.plan_hotkeys),
                    ("idle", "card.idle_motion", s.card_idle, s.plan_idle),
                ] {
                    if let Some(flow) = settings.flow.as_mut()
                        && (suffix == "face" || suffix == "body")
                        && animate::has_node(flow, &animate::node_id(animate::LIVE_SOURCE, index))
                    {
                        if suffix == "body" {
                            crate::tracking_ui::body_card(ui, shell, &row, index, flow, info.tracking, s, actions);
                        } else {
                            crate::tracking_ui::face_card(ui, shell, &row, index, flow, info.tracking, s, actions);
                        }
                        continue;
                    }
                    if flow_cards
                        && let Some(flow) = settings.flow.as_mut()
                    {
                        if suffix == "idle" && animate::has_node(flow, &idle_node) {
                            idle_card(ui, shell, &row, index, flow, s, actions);
                            continue;
                        }
                        if suffix == "expressions" && animate::has_node(flow, &expression_node) {
                            let missing = info.missing_expressions.get(index).cloned().unwrap_or_default();
                            expression_card(ui, shell, &row, index, flow, &missing, s);
                            continue;
                        }
                    }
                    card(
                        ui,
                        shell,
                        &format!("{row}/{suffix}"),
                        icon,
                        title,
                        s.planned,
                        None,
                        true,
                        |ui, _| note(ui, plan),
                    );
                }
                // 「＋ 角色」 at the bottom of the last character's container.
                if last && count < 8 && add_row(ui, s.add_character) {
                    *add_slot = true;
                }
            },
        );
    }
    if let Some(index) = remove {
        // Its webcam / VMC threads would otherwise keep running unseen and
        // drive whatever character gets this row next.
        actions.push(Action::Tracking(crate::tracking::Request::StopBody { character: index }));
        actions.push(Action::Tracking(crate::tracking::Request::StopFace { character: index }));
        settings.characters.remove(index);
        if let Some(flow) = settings.flow.as_mut() {
            animate::remove_character(flow, index);
        }
        shell.open_card = None;
    }
    if add && settings.characters.len() < 8 {
        {
            settings.characters.push(Character::default());
            if let Some(flow) = settings.flow.as_mut() {
                animate::fit_characters(flow, settings.characters.len());
            }
        }
    }
}

/// A character's TOON card: its TOON layer (how the toon character takes
/// the scene's light). The character's own: the Shader card below goes on
/// top of it and does not change it. "PBR 寫實" draws the character with
/// the BASE layer alone, so the card says it is not used then.
fn toon_card(ui: &mut Ui, shell: &mut Shell, row: &str, index: usize, settings: &mut Settings, s: &Strings) {
    let mut shader = settings.character_shader(index);
    let before = shader.clone();
    let unused = shader.shader() == Some(fx::pbr_realistic::ID);
    let modified = !shader.toon.overrides().is_empty();
    let value = if unused {
        s.toon_unused
    } else if modified {
        s.toon_modified
    } else {
        s.toon_default
    };
    card(ui, shell, &format!("{row}/toon"), "card.shader", s.card_toon, value, None, false, |ui, _shell| {
        if unused {
            note(ui, s.toon_unused_note);
        }
        if ui.add_enabled(modified, egui::Button::new(s.default_button).small()).clicked() {
            shader.reset_toon();
        }
        let mut edits: Vec<(String, Value)> = Vec::new();
        let basic: Vec<&fx::settings::Param> = fx::toon::PARAMS.iter().filter(|p| !p.advanced).collect();
        let advanced: Vec<&fx::settings::Param> = fx::toon::PARAMS.iter().filter(|p| p.advanced).collect();
        let salt = format!("toon-{index}");
        param_rows(ui, &basic, &|key| shader.get(key), &|_| None, &salt, s, &mut edits);
        egui::CollapsingHeader::new(RichText::new(s.advanced).size(12.0).color(theme().weak))
            .id_salt(("toon-advanced", index))
            .show(ui, |ui| param_rows(ui, &advanced, &|key| shader.get(key), &|_| None, &salt, s, &mut edits));
        for (key, value) in edits {
            if let Some(n) = value.as_f64() {
                shader.set(&key, n);
            }
        }
    });
    if shader != before {
        settings.set_character_shader(index, &shader);
    }
}

/// A character's Shader card: which shader draws it (or none), the preset
/// its values start from (built in, or saved in this workspace), saving the
/// values as a preset, and the shader's parameters. Only this character
/// changes.
fn shader_card(ui: &mut Ui, shell: &mut Shell, row: &str, index: usize, settings: &mut Settings, s: &Strings) {
    let mut shader = settings.character_shader(index);
    let users: Vec<fx::shaders::UserPreset> = settings
        .user_presets()
        .into_iter()
        .filter(|p| Some(p.shader.as_str()) == shader.shader())
        .collect();
    let descriptor = shader.descriptor();
    let modified = !shader.overrides().is_empty();
    use crate::i18n::fx_en;
    let shader_name = |d: &fx::shaders::ShaderDescriptor| if s.english { fx_en::shader_name(d) } else { d.name };
    let built_in_name = |d: &fx::shaders::ShaderDescriptor, p: &'static fx::shaders::ShaderPreset| {
        if s.english { fx_en::preset_name(d.id, p) } else { p.name }
    };
    let preset_name = |shader: &fx::shaders::CharacterShader| -> String {
        let name = match shader.descriptor().and_then(|d| Some((d, d.preset(&shader.preset)?))) {
            Some((d, p)) => built_in_name(d, p).to_string(),
            // A saved preset: its own name.
            None => shader.preset.clone(),
        };
        if modified { format!("{name}{}", s.preset_modified) } else { name }
    };
    let value = match descriptor {
        Some(d) if shader.preset.is_empty() => shader_name(d).to_string(),
        Some(d) => format!("{} · {}", shader_name(d), preset_name(&shader)),
        None => s.none.to_string(),
    };
    let before = shader.clone();
    let mut save: Option<String> = None;
    card(ui, shell, &format!("{row}/shader"), "card.shader", s.card_shader, &value, None, false, |ui, shell| {
        field(ui, s.field_shader, |ui| {
            let mut chosen = shader.shader();
            let response = egui::ComboBox::from_id_salt(("shader", index))
                .selected_text(descriptor.map_or(s.none, shader_name))
                .width(ui.available_width() - 4.0)
                .show_ui(ui, |ui| {
                    ui.selectable_value(&mut chosen, None, s.none);
                    for d in fx::settings::SHADERS {
                        let summary = if s.english { fx_en::shader_summary(d) } else { d.summary };
                        ui.selectable_value(&mut chosen, Some(d.id), shader_name(d)).on_hover_text(summary);
                    }
                })
                .response;
            if chosen != shader.shader() {
                shader.choose(chosen);
            }
            response
        });
        let Some(d) = shader.descriptor() else {
            note(ui, s.shader_none_note);
            return;
        };
        field(ui, s.field_preset, |ui| {
            let response = egui::ComboBox::from_id_salt(("shader-preset", index))
                .selected_text(preset_name(&shader))
                .width(ui.available_width() - 4.0)
                .show_ui(ui, |ui| {
                    for p in d.presets {
                        if ui.selectable_label(shader.preset == p.id && !modified, built_in_name(d, p)).clicked() {
                            shader.apply_preset(p.id);
                        }
                    }
                    if !users.is_empty() {
                        ui.separator();
                        for p in &users {
                            if ui.selectable_label(shader.preset == p.name && !modified, &p.name).clicked() {
                                shader.apply_user_preset(p);
                            }
                        }
                    }
                })
                .response;
            response
        });
        ui.horizontal(|ui| {
            let name = shell.preset_name.entry(index).or_default();
            ui.add(egui::TextEdit::singleline(name).hint_text(s.preset_name_hint).desired_width(120.0).char_limit(40));
            if ui.add_enabled(!name.trim().is_empty(), egui::Button::new(s.save_preset).small()).clicked() {
                save = Some(name.trim().to_string());
                name.clear();
            }
            if ui.small_button(s.default_button).clicked()
                && let Some(first) = d.presets.first()
            {
                shader.apply_preset(first.id);
            }
        });
        let mut edits: Vec<(String, Value)> = Vec::new();
        let basic: Vec<&fx::settings::Param> = d.params.iter().filter(|p| !p.advanced).collect();
        let advanced: Vec<&fx::settings::Param> = d.params.iter().filter(|p| p.advanced).collect();
        let salt = format!("shader-{index}");
        param_rows(ui, &basic, &|key| shader.get(key), &|key| shader.get_color(key), &salt, s, &mut edits);
        if !advanced.is_empty() {
            egui::CollapsingHeader::new(RichText::new(s.advanced).size(12.0).color(theme().weak))
                .id_salt(("shader-advanced", index))
                .show(ui, |ui| {
                    param_rows(ui, &advanced, &|key| shader.get(key), &|key| shader.get_color(key), &salt, s, &mut edits)
                });
        }
        for (key, value) in edits {
            match value {
                Value::Array(rgb) if rgb.len() == 3 => {
                    let c = |i: usize| rgb[i].as_f64().unwrap_or(0.0) as f32;
                    shader.set_color(&key, [c(0), c(1), c(2)]);
                }
                other => {
                    if let Some(n) = other.as_f64() {
                        shader.set(&key, n);
                    }
                }
            }
        }
    });
    if shader != before {
        settings.set_character_shader(index, &shader);
    }
    if let Some(name) = save {
        // Errors (no shader, too many presets) leave things as they are.
        let _ = settings.save_shader_preset(index, &name);
    }
}

pub(crate) fn flow_f64(flow: &Value, node: &str, param: &str, default: f64) -> f64 {
    animate::flow_param(flow, node, param)
        .and_then(Value::as_f64)
        .unwrap_or(default)
}

/// A boolean workflow parameter, `default` when it is missing.
pub(crate) fn flow_bool_or(flow: &Value, node: &str, param: &str, default: bool) -> bool {
    animate::flow_param(flow, node, param)
        .and_then(Value::as_bool)
        .unwrap_or(default)
}

fn flow_bool(flow: &Value, node: &str, param: &str) -> bool {
    animate::flow_param(flow, node, param)
        .and_then(Value::as_bool)
        .unwrap_or(true)
}

/// The idle motion card: the `source.vrma` node (speed, loop) and the
/// `apply.pose` node (on / off) of the workflow.
fn idle_card(
    ui: &mut Ui,
    shell: &mut Shell,
    row: &str,
    index: usize,
    flow: &mut Value,
    s: &Strings,
    actions: &mut Vec<Action>,
) {
    let source = animate::node_id(animate::IDLE_SOURCE, index);
    let apply = animate::node_id(animate::POSE_APPLY, index);
    let enabled_before = flow_bool(flow, &apply, "enabled");
    let mut enabled = enabled_before;
    let mut speed = flow_f64(flow, &source, "speed", 1.0) as f32;
    let mut looping = flow_bool(flow, &source, "loop");
    let value = if enabled {
        format!("{} {speed:.2}×", s.field_speed)
    } else {
        s.idle_off.to_string()
    };
    let (speed_before, loop_before) = (speed, looping);
    card(ui, shell, &format!("{row}/idle"), "card.idle_motion", s.card_idle, &value, Some(&mut enabled), false, |ui, _| {
        field(ui, s.field_speed, |ui| {
            ui.add(egui::Slider::new(&mut speed, 0.0..=4.0).suffix("×").fixed_decimals(2))
        });
        field(ui, s.field_loop, |ui| switch(ui, &mut looping));
        if ui.small_button(s.reset_springs).clicked() {
            actions.push(Action::ResetSprings(index));
        }
        note(ui, &fill(s.flow_nodes, format!("{source}, {apply}")));
    });
    if enabled != enabled_before {
        animate::set_flow_param(flow, &apply, "enabled", Value::from(enabled));
    }
    if speed != speed_before {
        animate::set_flow_param(flow, &source, "speed", Value::from(speed as f64));
    }
    if looping != loop_before {
        animate::set_flow_param(flow, &source, "loop", Value::from(looping));
    }
}

/// The expression card: the `source.expression` node (which expression,
/// how strong) and the `apply.expression` node (on / off).
fn expression_card(ui: &mut Ui, shell: &mut Shell, row: &str, index: usize, flow: &mut Value, missing: &[String], s: &Strings) {
    let source = animate::node_id(animate::EXPRESSION_SOURCE, index);
    let apply = animate::node_id(animate::EXPRESSION_APPLY, index);
    let enabled_before = flow_bool(flow, &apply, "enabled");
    let mut enabled = enabled_before;
    let current = animate::flow_param(flow, &source, "expression")
        .and_then(Value::as_str)
        .unwrap_or("neutral")
        .to_string();
    let mut chosen = current.clone();
    let mut weight = flow_f64(flow, &source, "weight", 1.0) as f32;
    let weight_before = weight;
    let life_before = flow_bool(flow, &source, "life");
    let mut life = life_before;
    let value = if enabled {
        format!("{chosen} {weight:.2}")
    } else {
        s.idle_off.to_string()
    };
    card(ui, shell, &format!("{row}/expressions"), "card.expression_hotkeys", s.card_hotkeys, &value, Some(&mut enabled), false, |ui, shell| {
        field(ui, s.field_expression, |ui| {
            ui.horizontal_wrapped(|ui| {
                let mut response: Option<egui::Response> = None;
                for name in animate::PRESET_EXPRESSIONS {
                    let r = ui.selectable_label(chosen == name, name);
                    if r.clicked() {
                        chosen = name.to_string();
                    }
                    response = Some(match response {
                        Some(prev) => prev | r,
                        None => r,
                    });
                }
                response.expect("presets")
            })
            .inner
        });
        field(ui, s.field_weight, |ui| {
            ui.add(egui::Slider::new(&mut weight, 0.0..=1.0).fixed_decimals(2))
        });
        field(ui, s.field_face_life, |ui| ui.checkbox(&mut life, ""));
        note(ui, &fill(s.flow_nodes, format!("{source}, {apply}")));
        ui.add_space(4.0);
        ui.label(RichText::new(s.hotkeys).size(11.5).color(theme().weak).strong());
        hotkey_rows(ui, flow, index, &mut shell.capture, missing, s);
    });
    if enabled != enabled_before {
        animate::set_flow_param(flow, &apply, "enabled", Value::from(enabled));
    }
    if chosen != current {
        animate::set_flow_param(flow, &source, "expression", Value::from(chosen));
    }
    if weight != weight_before {
        animate::set_flow_param(flow, &source, "weight", Value::from(weight as f64));
    }
    if life != life_before {
        animate::set_flow_param(flow, &source, "life", Value::from(life));
    }
}

/// `folder/file.glb` → `file`.
/// The object list of a character, like Blender's outliner: mesh objects in
/// their hierarchy (nodes without meshes below them are left out), each
/// with its parts (one per material) when unfolded, and an eye that hides
/// or shows it. Hiding a parent hides what is under it; the children keep
/// their own state and are drawn dim. A search box filters by name.
fn outliner(
    ui: &mut Ui,
    shell: &mut Shell,
    row: usize,
    outline: &crate::model::Outline,
    hidden: &mut BTreeSet<String>,
    s: &Strings,
) {
    use crate::model::Outline;
    let t = theme();
    let count = outline.nodes.len();
    // Which nodes lead to a mesh.
    let mut useful = vec![false; count];
    for (index, node) in outline.nodes.iter().enumerate() {
        if node.mesh {
            let mut at = Some(index);
            let mut steps = 0;
            while let Some(n) = at {
                if useful[n] || steps > count {
                    break;
                }
                useful[n] = true;
                steps += 1;
                at = outline.nodes[n].parent;
            }
        }
    }
    let mut children: Vec<Vec<usize>> = vec![Vec::new(); count];
    let mut roots = Vec::new();
    for (index, node) in outline.nodes.iter().enumerate() {
        if !useful[index] {
            continue;
        }
        match node.parent.filter(|&p| p < count && useful[p]) {
            Some(parent) => children[parent].push(index),
            None => roots.push(index),
        }
    }
    let search = shell.outline_search.entry(row).or_default();
    ui.add_space(4.0);
    ui.horizontal(|ui| {
        ui.label(RichText::new(s.objects).size(11.5).color(t.weak));
        ui.add(egui::TextEdit::singleline(search).hint_text(s.search).desired_width(ui.available_width()));
    });
    let needle = search.trim().to_lowercase();
    // With a search, the matches and the nodes above them.
    let mut keep = vec![needle.is_empty(); count];
    if !needle.is_empty() {
        for (index, node) in outline.nodes.iter().enumerate() {
            let parts_match = outline
                .parts
                .iter()
                .any(|p| p.node == index && p.name.to_lowercase().contains(&needle));
            if useful[index] && (node.name.to_lowercase().contains(&needle) || parts_match) {
                let mut at = Some(index);
                let mut steps = 0;
                while let Some(n) = at {
                    if steps > count {
                        break;
                    }
                    keep[n] = true;
                    steps += 1;
                    at = outline.nodes[n].parent;
                }
            }
        }
    }
    let mut stack: Vec<(usize, usize)> = roots.iter().rev().map(|&r| (r, 0)).collect();
    let mut toggles: Vec<String> = Vec::new();
    let open_set = &mut shell.outline_open;
    egui::ScrollArea::vertical()
        .id_salt(("outliner", row))
        .max_height(240.0)
        .show(ui, |ui| {
            while let Some((index, depth)) = stack.pop() {
                if !keep[index] {
                    continue;
                }
                let node = &outline.nodes[index];
                let key = Outline::node_key(index);
                let open_key = format!("{row}:{key}");
                let parts: Vec<&crate::model::OutlinePart> = outline.parts.iter().filter(|p| p.node == index).collect();
                let expandable = !children[index].is_empty() || !parts.is_empty();
                let open = !needle.is_empty() || open_set.contains(&open_key);
                let dim = outline.node_hidden(index, hidden);
                let (arrow, eye) = outline_row(ui, depth, expandable, open, &node.name, !hidden.contains(&key), dim);
                if arrow && needle.is_empty() {
                    if open {
                        open_set.remove(&open_key);
                    } else {
                        open_set.insert(open_key);
                    }
                }
                if eye {
                    toggles.push(key);
                }
                if open {
                    for &child in children[index].iter().rev() {
                        stack.push((child, depth + 1));
                    }
                    // Parts come first under their node: shown now.
                    for part in parts {
                        let part_key = Outline::part_key(part);
                        let part_dim = dim || hidden.contains(&part_key);
                        let (_, eye) = outline_row(ui, depth + 1, false, false, &part.name, !hidden.contains(&part_key), part_dim);
                        if eye {
                            toggles.push(part_key);
                        }
                    }
                }
            }
        });
    for key in toggles {
        if !hidden.remove(&key) {
            hidden.insert(key);
        }
    }
}

/// One row of the object list. Returns (arrow clicked, eye clicked).
fn outline_row(ui: &mut Ui, depth: usize, expandable: bool, open: bool, name: &str, shown: bool, dim: bool) -> (bool, bool) {
    let t = theme();
    let height = 20.0;
    let width = ui.available_width();
    let (rect, response) = ui.allocate_exact_size(Vec2::new(width, height), Sense::hover());
    if response.hovered() {
        ui.painter().rect_filled(rect, 3.0, t.card_hover);
    }
    let indent = 4.0 + depth as f32 * 12.0;
    let arrow_rect = egui::Rect::from_min_size(egui::pos2(rect.left() + indent, rect.top()), Vec2::splat(height));
    let mut arrow = false;
    if expandable {
        let r = ui.interact(arrow_rect, ui.make_persistent_id(("ol-arrow", rect.top() as i32, name)), Sense::click());
        arrow = r.clicked();
        paint_chevron(ui, arrow_rect.center(), if open { 1.0 } else { 0.0 }, if r.hovered() { t.text } else { t.weak });
    }
    let color = if dim { t.disabled } else { t.text };
    let eye_rect = egui::Rect::from_min_size(egui::pos2(rect.right() - height - 2.0, rect.top()), Vec2::splat(height));
    let text_left = arrow_rect.right() + 2.0;
    let text = ui.painter().layout_no_wrap(
        truncate_to(ui, name, (eye_rect.left() - text_left - 4.0).max(10.0)),
        FontId::proportional(12.0),
        color,
    );
    ui.painter().galley(egui::pos2(text_left, rect.center().y - text.size().y / 2.0), text, color);
    let eye = ui.interact(eye_rect, ui.make_persistent_id(("ol-eye", rect.top() as i32, name)), Sense::click());
    let eye_color = if eye.hovered() { t.text } else if shown && !dim { t.weak } else { t.disabled };
    paint_eye(ui, eye_rect, shown, eye_color);
    (arrow, eye.on_hover_cursor(egui::CursorIcon::PointingHand).clicked())
}

/// The text cut with an ellipsis to fit `width` (12 px text).
fn truncate_to(ui: &Ui, text: &str, width: f32) -> String {
    let measure = |t: String| ui.painter().layout_no_wrap(t, FontId::proportional(12.0), Color32::WHITE).size().x;
    if measure(text.to_string()) <= width {
        return text.to_string();
    }
    let mut out: String = text.to_string();
    while !out.is_empty() {
        out.pop();
        let candidate = format!("{out}…");
        if measure(candidate.clone()) <= width {
            return candidate;
        }
    }
    "…".to_string()
}

/// An eye (shown) or a crossed-out eye (hidden): the Lucide icons when the
/// atlas has them (`outliner.visible` / `outliner.hidden`), else drawn.
fn paint_eye(ui: &Ui, rect: egui::Rect, shown: bool, color: Color32) {
    let role = if shown { "outliner.visible" } else { "outliner.hidden" };
    if let Some(icons) = crate::icons::get(ui.ctx())
        && icons.paint(ui, role, rect.shrink(3.0), color, 0.0)
    {
        return;
    }
    let c = rect.center();
    let stroke = egui::Stroke::new(1.2, color);
    let w = rect.width() * 0.32;
    let h = rect.height() * 0.2;
    let top: Vec<egui::Pos2> = (0..=12)
        .map(|i| {
            let x = -1.0 + i as f32 / 6.0;
            egui::pos2(c.x + x * w, c.y - (1.0 - x * x) * h)
        })
        .collect();
    let bottom: Vec<egui::Pos2> = top.iter().map(|p| egui::pos2(p.x, 2.0 * c.y - p.y)).collect();
    ui.painter().add(egui::Shape::line(top, stroke));
    ui.painter().add(egui::Shape::line(bottom, stroke));
    ui.painter().circle_stroke(c, h * 0.9, stroke);
    if !shown {
        ui.painter().line_segment([c + Vec2::new(-w, -w), c + Vec2::new(w, w)], stroke);
    }
}

/// One character in the model list: title, then authors and VRM version
/// in a smaller line, and a 限定 badge when the license limits use.
fn model_entry(ui: &mut Ui, entry: &crate::catalog::ModelEntry, selected: bool, s: &Strings) -> egui::Response {
    let t = theme();
    let mut detail = entry.authors.clone();
    if !entry.version.is_empty() {
        if !detail.is_empty() {
            detail.push_str(" · ");
        }
        detail.push_str("VRM ");
        detail.push_str(&entry.version);
    }
    let width = ui.available_width().max(180.0);
    let height = if detail.is_empty() { 22.0 } else { 36.0 };
    let (rect, response) = ui.allocate_exact_size(Vec2::new(width, height), Sense::click());
    if selected || response.hovered() {
        ui.painter().rect_filled(rect, 4.0, if selected { t.card_open } else { t.card_hover });
    }
    let left = rect.left() + 6.0;
    ui.painter().text(
        egui::pos2(left, rect.top() + 4.0),
        egui::Align2::LEFT_TOP,
        &entry.title,
        FontId::proportional(13.0),
        t.text,
    );
    if !detail.is_empty() {
        ui.painter().text(
            egui::pos2(left, rect.top() + 21.0),
            egui::Align2::LEFT_TOP,
            &detail,
            FontId::proportional(11.0),
            t.weak,
        );
    }
    if entry.restricted {
        let galley = ui.painter().layout_no_wrap(s.restricted.to_string(), FontId::proportional(10.5), t.weak);
        let badge = egui::Rect::from_min_size(
            egui::pos2(rect.right() - galley.size().x - 14.0, rect.top() + 4.0),
            galley.size() + Vec2::new(8.0, 2.0),
        );
        ui.painter().rect_stroke(badge, 3.0, egui::Stroke::new(1.0, t.weak), egui::StrokeKind::Inside);
        ui.painter().galley(badge.min + Vec2::new(4.0, 1.0), galley, t.weak);
    }
    let response = response.on_hover_text(&entry.name);
    if entry.restricted {
        response.on_hover_text(s.restricted_tip)
    } else {
        response
    }
}

fn short_scene_name(name: &str) -> String {
    let file = name.rsplit('/').next().unwrap_or(name);
    file.rsplit_once('.').map_or(file, |(stem, _)| stem).to_string()
}

fn short_model_name(name: &str) -> String {
    name.rsplit('/')
        .next()
        .unwrap_or(name)
        .trim_end_matches(".vrm")
        .to_string()
}

/// Baked lighting in the scene card: progress and cancel while baking, a
/// hint and "bake again" when the light or the scene's turn has changed,
/// the cache and a button to clear it.
fn bake_section(ui: &mut Ui, s: &Strings, bake: &crate::render::scene_pbr::scene_bake::BakeStatus, actions: &mut Vec<Action>) {
    use crate::render::scene_pbr::scene_bake::BakeRequest;
    ui.add_space(6.0);
    ui.label(RichText::new(s.bake_title).strong());
    if bake.baking {
        let stage = s.bake_stages.iter().find(|(k, _)| *k == bake.stage).map_or(bake.stage.as_str(), |(_, v)| *v);
        let text = format!("{} {:.0}% ({stage})", s.bake_running, bake.percent);
        ui.add(egui::ProgressBar::new(bake.percent / 100.0).text(text));
        if ui.small_button(s.bake_cancel).clicked() {
            actions.push(Action::Bake(BakeRequest::Cancel));
        }
    } else if let Some(error) = &bake.error {
        note(ui, &format!("{} {error}", s.bake_failed));
        if ui.small_button(s.bake_rebake).clicked() {
            actions.push(Action::Bake(BakeRequest::Rebake));
        }
    } else if bake.stale {
        note(ui, s.bake_stale);
        if ui.small_button(s.bake_rebake).clicked() {
            actions.push(Action::Bake(BakeRequest::Rebake));
        }
    } else if bake.ready {
        note(ui, s.bake_ready);
    }
    let size = format!("{} {} · {:.0} MB", s.bake_cache, bake.cache_files, bake.cache_bytes as f64 / 1_048_576.0);
    ui.horizontal(|ui| {
        ui.label(RichText::new(size).size(11.5).color(theme().weak));
        if bake.cache_files > 0 && ui.small_button(s.bake_clear).clicked() {
            actions.push(Action::Bake(BakeRequest::ClearCache));
        }
    });
}

fn scene_rows(ui: &mut Ui, shell: &mut Shell, settings: &mut Settings, info: &UiInfo, actions: &mut Vec<Action>) {
    let s = info.s();
    let summary = match (&settings.scene.file, info.scene_title) {
        (Some(_), Some(title)) => title.to_string(),
        (Some(file), None) => short_scene_name(file),
        (None, _) => s.none.to_string(),
    };
    category(ui, shell, "scene-row", s.row_scene, &summary, s, |_| {}, |ui, shell| {
        let scene = &mut settings.scene;
        let value = match (&scene.file, info.scene_title) {
            (Some(_), Some(title)) => title.to_string(),
            (Some(file), None) => short_scene_name(file),
            (None, _) => s.none.to_string(),
        };
        let mut visible = scene.visible;
        let mut replace = false;
        card(ui, shell, "scene", "card.scene", s.card_scene, &value, Some(&mut visible), false, |ui, _| {
            field(ui, s.field_scene_file, |ui| {
                let selected = scene.file.as_deref().map(short_scene_name).unwrap_or_else(|| s.none.to_string());
                egui::ComboBox::from_id_salt("scene-file")
                    .selected_text(selected)
                    .width(ui.available_width() - 4.0)
                    .show_ui(ui, |ui| {
                        ui.selectable_value(&mut scene.file, None, s.none);
                        for name in info.scenes {
                            ui.selectable_value(&mut scene.file, Some(name.clone()), name.as_str());
                        }
                    })
                    .response
            });
            let limit = crate::settings::SCENE_MAX_OFFSET;
            for (axis, label) in ["X", "Y", "Z"].iter().enumerate() {
                let name = format!("{} {label}", s.field_position);
                field(ui, &name, |ui| {
                    ui.add(
                        egui::DragValue::new(&mut scene.position[axis])
                            .speed(0.01)
                            .range(-limit..=limit)
                            .suffix(" m")
                            .fixed_decimals(2),
                    )
                });
            }
            field(ui, s.field_turn, |ui| {
                ui.add(egui::Slider::new(&mut scene.yaw, -180.0..=180.0).suffix("°").fixed_decimals(0))
            });
            let (low, high) = crate::settings::SCENE_SCALE;
            field(ui, s.field_scale, |ui| {
                ui.add(
                    egui::Slider::new(&mut scene.scale, low..=high)
                        .logarithmic(true)
                        .suffix("×")
                        .fixed_decimals(2),
                )
            });
            let (low, high) = crate::settings::SCENE_EXPOSURE;
            field(ui, s.field_scene_exposure, |ui| {
                ui.add(egui::Slider::new(&mut scene.exposure, low..=high).suffix(" EV").fixed_decimals(1))
            });
            field(ui, s.field_scene_sky, |ui| ui.checkbox(&mut scene.sky, ""));
            let (low, high) = crate::settings::SCENE_AMBIENT;
            field(ui, s.field_scene_ambient, |ui| {
                ui.add(egui::Slider::new(&mut scene.ambient, low..=high).fixed_decimals(2))
            });
            field(ui, s.field_scene_cutaway, |ui| ui.checkbox(&mut scene.cutaway, ""));
            if ui.small_button(s.scene_replace).on_hover_text(s.scene_replace_tip).clicked() {
                replace = true;
            }
            if let Some(bake) = info.bake.filter(|b| b.active) {
                bake_section(ui, s, bake, actions);
            }
            note(ui, s.scene_note);
        });
        if replace {
            for character in &mut settings.characters {
                character.placement = None;
            }
        }
        if visible != settings.scene.visible {
            settings.scene.visible = visible;
        }
        // The ground under the characters: feet kept on it (foot_ik.rs).
        let mut grounding = settings.ik.foot_grounding;
        let value = if grounding { s.ik_on } else { s.ik_off };
        card(ui, shell, "ik", "card.idle_motion", s.card_ik, value, Some(&mut grounding), false, |ui, _| {
            note(ui, s.ik_note);
        });
        if grounding != settings.ik.foot_grounding {
            settings.ik.foot_grounding = grounding;
        }
    });

    let preset_text = |preset: &str| match preset {
        "face" => s.face,
        "fixed" => s.fixed_view,
        _ => s.body,
    };
    let summary = preset_text(&settings.camera.preset);
    category(ui, shell, "camera-row", s.row_camera, summary, s, |_| {}, |ui, shell| {
        let camera = &mut settings.camera;
        let preset_name = preset_text(&camera.preset);
        let is_fixed = camera.preset == "fixed" && camera.fixed.is_some();
        let value = match camera.fixed.filter(|_| is_fixed) {
            Some(fixed) => format!("{preset_name} · {:.2}, {:.2}, {:.2} m · {:.0}°", fixed.eye[0], fixed.eye[1], fixed.eye[2], fixed.fov),
            None => format!("{preset_name} · {:.0}°/{:.0}° · {:.2}×", camera.yaw, camera.pitch, camera.distance),
        };
        let mouse_before = camera.mouse;
        let mut mouse = mouse_before;
        card(ui, shell, "camera", "card.camera", s.card_camera, &value, Some(&mut mouse), false, |ui, shell| {
            field(ui, s.field_framing, |ui| {
                ui.horizontal(|ui| {
                    let body = ui.selectable_label(camera.preset == "body", s.body);
                    let face = ui.selectable_label(camera.preset == "face", s.face);
                    // Fixed: the window freezes the camera where it is now.
                    let fixed = ui.selectable_label(is_fixed, s.fixed_view).on_hover_text(s.fixed_view_tip);
                    if fixed.clicked() && !is_fixed {
                        actions.push(Action::FixView);
                    }
                    // Switching keeps the angle; the distance and pan belong
                    // to the old framing (same as the 1 / 2 keys).
                    for (response, preset) in [(&body, "body"), (&face, "face")] {
                        if response.clicked() && camera.preset != preset {
                            camera.preset = preset.to_string();
                            camera.distance = 1.0;
                            camera.pan = [0.0; 3];
                        }
                    }
                    body | face | fixed
                })
                .inner
            });
            // A fixed camera: where it is and its field of view. Yaw, pitch,
            // distance and pan belong to the following views.
            if is_fixed && let Some(fixed) = camera.fixed.as_mut() {
                field(ui, s.field_position, |ui| {
                    ui.label(
                        RichText::new(format!(
                            "{:.2}, {:.2}, {:.2} → {:.2}, {:.2}, {:.2} m",
                            fixed.eye[0], fixed.eye[1], fixed.eye[2], fixed.target[0], fixed.target[1], fixed.target[2]
                        ))
                        .size(11.5)
                        .color(theme().weak),
                    )
                });
                field(ui, s.field_fov, |ui| {
                    ui.add(
                        egui::Slider::new(&mut fixed.fov, crate::camera::FIXED_FOV.0..=crate::camera::FIXED_FOV.1)
                            .suffix("°")
                            .fixed_decimals(1),
                    )
                });
            }
            // (The four fields below keep their indentation: only this `if`
            // is new around them.)
            if !is_fixed {
            field(ui, s.field_yaw, |ui| {
                ui.add(egui::Slider::new(&mut camera.yaw, 0.0..=360.0).suffix("°").fixed_decimals(1))
            });
            field(ui, s.field_pitch, |ui| {
                ui.add(egui::Slider::new(&mut camera.pitch, -89.0..=89.0).suffix("°").fixed_decimals(1))
            });
            field(ui, s.field_distance, |ui| {
                ui.add(
                    egui::Slider::new(&mut camera.distance, 0.2..=6.0)
                        .logarithmic(true)
                        .suffix("×")
                        .fixed_decimals(2),
                )
            });
            field(ui, s.field_pan, |ui| {
                ui.horizontal(|ui| {
                    ui.label(
                        RichText::new(format!(
                            "{:.2}, {:.2}, {:.2} m",
                            camera.pan[0], camera.pan[1], camera.pan[2]
                        ))
                        .size(11.5)
                        .color(theme().weak),
                    );
                    let r = ui.small_button(s.zero);
                    if r.clicked() {
                        camera.pan = [0.0; 3];
                    }
                    r
                })
                .inner
            });
            }
            // Saved views: a button each (click goes there, right-click
            // removes it), then a name and "save" for the view on screen.
            let mut recall: Option<String> = None;
            let mut remove: Option<String> = None;
            if !camera.views.is_empty() {
                field(ui, s.field_views, |ui| {
                    ui.horizontal_wrapped(|ui| {
                        for (name, saved) in &camera.views {
                            let here = is_fixed && camera.fixed == Some(saved.view());
                            let button = ui.selectable_label(here, name).on_hover_text(s.remove_view_tip);
                            if button.clicked() {
                                recall = Some(name.clone());
                            }
                            if button.secondary_clicked() {
                                remove = Some(name.clone());
                            }
                            // "With its light": the view carries a shot rig.
                            let mut with_light = saved.rig.is_some();
                            if ui.checkbox(&mut with_light, s.view_rig).on_hover_text(s.view_rig_tip).changed() {
                                actions.push(Action::ViewRig(name.clone(), with_light));
                            }
                        }
                    })
                    .response
                });
            }
            if let Some(name) = recall {
                actions.push(Action::RecallView(name));
            }
            if let Some(name) = remove {
                camera.views.remove(&name);
            }
            ui.horizontal(|ui| {
                let name = &mut shell.view_name;
                ui.add(
                    egui::TextEdit::singleline(name)
                        .hint_text(s.view_name_hint)
                        .desired_width(120.0)
                        .char_limit(settings::MAX_VIEW_NAME),
                );
                if ui.add_enabled(!name.trim().is_empty(), egui::Button::new(s.save_view).small()).clicked() {
                    actions.push(Action::SaveView(name.trim().to_string()));
                    name.clear();
                }
            });
            if ui.small_button(s.reset_view).clicked() {
                // A fixed camera goes back to following the whole body.
                let preset = if is_fixed { "body".to_string() } else { camera.preset.clone() };
                let start = crate::camera::Preset::parse(&preset).map(crate::camera::View::start).unwrap_or_else(|_| crate::camera::View::studio());
                *camera = camera.with_view(&start);
                camera.preset = preset;
            }
        });
        if mouse != mouse_before {
            settings.camera.mouse = mouse;
        }
    });

    let summary = items_summary(s, 1, None);
    category(ui, shell, "light-row", s.row_light, &summary, s, |_| {}, |ui, shell| {
        let lighting = settings.light.lighting();
        let (mut azimuth, mut elevation) = (lighting.azimuth_degrees(), lighting.elevation_degrees());
        let value = fill(
            &fill(s.light_summary, format!("{azimuth:.0}")),
            format!("{elevation:.0}"),
        );
        let mut changed = false;
        let mut reset = false;
        card(ui, shell, "light", "card.light", s.card_light, &value, None, false, |ui, _| {
            changed |= field(ui, s.field_azimuth, |ui| {
                ui.add(egui::Slider::new(&mut azimuth, -180.0..=180.0).suffix("°").fixed_decimals(1))
            })
            .changed();
            changed |= field(ui, s.field_elevation, |ui| {
                ui.add(egui::Slider::new(&mut elevation, -89.0..=89.0).suffix("°").fixed_decimals(1))
            })
            .changed();
            planned_field(ui, s.field_intensity, s);
            planned_field(ui, s.field_color, s);
            reset = ui.small_button(s.default_light).clicked();
        });
        if changed {
            settings.light = settings::LightSettings::from_angles(azimuth, elevation);
        }
        if reset {
            settings.light = settings::LightSettings::default();
        }
    });
}

fn ai_row(
    ui: &mut Ui,
    shell: &mut Shell,
    settings: &mut Settings,
    info: &UiInfo,
    actions: &mut Vec<Action>,
) {
    let s = info.s();
    let cards = settings.ai_cards.len();
    let summary = items_summary(s, cards, None);
    category(ui, shell, "ai-row", s.row_ai, &summary, s, |_| {}, |ui, shell| {
        if settings.ai_cards.is_empty() {
            card(ui, shell, "ai/none", "card.ai_feature", s.card_ai_none, "", None, true, |ui, _| {
                note(ui, s.plan_ai_none);
            });
            return;
        }
        let mut remove = None;
        for index in 0..settings.ai_cards.len() {
            let card_data: &mut AiCard = &mut settings.ai_cards[index];
            let key = format!("ai/{}", card_data.id);
            let icon = if card_data.icon.is_empty() {
                "card.ai_feature".to_string()
            } else {
                card_data.icon.clone()
            };
            let title = card_data.title.clone();
            let value = card_data.summary();
            let enabled_before = card_data.enabled;
            let mut enabled = enabled_before;
            card(ui, shell, &key, &icon, &title, &value, Some(&mut enabled), false, |ui, _| {
                for param in &mut card_data.params {
                    ai_param(ui, param);
                }
                ui.horizontal(|ui| {
                    ui.label(RichText::new(format!("id: {}", card_data.id)).size(10.5).color(theme().disabled));
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        if ui.small_button(s.remove).on_hover_text(s.cut_tip).clicked() {
                            remove = Some(index);
                        }
                    });
                });
            });
            if enabled != enabled_before {
                settings.ai_cards[index].enabled = enabled;
            }
        }
        if let Some(index) = remove {
            shell.selected_card = Some(format!("ai/{}", settings.ai_cards[index].id));
            actions.push(Action::Cut);
        }
    });
}

fn ai_param(ui: &mut Ui, param: &mut AiParam) {
    let label = param.label.clone();
    match param.kind.clone() {
        ParamKind::Float { min, max, step } => {
            let mut value = param.value.as_f64().unwrap_or(min);
            let response = field(ui, &label, |ui| {
                let mut slider = egui::Slider::new(&mut value, min..=max);
                if step > 0.0 {
                    slider = slider.step_by(step);
                }
                ui.add(slider)
            });
            if response.changed() {
                param.value = Value::from(value);
            }
        }
        ParamKind::Int { min, max } => {
            let mut value = param.value.as_i64().unwrap_or(min);
            if field(ui, &label, |ui| ui.add(egui::Slider::new(&mut value, min..=max))).changed() {
                param.value = Value::from(value);
            }
        }
        ParamKind::Bool => {
            let mut value = param.value.as_bool().unwrap_or(false);
            if field(ui, &label, |ui| switch(ui, &mut value)).changed() {
                param.value = Value::from(value);
            }
        }
        ParamKind::Choice { options } => {
            let mut value = param.value.as_str().unwrap_or_default().to_string();
            let before = value.clone();
            field(ui, &label, |ui| {
                egui::ComboBox::from_id_salt(("ai-choice", ui.scope_id(), &label))
                    .selected_text(value.clone())
                    .show_ui(ui, |ui| {
                        for option in &options {
                            ui.selectable_value(&mut value, option.clone(), option.as_str());
                        }
                    })
                    .response
            });
            if value != before {
                param.value = Value::from(value);
            }
        }
        ParamKind::Color => {
            let mut rgb = param
                .value
                .as_str()
                .and_then(settings::parse_hex_color)
                .unwrap_or([128, 128, 128]);
            if field(ui, &label, |ui| ui.color_edit_button_srgb(&mut rgb)).changed() {
                param.value = Value::from(settings::hex_color(rgb));
            }
        }
        ParamKind::Text => {
            let mut text = param.value.as_str().unwrap_or_default().to_string();
            if field(ui, &label, |ui| ui.text_edit_singleline(&mut text)).changed() {
                param.value = Value::from(text);
            }
        }
    }
}

// ---------------------------------------------------------------------------
// Performance overlay

fn ms(value: f64) -> String {
    format!("{value:6.2} ms")
}

/// The overlay's lines. Brief is one line; detailed adds the rest. Labels
/// come from the language table; numbers and units are the same in all.
pub fn perf_lines(perf: &PerfStatus, detailed: bool, s: &Strings) -> Vec<String> {
    let gpu = perf.gpu_ms.map_or("n/a".to_string(), |v| format!("{v:.2} ms"));
    let mut lines = vec![format!(
        "{:5.1} fps  {:.2} ms  CPU {:.2} ms  GPU {gpu}",
        perf.fps, perf.frame_ms, perf.cpu_ms
    )];
    if !detailed {
        return lines;
    }
    let l = &s.perf;
    let na = |value: Option<u64>| value.map_or("n/a".to_string(), format_bytes);
    lines.extend([
        String::new(),
        format!("{}  {}  {} {:.2} ms", l[0], ms(perf.frame_ms), l[1], perf.frame_max_ms),
        format!("{}  {}", l[2], ms(perf.acquire_ms)),
        format!("{}  {}  {} {:.2} ms", l[3], ms(perf.cpu_ms), l[4], perf.ui_ms),
        format!("{}  {}", l[5], ms(perf.present_ms)),
        format!("GPU  {}", perf.gpu_ms.map_or("    n/a".to_string(), ms)),
        format!(
            "{}  {}  {} {}",
            l[6],
            perf.draw_calls,
            l[7],
            group_digits(perf.triangles)
        ),
        format!(
            "MSAA  {}×  {} {}×{}",
            perf.msaa_samples, l[8], perf.scene_width, perf.scene_height
        ),
        format!(
            "{}  {}  {} {}",
            l[9],
            perf.textures,
            l[10],
            format_bytes(perf.gpu_bytes_estimate)
        ),
        format!(
            "  {} {} · {} {} · {} {}",
            l[14],
            format_bytes(perf.texture_bytes),
            l[15],
            format_bytes(perf.buffer_bytes),
            l[16],
            format_bytes(perf.target_bytes)
        ),
        format!(
            "{}  {} ({} {})",
            l[11],
            na(perf.process_bytes),
            l[12],
            na(perf.process_private_bytes)
        ),
        format!(
            "{}  {}",
            l[13],
            perf.model_load_ms
                .map_or("n/a".to_string(), |v| format!("{v:.0} ms"))
        ),
        format!(
            "{}  pose {:.3} · spring {:.3} · joints {:.3} · skin {:.3} · expr {:.3} ms  morph {}",
            s.perf_anim,
            perf.pose_ms,
            perf.spring_ms,
            perf.joints_ms,
            perf.skin_ms,
            perf.expression_ms,
            perf.morphs
        ),
        if perf.flow_running {
            format!(
                "{}  {:.1} Hz  pulse {:.3} ms (avg {:.3}, max {:.3})  skipped {}",
                s.perf_flow,
                perf.flow_hz,
                perf.flow_pulse_ms,
                perf.flow_pulse_avg_ms,
                perf.flow_pulse_max_ms,
                perf.flow_skipped
            )
        } else {
            format!("{}  off", s.perf_flow)
        },
        // GPU time per pass, a few per line.
        perf.passes
            .chunks(3)
            .map(|chunk| {
                chunk
                    .iter()
                    .map(|(name, ms)| match ms {
                        Some(ms) => format!("{name} {ms:.3}"),
                        None => format!("{name} n/a"),
                    })
                    .collect::<Vec<_>>()
                    .join(" · ")
            })
            .collect::<Vec<_>>()
            .join("
"),
        // The adapter description without the driver details in brackets.
        format!(
            "{} · {}",
            perf.backend,
            perf.adapter.split(" (").next().unwrap_or_default()
        ),
    ]);
    lines
}

fn group_digits(value: u64) -> String {
    let text = value.to_string();
    let mut out = String::new();
    for (i, c) in text.chars().enumerate() {
        if i > 0 && (text.len() - i) % 3 == 0 {
            out.push(',');
        }
        out.push(c);
    }
    out
}

/// "3 秒前" for an AI's last change.
fn agent_ago(seconds: f64, s: &Strings) -> String {
    if seconds < 60.0 {
        crate::i18n::fill(s.agent_seconds_ago, seconds.floor() as u64)
    } else {
        crate::i18n::fill(s.agent_minutes_ago, (seconds / 60.0).floor() as u64)
    }
}

/// Each active AI as a badge in the 3D view's top right corner (colour,
/// name, conversation, last change), and its cursor where its injected
/// mouse is. Clicks go through.
fn agents_overlay(ctx: &egui::Context, viewport: Rect, info: &UiInfo) {
    let t = theme();
    let s = info.s();
    let ppp = ctx.pixels_per_point();
    // Where the card panel drew its cards this frame (empty when closed).
    let card_rects: CardRects = ctx.data(|d| d.get_temp(card_rects_id())).unwrap_or_default();
    egui::Area::new(agents_overlay_id())
        .order(egui::Order::Foreground)
        .interactable(false)
        .fixed_pos(viewport.min)
        .show(ctx, |ui| {
            let painter = ui.painter().clone();
            let mut y = viewport.min.y + 8.0;
            let right = viewport.max.x - 8.0;
            for badge in info.agents {
                let color = Color32::from_rgb(badge.color[0], badge.color[1], badge.color[2]);
                let head = match &badge.title {
                    Some(title) => format!("{} · {}", badge.name, title),
                    None => badge.name.clone(),
                };
                let tail = match (&badge.last_action, badge.last_action_s_ago) {
                    (Some(action), Some(ago)) => format!("{action} · {}", agent_ago(ago, s)),
                    _ => s.agent_joined.to_string(),
                };
                // Which values it changed last: `camera.yaw 30 → 77`, a
                // line each, at most three.
                let mut changed: Vec<String> =
                    badge.last_changes.iter().take(3).map(crate::agents::describe).collect();
                if badge.last_changes.len() > 3 {
                    changed.push(format!("+{}", badge.last_changes.len() - 3));
                }
                let head_font = FontId::proportional(12.5);
                let tail_font = FontId::proportional(11.0);
                let head_galley = painter.layout_no_wrap(head, head_font, t.overlay_text);
                let tail_galley = painter.layout_no_wrap(tail, tail_font.clone(), t.weak);
                let change_galleys: Vec<_> = changed
                    .into_iter()
                    .map(|line| painter.layout_no_wrap(line, FontId::monospace(11.0), color))
                    .collect();
                let widest = change_galleys
                    .iter()
                    .map(|g| g.size().x)
                    .fold(head_galley.size().x.max(tail_galley.size().x), f32::max);
                let width = widest.min(viewport.width() * 0.45) + 30.0;
                let changes_height: f32 = change_galleys.iter().map(|g| g.size().y).sum();
                let height = head_galley.size().y + tail_galley.size().y + changes_height + 10.0;
                let rect = Rect::from_min_size(egui::pos2(right - width, y), Vec2::new(width, height));
                painter.rect_filled(rect, CornerRadius::same(5), t.overlay_background);
                painter.rect_filled(
                    Rect::from_min_size(rect.min, Vec2::new(4.0, height)),
                    CornerRadius { nw: 5, sw: 5, ne: 0, se: 0 },
                    color,
                );
                painter.circle_filled(rect.min + Vec2::new(15.0, 5.0 + head_galley.size().y / 2.0), 4.0, color);
                let clip = painter.with_clip_rect(rect.shrink(2.0));
                clip.galley(rect.min + Vec2::new(24.0, 5.0), head_galley.clone(), t.overlay_text);
                let mut line_y = rect.min.y + 5.0 + head_galley.size().y;
                for galley in change_galleys {
                    let h = galley.size().y;
                    clip.galley(egui::pos2(rect.min.x + 24.0, line_y), galley, color);
                    line_y += h;
                }
                clip.galley(egui::pos2(rect.min.x + 24.0, line_y), tail_galley, t.weak);
                y += height + 6.0;

                // The AI's mouse: an arrow in its colour with its name. It
                // follows the AI's injected mouse, or glides to the card the
                // AI changed and clicks there, whichever happened last.
                let injected = badge
                    .cursor
                    .zip(badge.cursor_s_ago)
                    .map(|([x, cy], ago)| (egui::pos2(x / ppp, cy / ppp), false, ago));
                let card = badge.target.as_ref().map(|(node, ago)| {
                    let point = card_rects
                        .get(node)
                        // On the card's name, so the new value stays readable.
                        .map(|r| egui::pos2((r.left() + 70.0).min(r.right() - 8.0), r.center().y + 2.0))
                        // A card that is not on screen: the 3D view's centre.
                        .unwrap_or(viewport.center());
                    (point, true, *ago)
                });
                let goal = match (injected, card) {
                    (Some(i), Some(c)) => Some(if i.2 <= c.2 { i } else { c }),
                    (one, other) => one.or(other),
                };
                if let Some((goal, glide, ago)) = goal {
                    let key = agents_overlay_id().with(&badge.id);
                    let now = ctx.input(|i| i.time);
                    // When the change or the move happened, on the UI clock.
                    let event = now - ago;
                    let mut motion = ctx
                        .data(|d| d.get_temp::<CursorMove>(key))
                        .unwrap_or_else(|| CursorMove::still(viewport.center(), now));
                    if !glide {
                        // The AI's own injected mouse: it already moves step
                        // by step, so the arrow just follows it.
                        motion = CursorMove::still(goal, now);
                    } else if (event - motion.event).abs() > 0.05 || (goal - motion.to).length() > 1.0 {
                        let from = motion.at(now);
                        let distance = (goal - from).length();
                        motion = CursorMove {
                            from,
                            to: goal,
                            start: now,
                            // Longer ways take a little longer, as by hand.
                            duration: (0.38 + distance as f64 / 2200.0).clamp(0.38, 0.85),
                            bend: if distance > 60.0 { 0.12 } else { 0.0 },
                            event,
                            clicked: None,
                        };
                    }
                    let tip = motion.at(now);
                    if motion.progress(now) < 1.0 {
                        ctx.request_repaint();
                    } else if motion.clicked.is_none() {
                        motion.clicked = Some(now);
                    }
                    ctx.data_mut(|d| d.insert_temp(key, motion));
                    // The click: the arrow presses in briefly, and a ring
                    // grows out and fades (ease-out), every frame.
                    let since_click = motion.clicked.map_or(f32::INFINITY, |at| (now - at) as f32);
                    let press = if since_click < 0.08 {
                        1.0 - 0.15 * (since_click / 0.08)
                    } else if since_click < 0.22 {
                        0.85 + 0.15 * ease_in_out((since_click - 0.08) / 0.14)
                    } else {
                        1.0
                    };
                    if since_click < 0.55 {
                        let r = since_click / 0.55;
                        let out = 1.0 - (1.0 - r).powi(3);
                        painter.circle_stroke(
                            tip,
                            4.0 + 18.0 * out,
                            Stroke::new(2.5 - 1.0 * r, color.gamma_multiply((1.0 - r).powi(2))),
                        );
                        ctx.request_repaint();
                    }
                    // The arrow is not convex (the notch where the tail
                    // starts), so it is filled as a fan of triangles from the
                    // tip and outlined on its own.
                    let arrow: Vec<Pos2> = [
                        (0.0, 0.0),
                        (0.0, 19.0),
                        (4.6, 14.8),
                        (8.4, 22.6),
                        (11.6, 21.2),
                        (7.9, 13.6),
                        (13.6, 13.6),
                    ]
                    .iter()
                    .map(|&(x, y)| tip + Vec2::new(x, y) * press)
                    .collect();
                    let mut mesh = egui::Mesh::default();
                    for &point in &arrow {
                        mesh.colored_vertex(point, color);
                    }
                    for i in 1..arrow.len() as u32 - 1 {
                        mesh.add_triangle(0, i, i + 1);
                    }
                    painter.add(egui::Shape::mesh(mesh));
                    painter.add(egui::Shape::closed_line(arrow, Stroke::new(1.3, Color32::BLACK)));
                    let label = painter.layout_no_wrap(badge.name.clone(), FontId::proportional(11.0), Color32::BLACK);
                    let mut at = tip + Vec2::new(14.0, 18.0);
                    // Near the right edge the name goes to the arrow's left.
                    if at.x + label.size().x + 8.0 > ctx.content_rect().right() {
                        at.x = tip.x - label.size().x - 12.0;
                    }
                    painter.rect_filled(
                        Rect::from_min_size(at, label.size() + Vec2::new(8.0, 2.0)),
                        CornerRadius::same(3),
                        color,
                    );
                    painter.galley(at + Vec2::new(4.0, 1.0), label, Color32::BLACK);
                }
            }
        });
    ctx.data_mut(|d| d.remove_temp::<CardRects>(card_rects_id()));
}

fn perf_overlay(ctx: &egui::Context, viewport: Rect, mode: u8, info: &UiInfo) {
    let t = theme();
    egui::Area::new(perf_overlay_id())
        .order(egui::Order::Foreground)
        .interactable(false)
        .fixed_pos(viewport.min + Vec2::new(8.0, 8.0))
        .show(ctx, |ui| {
            Frame::new()
                .fill(t.overlay_background)
                .corner_radius(CornerRadius::same(4))
                .inner_margin(Margin::symmetric(8, 6))
                .show(ui, |ui| {
                    ui.spacing_mut().item_spacing.y = 1.0;
                    for line in perf_lines(info.perf, mode >= 2, info.s()) {
                        ui.add(
                            egui::Label::new(
                                RichText::new(line)
                                    .font(FontId::monospace(11.5))
                                    .color(t.overlay_text),
                            )
                            .extend(),
                        );
                    }
                });
        });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_ai_cursor_arcs_overshoots_and_settles() {
        let from = Pos2::new(0.0, 0.0);
        let to = Pos2::new(400.0, 0.0);
        let motion = CursorMove { from, to, start: 0.0, duration: 1.0, bend: 0.12, event: 0.0, clicked: None };
        assert_eq!(motion.at(0.0), from);
        assert_eq!(motion.at(1.0), to);
        // Halfway along the arc it is off the straight line, to one side.
        let middle = motion.at(0.39);
        assert!((middle.x - 200.0).abs() < 40.0, "{middle:?}");
        assert!(middle.y > 20.0, "{middle:?}");
        // At the end of the arc it is a little past the card, then settles.
        let past = motion.at(0.78);
        assert!(past.x > 400.0 && past.x <= 407.5, "{past:?}");
        assert!(past.y.abs() < 0.5, "{past:?}");
        // Slow start: the first tenth of the time covers little of the way.
        assert!(motion.at(0.1).x < 30.0);
        // No jumps: every step of a 60 fps frame is small.
        let mut last = from;
        for frame in 1..=60 {
            let now = motion.at(frame as f64 / 60.0);
            assert!((now - last).length() < 40.0, "frame {frame}: {last:?} -> {now:?}");
            last = now;
        }
        assert_eq!(ease_in_out(0.0), 0.0);
        assert_eq!(ease_in_out(1.0), 1.0);
    }

    #[test]
    fn overlay_lines() {
        let perf = PerfStatus {
            fps: 60.0,
            frame_ms: 16.67,
            gpu_ms: None,
            triangles: 1_234_567,
            ..PerfStatus::default()
        };
        let s = Lang::ZhTw.strings();
        assert_eq!(perf_lines(&perf, false, s).len(), 1);
        assert!(perf_lines(&perf, false, s)[0].contains("GPU n/a"));
        let detailed = perf_lines(&perf, true, s);
        assert!(detailed.iter().any(|l| l.contains("1,234,567")));
        assert!(detailed.iter().any(|l| l.contains("程式記憶體  n/a")));
        assert!(perf_lines(&perf, true, Lang::En.strings()).iter().any(|l| l.contains("process  n/a")));
        assert_eq!(group_digits(999), "999");
        assert_eq!(group_digits(1000), "1,000");
    }

    #[test]
    fn the_theme_is_grey() {
        let t = theme();
        for color in [
            t.background, t.bar, t.section, t.section_line, t.card, t.card_hover, t.card_open, t.line, t.text, t.weak,
            t.disabled, t.strong, t.icon_box, t.icon_box_planned, t.icon_text, t.switch_on,
            t.switch_off, t.knob_on, t.knob_off, t.button, t.button_hover, t.button_active,
            t.close_hover, t.selection, t.field, t.overlay_background, t.overlay_text,
        ] {
            assert!(color.r() == color.g() && color.g() == color.b(), "{color:?}");
        }
    }

    #[test]
    fn shortcut_keys_split_by_language() {
        assert_eq!(shortcut_key(Lang::ZhTw, 2), "滾輪");
        assert_eq!(shortcut_key(Lang::En, 2), "Wheel");
        assert_eq!(shortcut_key(Lang::En, 5), "1 / 2");
        assert_eq!(shortcut_key(Lang::ZhTw, 12), "Ctrl+Z");
    }

    #[test]
    fn model_names_are_shortened() {
        assert_eq!(short_model_name("private/My Girl (v2).vrm"), "My Girl (v2)");
        assert_eq!(short_model_name("a.vrm"), "a");
    }

    #[test]
    fn the_ui_runs_headless_in_both_languages() {
        // One pass of the whole UI without a window or GPU: first as a new
        // window starts (both side panels closed), then with the card panel
        // open, so every card is drawn.
        for (lang, card_panel) in Lang::ALL
            .into_iter()
            .flat_map(|lang| [(lang, false), (lang, true)])
        {
            let ctx = egui::Context::default();
            setup(&ctx);
            let mut shell = Shell::default();
            assert!(!shell.left_open && !shell.right_open, "side panels start closed");
            shell.right_open = card_panel;
            let mut settings = Settings::default();
            settings.language = lang.code().to_string();
            let perf = PerfStatus::default();
            // The reload button shows too (as in a developer checkout).
            let reload = crate::reload::Status { available: true, source_changed: true, ..Default::default() };
            let models = vec![crate::catalog::ModelEntry {
                name: "a/b.vrm".to_string(),
                title: "B".to_string(),
                authors: "A".to_string(),
                version: "1.0".to_string(),
                restricted: true,
                custom: false,
            }];
            let suggestions = fresh_suggestions();
            let info = UiInfo {
                lang,
                install_lang: None,
                models: &models,
                models_root: None,
                scenes_root: None,
                model_title: Some("B"),
                model_titles: &[Some("B")],
                model_name: None,
                outlines: &[],
                placements: &[],
                missing_expressions: &[],
                scenes: &[],
                scene_title: None,
                unsaved: true,
                pinned: false,
                transparent_capable: true,
                workspaces: &[],
                workspace: None,
                msaa_supported: &[1, 2, 4, 8],
                maximized: false,
                perf: &perf,
                undo: 0,
                redo: 0,
                now: 0.0,
                tracking: None,
                bake: None,
                reload: &reload,
                agents: &[],
                agent_marks: &[],
                suggestions: &suggestions,
            };
            // Use the same top bar as the live window, including the reload button.
            let named = UiInfo {
                workspace: Some("My very long workspace name for character tracking and streaming"),
                model_title: Some("HairSample Female with a long descriptive model name"),
                ..info
            };
            for width in [560.0, 700.0, 1600.0] {
                let input = egui::RawInput {
                    screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(width, 800.0))),
                    ..Default::default()
                };
                let full = ctx.run_ui(input, |ui| {
                    egui::Panel::top("title-bar-test")
                        .exact_size(TOP_BAR)
                        .resizable(false)
                        .frame(Frame::NONE)
                        .show(ui, |ui| top_bar(ui, &mut shell, &named, &mut Vec::new()));
                });
                let labels: Vec<_> = full.shapes.iter().filter_map(|clipped| {
                    if let egui::Shape::Text(text) = &clipped.shape {
                        Some(text)
                    } else {
                        None
                    }
                }).collect();
                let workspace = labels.iter().find(|text| text.galley.text() == named.workspace.unwrap()).unwrap();
                let unsaved = labels.iter().find(|text| text.galley.text().starts_with('●')).unwrap();
                let build = labels.iter().find(|text| text.galley.text().starts_with("Yugodo")).unwrap();
                let menu_bottom = workspace.visual_bounding_rect().bottom();
                assert!(workspace.visual_bounding_rect().left() >= 40.0 && menu_bottom <= TOP_BAR);
                assert!(workspace.visual_bounding_rect().right() <= unsaved.visual_bounding_rect().left());
                assert!(unsaved.visual_bounding_rect().right() <= build.visual_bounding_rect().left());
                // Seven 40-point right-hand buttons and the separator.
                assert!(build.visual_bounding_rect().right() <= width - 286.0);
                assert_eq!(build.galley.elided, width < 1000.0);
                assert_eq!(workspace.galley.elided, width < 1000.0);
                full.drop_without_applying_deltas();
            }

            let input = egui::RawInput {
                screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(1280.0, 800.0))),
                ..Default::default()
            };
            let mut viewport = Rect::NOTHING;
            let before = settings.clone();
            let full = ctx.run_ui(input, |ui| {
                viewport = draw(ui, &mut shell, &mut settings, &info).viewport;
            });
            full.drop_without_applying_deltas();
            // The top bar takes its share, and the card panel when it is
            // open; with both panels closed the 3D view is the full width.
            // Nothing changed.
            assert_eq!(viewport.top(), TOP_BAR);
            if card_panel {
                assert!(viewport.width() < 1280.0 - 200.0 && viewport.width() > 600.0);
            } else {
                assert_eq!(viewport.width(), 1280.0);
            }
            assert_eq!(settings, before);

            // The tutorial draws every step in this language over the 3D view.
            for step in 0..crate::tutorial::STEPS.len() {
                let mut tour = crate::tutorial::Tutorial::new(lang);
                tour.step = step;
                shell.tutorial = Some(tour);
                let input = egui::RawInput {
                    screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(1280.0, 800.0))),
                    ..Default::default()
                };
                ctx.run_ui(input, |ui| {
                    draw(ui, &mut shell, &mut settings, &info);
                })
                .drop_without_applying_deltas();
                assert_eq!(shell.tutorial.as_ref().map(|t| t.step), Some(step), "drawing alone keeps the step");
            }
        }
    }

    /// What a window that just opened shows (src/auto_ui.rs): five
    /// suggestions, as a first round of four bubbles.
    fn fresh_suggestions() -> crate::auto_ui::Snapshot {
        use crate::auto_ui::{Character, Engine, Facts, Named, SETTLE};
        let named = |name: &str, title: &str| Named { name: name.into(), title: title.into() };
        let facts = Facts {
            character: Character::Shown { rigged: true },
            model: Some("a/b.vrm".into()),
            models_available: 3,
            phone_pairing: true,
            webcam: true,
            scenes_available: 2,
            characters: vec![named("c/d.vrm", "A character with quite a long title"), named("e/f.vrm", "F")],
            scenes: vec![named("rooms/loft.glb", "loft"), named("park.glb", "park")],
            cameras: vec![named("0", "Test front camera"), named("1", "Test side camera")],
            ..Default::default()
        };
        let mut engine = Engine::new(Default::default());
        let start = std::time::Instant::now();
        engine.update(&facts, start);
        engine.update(&facts, start + SETTLE);
        let mut snapshot = engine.snapshot(Lang::En, false);
        snapshot.menu.collapsed = false;
        snapshot.menu.welcome_seen = true;
        assert_eq!(snapshot.suggestions.len(), 5);
        assert_eq!(snapshot.menu.current().unwrap().bubbles.len(), 5);
        snapshot
    }

    /// The same, with the window in another round.
    fn in_round(mut snapshot: crate::auto_ui::Snapshot, path: &[&'static str]) -> crate::auto_ui::Snapshot {
        snapshot.menu.path = path.to_vec();
        snapshot
    }

    /// What the bubbles looked like after some frames of the whole UI.
    struct Drawn {
        /// The round button (none: nothing was drawn).
        button: Option<Rect>,
        /// The bubbles of the round, top to bottom.
        bubbles: Vec<Rect>,
        intro: Option<Rect>,
        viewport: Rect,
        actions: Vec<Action>,
    }

    /// Frames of the whole UI at a window size: three to settle (an area
    /// learns its size in the first), then a click at each of `clicks`.
    fn bubbles_at(suggestions: &crate::auto_ui::Snapshot, shell: &mut Shell, size: Vec2, lang: Lang, clicks: &[Pos2]) -> Drawn {
        bubbles_with_input(suggestions, shell, size, lang, clicks, None)
    }

    enum BubbleGesture {
        Key(egui::Id, egui::Key),
        Drag { from: Pos2, to: Pos2 },
        Tap(Pos2),
        Repaint,
    }

    fn bubbles_with_input(suggestions: &crate::auto_ui::Snapshot, shell: &mut Shell, size: Vec2, lang: Lang, clicks: &[Pos2], gesture: Option<BubbleGesture>) -> Drawn {
        let ctx = egui::Context::default();
        setup(&ctx);
        let mut settings = Settings::default();
        settings.language = lang.code().to_string();
        let perf = PerfStatus::default();
        let reload = crate::reload::Status::default();
        let info = UiInfo {
            lang,
            install_lang: None,
            models: &[],
            models_root: None,
            scenes_root: None,
            model_title: Some("B"),
            model_titles: &[Some("B")],
            model_name: None,
            outlines: &[],
            placements: &[],
            missing_expressions: &[],
            scenes: &[],
            scene_title: None,
            unsaved: false,
            pinned: false,
            transparent_capable: true,
            workspaces: &[],
            workspace: None,
            msaa_supported: &[1, 4],
            maximized: false,
            perf: &perf,
            undo: 0,
            redo: 0,
            now: 0.0,
            tracking: None,
            bake: None,
            reload: &reload,
            agents: &[],
            agent_marks: &[],
            suggestions,
        };
        let mut viewport = Rect::NOTHING;
        let mut actions = Vec::new();
        let mut time = 0.0;
        let mut frame = |events: Vec<egui::Event>| {
            // The first frames half a second apart, so the round has come in.
            time += if time < 2.5 { 0.5 } else { 1.0 / 60.0 };
            let input = egui::RawInput { screen_rect: Some(Rect::from_min_size(Pos2::ZERO, size)), time: Some(time), events, ..Default::default() };
            ctx.run_ui(input, |ui| {
                let output = draw(ui, shell, &mut settings, &info);
                viewport = output.viewport;
                actions.extend(output.actions);
            })
            .drop_without_applying_deltas();
        };
        for _ in 0..5 {
            frame(Vec::new());
        }
        for &pos in clicks {
            let button = |pressed| egui::Event::PointerButton { pos, button: egui::PointerButton::Primary, pressed, modifiers: Default::default() };
            frame(vec![egui::Event::PointerMoved(pos)]);
            frame(vec![button(true)]);
            frame(vec![button(false)]);
        }
        match gesture {
            Some(BubbleGesture::Key(id, key)) => {
                ctx.memory_mut(|m| m.request_focus(id));
                frame(Vec::new());
                frame(vec![egui::Event::Key { key, physical_key: Some(key), pressed: true, repeat: false, modifiers: Default::default() }]);
            }
            Some(BubbleGesture::Drag { from, to }) => {
                let button = |pos, pressed| egui::Event::PointerButton { pos, button: egui::PointerButton::Primary, pressed, modifiers: Default::default() };
                frame(vec![egui::Event::PointerMoved(from)]);
                frame(vec![button(from, true)]);
                frame(vec![egui::Event::PointerMoved(to)]);
                frame(vec![]);
                frame(vec![button(to, false)]);
                frame(vec![]);
            }
            Some(BubbleGesture::Tap(pos)) => {
                let button = |pressed| egui::Event::PointerButton { pos, button: egui::PointerButton::Primary, pressed, modifiers: Default::default() };
                frame(vec![egui::Event::PointerMoved(pos), button(true), button(false)]);
            }
            Some(BubbleGesture::Repaint) => {
                for _ in 0..4 { frame(Vec::new()); }
            }
            None => {}
        }
        let area = |id: egui::Id| ctx.memory(|m| m.area_rect(id));
        Drawn { button: area(suggestions_id()), intro: area(suggestions_id().with("intro")), bubbles: (0..8).map_while(|i| area(suggestions_id().with(i))).collect(), viewport, actions }
    }

    #[test]
    fn shortcuts_only_open_settings_from_the_expanded_menu() {
        let mut snap = fresh_suggestions();
        snap.menu.collapsed = true;
        let id = crate::auto_ui::Id::TrackBody;
        snap.menu.shortcuts.push(crate::auto_ui::Shortcut { round: id.round(), id: id.as_str(), icon: id.icon(), label: id.title(), active: true });
        let key = suggestions_id().with("shortcuts").with(id.round());
        let result = bubbles_with_input(&snap, &mut Shell::default(), Vec2::new(420.0, 390.0),
            Lang::ZhTw, &[], Some(BubbleGesture::Key(key, egui::Key::Enter)));
        assert!(result.actions.is_empty());
        snap.menu.collapsed = false;
        let result = bubbles_with_input(&snap, &mut Shell::default(), Vec2::new(420.0, 390.0),
            Lang::ZhTw, &[], Some(BubbleGesture::Key(key, egui::Key::Enter)));
        assert_eq!(result.actions, [
            Action::Suggestion(crate::control::SuggestionRequest::Enter { round: "body".into(), revision: snap.revision }),
        ]);
    }

    #[test]
    fn floating_bubbles_fit_the_view_and_keep_clear_of_the_actor() {
        let fresh = fresh_suggestions();
        let rounds = [fresh.clone(), in_round(fresh.clone(), &["talk_ai"]), in_round(fresh.clone(), &["character"]), in_round(fresh.clone(), &["phone"])];
        for lang in Lang::ALL {
            for (snapshot, size) in rounds.iter().flat_map(|r| [(r, Vec2::new(560.0, 360.0)), (r, Vec2::new(1280.0, 800.0)), (r, Vec2::new(760.0, 520.0)), (r, Vec2::new(1920.0, 1080.0))]) {
                let mut snapshot = snapshot.clone();
                snapshot.menu.avoid = vec![[0.39, 0.08, 0.64, 1.0]];
                let drawn = bubbles_at(&snapshot, &mut Shell::default(), size, lang, &[]);
                let view = drawn.viewport;
                let rect_on_view = |x, y| view.min + Vec2::new(x * view.width(), y * view.height());
                let actor = Rect::from_min_max(rect_on_view(0.39, 0.08), rect_on_view(0.64, 1.0));
                let button = drawn.button.unwrap();
                assert_eq!(drawn.bubbles.len(), snapshot.menu.current().unwrap().bubbles.len());
                if snapshot.menu.path.is_empty() {
                    assert_eq!(drawn.bubbles.len(), 5);
                    let first = drawn.bubbles[0];
                    for r in &drawn.bubbles[..4] {
                        assert!((r.size() - first.size()).length() <= 1.5);
                    }
                    let link = drawn.bubbles[4];
                    assert!(link.width() < first.width() && link.height() < first.height());
                } else { assert!((3..=4).contains(&drawn.bubbles.len())); }
                assert!(drawn.actions.is_empty());
                assert!(view.contains_rect(button));
                assert_eq!(button.size(), Vec2::splat(bubble::BUTTON));
                for (index, rect) in drawn.bubbles.iter().enumerate() {
                    assert!(view.contains_rect(*rect) && !rect.intersects(actor), "{lang:?} {size:?} {rect:?}");
                    assert!(!rect.intersects(button));
                    assert!(drawn.bubbles[..index].iter().all(|other| !rect.intersects(*other)));
                }
            }
            // The smallest window with the card panel open: too narrow,
            // nothing is drawn rather than something over the character.
            let mut shell = Shell::default();
            shell.right_open = true;
            let drawn = bubbles_at(&fresh, &mut shell, Vec2::new(560.0, 360.0), lang, &[]);
            if let Some(button) = drawn.button {
                assert!(drawn.viewport.expand(1.0).contains_rect(button), "{lang:?}: {button:?}");
            }
        }
    }

    #[test]
    fn bubble_group_moves_when_the_actor_is_on_the_left() {
        let size = Vec2::new(1280.0, 800.0);
        let mut snapshot = fresh_suggestions();
        snapshot.menu.avoid = vec![[0.0, 0.0, 0.6, 1.0]];
        let drawn = bubbles_at(&snapshot, &mut Shell::default(), size, Lang::En, &[]);
        let safe_x = drawn.viewport.left() + drawn.viewport.width() * 0.6;
        assert!(drawn.bubbles.iter().all(|r| r.left() > safe_x));
        assert!(drawn.button.unwrap().left() > safe_x);
    }

    #[test]
    fn keyboard_selects_a_focused_bubble_and_backs_out_of_its_round() {
        use crate::control::SuggestionRequest;
        let root = fresh_suggestions();
        let key = |s: &crate::auto_ui::Snapshot, k| bubbles_with_input(s, &mut Shell::default(), Vec2::new(880.0, 640.0), Lang::En, &[], Some(BubbleGesture::Key(suggestions_id().with(0usize).with("run"), k))).actions;
        assert_eq!(key(&root, egui::Key::Enter), [Action::Suggestion(SuggestionRequest::Enter { round: "phone".into(), revision: root.revision })]);
        let chat = |snapshot: &crate::auto_ui::Snapshot| {
            let index = snapshot.menu.current().unwrap().bubbles.iter().position(|b| b.kind == "chat_link").unwrap();
            bubbles_with_input(snapshot, &mut Shell::default(), Vec2::new(880.0, 640.0), Lang::ZhTw, &[],
                Some(BubbleGesture::Key(suggestions_id().with(index).with("run"), egui::Key::Enter))).actions
        };
        assert_eq!(chat(&root), [Action::Suggestion(SuggestionRequest::ReturnToChat)]);
        assert_eq!(chat(&in_round(root.clone(), &["phone"])), [Action::Suggestion(SuggestionRequest::ReturnToChat)]);
        assert_eq!(key(&in_round(root, &["framing"]), egui::Key::Escape), [Action::Suggestion(SuggestionRequest::Back)]);
    }

    #[test]
    fn column_is_centered_beside_the_shoulder_and_fits_at_edges() {
        use crate::auto_ui::PrimaryActor;
        let size = Vec2::new(760.0, 520.0);
        let mut root = fresh_suggestions();
        root.menu.primary_actor = Some(PrimaryActor { bounds: [0.42, 0.1, 0.73, 0.95], shoulders: Some([0.50, 0.30, 0.64]) });
        let mut shell = Shell::default();
        let initial = bubbles_at(&root, &mut shell, size, Lang::ZhTw, &[]);
        let handle = initial.button.unwrap();
        let center = initial.bubbles.iter().fold(handle, |group, row| group.union(*row)).center();
        let view = initial.viewport;
        let group_height = initial.bubbles.last().unwrap().bottom() - handle.top();
        let expected_y = (view.top() + view.height() * 0.30).max(view.top() + 6.0 + group_height / 2.0);
        assert!((center.y - expected_y).abs() < 1.5, "{center:?} vs {expected_y} in {view:?}");
        assert!(center.x < view.left() + view.width() * 0.50);
        assert!(initial.bubbles.iter().all(|r| (r.left() - handle.left()).abs() < 1.0));
        assert!(initial.bubbles.windows(2).all(|rows| rows[0].bottom() < rows[1].top()));
        assert!(handle.bottom() < initial.bubbles[0].top());
        root.menu.primary_actor.as_mut().unwrap().shoulders = Some([0.01, 0.46, 0.13]);
        root.menu.collapsed = true;
        let followed = bubbles_at(&root, &mut shell, size, Lang::ZhTw, &[]).button.unwrap().center();
        assert!(followed.distance(center) < 1.5, "handle must stay still when the primary shoulder moves");
        root.menu.collapsed = false;
        for anchor in [Vec2::ZERO, Vec2::X, Vec2::Y, Vec2::splat(1.0)] {
            for round in [root.clone(), in_round(root.clone(), &["phone"])] {
                let mut shell = Shell::default();
                shell.auto_ui.ball_anchor = Some(anchor);
                let drawn = bubbles_at(&round, &mut shell, Vec2::new(560.0, 360.0), Lang::ZhTw, &[]);
                let button = drawn.button.unwrap();
                assert!(drawn.viewport.contains_rect(button));
                for (i, rect) in drawn.bubbles.iter().enumerate() {
                    assert!(drawn.viewport.contains_rect(*rect) && !button.intersects(*rect), "{anchor:?} {:?} {i}: {rect:?} vs {button:?} in {:?}", round.menu.path, drawn.viewport);
                    assert!(drawn.bubbles[..i].iter().all(|r| !r.intersects(*rect)));
                }
            }
        }
    }

    #[test]
    fn a_click_on_a_bubble_asks_the_engine_for_the_next_round_and_opens_nothing() {
        use crate::control::SuggestionRequest;
        let size = Vec2::new(1280.0, 800.0);
        let fresh = fresh_suggestions();
        let revision = fresh.revision;
        let at = |snapshot: &crate::auto_ui::Snapshot, i: usize| -> Pos2 {
            let rect = bubbles_at(snapshot, &mut Shell::default(), size, Lang::En, &[]).bubbles[i];
            Pos2::new(rect.left() + 40.0, rect.center().y)
        };
        let click = |snapshot: &crate::auto_ui::Snapshot, pos: Pos2| -> (Vec<SuggestionRequest>, Shell) {
            let mut shell = Shell::default();
            let drawn = bubbles_at(snapshot, &mut shell, size, Lang::En, &[pos]);
            let requests = drawn
                .actions
                .into_iter()
                .map(|action| match action {
                    Action::Suggestion(request) => request,
                    _ => panic!("only suggestion requests come from the bubbles"),
                })
                .collect();
            (requests, shell)
        };
        let (requests, shell) = click(&fresh, at(&fresh, 0));
        assert_eq!(requests, [SuggestionRequest::Enter { round: "phone".into(), revision }]);
        assert!(shell.open_card.is_none() && !shell.right_open);
        let (requests, _) = click(&fresh, at(&fresh, 3));
        assert_eq!(requests, [SuggestionRequest::Enter { round: "scene".into(), revision }]);
        let (requests, _) = click(&fresh, at(&fresh, 4));
        assert_eq!(requests, [SuggestionRequest::ReturnToChat]);
        let second = bubbles_at(&fresh, &mut Shell::default(), size, Lang::En, &[]).bubbles[1];
        let (requests, _) = click(&fresh, Pos2::new(second.right() - 15.0, second.center().y));
        assert_eq!(requests, [SuggestionRequest::Enter { round: "body".into(), revision }]);

        let character = in_round(fresh.clone(), &["character"]);
        let picker = bubbles_at(&character, &mut Shell::default(), size, Lang::En, &[]).bubbles[0];
        // The picker is a grid card: a title row, then tiles left to right.
        let first_tile = egui::pos2(picker.left() + 30.0, picker.top() + 70.0);
        let (requests, _) = click(&character, first_tile);
        assert_eq!(requests, [SuggestionRequest::Run { id: "change_character".into(), revision, choice: Some("c/d.vrm".into()), from_panel: false }]);
        let second_tile = egui::pos2(picker.center().x, picker.top() + 70.0);
        let (requests, _) = click(&character, second_tile);
        assert_eq!(requests, [SuggestionRequest::Run { id: "change_character".into(), revision, choice: Some("e/f.vrm".into()), from_panel: false }]);
        let (requests, _) = click(&character, at(&character, 3));
        assert_eq!(requests, [SuggestionRequest::Back]);

        let body = in_round(fresh.clone(), &["body"]);
        let device = bubbles_at(&body, &mut Shell::default(), size, Lang::En, &[]).bubbles[0];
        let control_y = device.bottom() - 27.0;
        let next_device = egui::pos2(device.right() - 16.0, control_y);
        let drawn = bubbles_at(&body, &mut Shell::default(), size, Lang::En, &[next_device]);
        assert!(drawn.actions.is_empty(), "browsing the camera list does not start capture");
        let drawn = bubbles_at(&body, &mut Shell::default(), size, Lang::En, &[next_device, egui::pos2(device.center().x, control_y)]);
        assert_eq!(drawn.actions, vec![Action::Suggestion(SuggestionRequest::Run { id: "track_body".into(), revision, choice: Some("1".into()), from_panel: false })]);
        let scene = in_round(fresh.clone(), &["scene"]);
        let preview = bubbles_at(&scene, &mut Shell::default(), size, Lang::En, &[]).bubbles[0];
        assert_eq!(click(&scene, egui::pos2(preview.left() + 30.0, preview.top() + 70.0)).0, [SuggestionRequest::Run { id: "change_scene".into(), revision, choice: Some("rooms/loft.glb".into()), from_panel: false }]);

        let phone = in_round(fresh.clone(), &["phone"]);
        let (requests, shell) = click(&phone, at(&phone, 1));
        assert_eq!(requests, [SuggestionRequest::Run { id: "pair_phone".into(), revision, choice: Some("start".into()), from_panel: false }]);
        assert!(!shell.right_open && shell.open_card.is_none());

        let mut talk = in_round(fresh.clone(), &["talk_ai"]);
        talk.chat_available = true;
        let bubbles = bubbles_at(&talk, &mut Shell::default(), size, Lang::En, &[]).bubbles;
        let confirm = egui::pos2(bubbles[0].center().x, bubbles[0].bottom() - 16.0);
        let drawn = bubbles_at(&talk, &mut Shell::default(), size, Lang::En, &[bubbles[1].center(), confirm]);
        let prompt = talk.menu.current().unwrap().bubbles[1].prompt.as_ref().unwrap().get(Lang::En);
        assert_eq!(drawn.actions, vec![Action::Suggestion(SuggestionRequest::Chat { text: prompt.to_owned() })]);
        talk.chat_available = false;
        let drawn = bubbles_at(&talk, &mut Shell::default(), size, Lang::En, &[bubbles[1].center(), confirm]);
        assert!(drawn.actions.is_empty(), "offline copy stays local");
    }

    #[test]
    fn first_open_keeps_the_handle_and_offers_a_keyboard_or_pointer_next_before_choices() {
        let size = Vec2::new(760.0, 520.0);
        let mut fresh = fresh_suggestions();
        fresh.menu.welcome_seen = false;
        let first = bubbles_at(&fresh, &mut Shell::default(), size, Lang::ZhTw, &[]);
        assert!(first.bubbles.is_empty() && first.button.is_some());
        let intro = first.intro.unwrap();
        let next = Pos2::new(intro.center().x, intro.bottom() - 15.0);
        let clicked = bubbles_at(&fresh, &mut Shell::default(), size, Lang::ZhTw, &[next]);
        let id = suggestions_id().with("intro").with("next");
        let keyboard = bubbles_with_input(&fresh, &mut Shell::default(), size, Lang::ZhTw, &[], Some(BubbleGesture::Key(id, egui::Key::Enter)));
        for result in [clicked, keyboard] {
            assert_eq!(result.actions, [Action::Suggestion(crate::control::SuggestionRequest::AcknowledgeWelcome { from_panel: false })]);
            assert!(result.button.is_some());
        }
    }

    #[test]
    fn an_off_center_press_centers_the_visible_welcome_prompt_and_choice_bounds() {
        for size in [Vec2::new(1000.0, 720.0), Vec2::new(420.0, 390.0)] {
            let mut round = fresh_suggestions();
            round.menu.welcome_seen = false;
            round.menu.collapsed = true;
            let mut shell = Shell::default();
            let folded = bubbles_at(&round, &mut shell, size, Lang::ZhTw, &[]);
            let click = folded.button.unwrap().center() + Vec2::new(8.0, -6.0);
            let open = bubbles_at(&round, &mut shell, size, Lang::ZhTw, &[click]);
            assert!(matches!(open.actions.as_slice(), [Action::Suggestion(crate::control::SuggestionRequest::Collapse { collapsed: false, .. })]));
            round.menu.collapsed = false;
            let welcome = bubbles_at(&round, &mut shell, size, Lang::ZhTw, &[]);
            let dialogue = welcome.intro.unwrap();
            assert!((dialogue.height() - 72.0).abs() < 1.0);
            assert!(welcome.button.unwrap().union(dialogue).center().distance(click) < 1.0);
            let next = Pos2::new(dialogue.center().x, dialogue.bottom() - 15.0);
            let menu = bubbles_with_input(&round, &mut shell, size, Lang::ZhTw, &[next], Some(BubbleGesture::Repaint));
            assert!(!shell.auto_ui.intro.showing() && !menu.bubbles.is_empty());
            let group = menu.bubbles.iter().fold(menu.button.unwrap(), |bounds, entry| bounds.union(*entry));
            assert!(group.center().distance(click) < 1.0);
            println!("stage {size:?}, press {click:?}, visible center {:?}, error {:.3} pt", group.center(), group.center().distance(click));
        }
    }

    #[test]
    fn a_quick_tap_and_keyboard_open_at_their_own_centers() {
        let size = Vec2::new(760.0, 520.0);
        for keyboard in [false, true] {
            let mut round = fresh_suggestions();
            round.menu.collapsed = true;
            let mut shell = Shell::default();
            let handle = bubbles_at(&round, &mut shell, size, Lang::En, &[]).button.unwrap();
            let (input, expected) = if keyboard {
                (BubbleGesture::Key(suggestions_id().with("toggle"), egui::Key::Space), handle.center())
            } else {
                let press = handle.center() + Vec2::new(9.0, 6.0);
                (BubbleGesture::Tap(press), press)
            };
            let clicked = bubbles_with_input(&round, &mut shell, size, Lang::En, &[], Some(input));
            assert!(matches!(clicked.actions.as_slice(), [Action::Suggestion(crate::control::SuggestionRequest::Collapse { collapsed: false, .. })]));
            round.menu.collapsed = false;
            let menu = bubbles_at(&round, &mut shell, size, Lang::En, &[]);
            let bounds = menu.bubbles.iter().fold(menu.button.unwrap(), |r, row| r.union(*row));
            assert!(bounds.center().distance(expected) <= 1.0, "keyboard={keyboard}, {bounds:?}, expected {expected:?}");
        }
    }

    #[test]
    fn the_round_button_folds_the_bubbles_away_and_brings_them_back() {
        use crate::control::SuggestionRequest;
        let size = Vec2::new(1280.0, 800.0);
        let fresh = fresh_suggestions();
        let open = bubbles_at(&fresh, &mut Shell::default(), size, Lang::ZhTw, &[]);
        let button = open.button.unwrap();
        let drawn = bubbles_at(&fresh, &mut Shell::default(), size, Lang::ZhTw, &[button.center()]);
        assert!(matches!(drawn.actions[..], [Action::Suggestion(SuggestionRequest::Collapse { collapsed: true, from_panel: false })]));
        // Folded (the engine remembers it): only the button, where it was.
        let mut folded = fresh.clone();
        folded.menu.collapsed = true;
        let drawn = bubbles_at(&folded, &mut Shell::default(), size, Lang::ZhTw, &[]);
        assert!(drawn.bubbles.is_empty(), "{:?}", drawn.bubbles);
        let folded_button = drawn.button.unwrap();
        let group = open.bubbles.iter().fold(button, |r, row| r.union(*row));
        assert!(folded_button.center().distance(group.center()) < 1.0);
        let drawn = bubbles_at(&folded, &mut Shell::default(), size, Lang::ZhTw, &[folded_button.center()]);
        assert!(matches!(drawn.actions[..], [Action::Suggestion(SuggestionRequest::Collapse { collapsed: false, from_panel: false })]));
        // A click where a bubble would be does nothing while folded.
        let drawn = bubbles_at(&folded, &mut Shell::default(), size, Lang::ZhTw, &[open.bubbles[0].center()]);
        assert!(drawn.actions.is_empty());
    }

    #[test]
    fn dragging_the_expanded_handle_moves_the_choices_and_tapping_still_collapses() {
        use crate::control::SuggestionRequest;
        let size = Vec2::new(940.0, 640.0);
        let mut open = fresh_suggestions();
        open.menu.avoid = vec![[0.40, 0.05, 0.61, 1.0]];
        let mut shell = Shell::default();
        let initial = bubbles_at(&open, &mut shell, size, Lang::En, &[]);
        let center = initial.button.unwrap().center();
        let target = initial.viewport.right_top() + Vec2::new(-initial.bubbles[0].width()-12.0, 150.0);
        let moved = bubbles_with_input(&open, &mut shell, size, Lang::En, &[], Some(BubbleGesture::Drag { from: center, to: target }));
        assert!(moved.actions.is_empty(), "dragging does not toggle the group or activate any choice");
        assert!(moved.button.unwrap().center().distance(target) < 1.0);
        assert_eq!(moved.bubbles.len(), initial.bubbles.len());
        let safe_x = initial.viewport.left() + initial.viewport.width() * 0.61;
        assert!(moved.bubbles.iter().all(|r| r.left() > safe_x && initial.viewport.contains_rect(*r)));

        let selected = bubbles_at(&open, &mut shell, size, Lang::En, &[moved.bubbles[0].center()]);
        assert_eq!(selected.actions, [Action::Suggestion(SuggestionRequest::Enter { round: "phone".into(), revision: open.revision })]);
        let tap = bubbles_with_input(&open, &mut shell, size, Lang::En, &[], Some(BubbleGesture::Drag { from: target, to: target + Vec2::new(2.0, 0.0) }));
        assert_eq!(tap.actions, [Action::Suggestion(SuggestionRequest::Collapse { collapsed: true, from_panel: false })]);
    }

    #[test]
    fn dragging_the_folded_ball_sets_a_clamped_anchor_without_expanding() {
        use crate::control::SuggestionRequest;
        let size = Vec2::new(940.0, 640.0);
        let open = fresh_suggestions();
        let mut folded = open.clone();
        folded.menu.collapsed = true;
        let mut shell = Shell::default();
        let initial = bubbles_at(&folded, &mut shell, size, Lang::En, &[]);
        let center = initial.button.unwrap().center();
        let offset = Vec2::new(4.0, 3.0);
        let drag = |s: &mut Shell, from, to| bubbles_with_input(&folded, s, size, Lang::En, &[], Some(BubbleGesture::Drag { from, to }));
        let tap = drag(&mut shell, center, center + Vec2::new(2.0, 0.0));
        assert_eq!(tap.actions, [Action::Suggestion(SuggestionRequest::Collapse { collapsed: false, from_panel: false })]);
        assert!(shell.auto_ui.ball_anchor.is_some());
        // The preceding tap established its own opening point. Drag the
        // handle from its current painted centre, maintaining the grab offset.
        let center = bubbles_at(&folded, &mut shell, size, Lang::En, &[]).button.unwrap().center();
        let dest = initial.viewport.center() + Vec2::new(160.0, -110.0);
        let moved = drag(&mut shell, center + offset, dest + offset);
        assert!(moved.actions.is_empty());
        assert!(moved.button.unwrap().center().distance(dest) < 1.0);
        let anchor = shell.auto_ui.ball_anchor.unwrap();
        let expanded = bubbles_at(&open, &mut shell, size, Lang::En, &[]);
        assert!(expanded.bubbles.iter().all(|r| expanded.viewport.contains_rect(*r) && !r.intersects(expanded.button.unwrap())));
        let group = expanded.bubbles.iter().fold(expanded.button.unwrap(), |r, row| r.union(*row));
        assert!(group.center().distance(dest) < 1.0);
        let resized = bubbles_at(&folded, &mut shell, Vec2::new(650.0, 440.0), Lang::En, &[]);
        let resized_menu = bubbles_at(&open, &mut shell, Vec2::new(650.0, 440.0), Lang::En, &[]);
        let bounds = resized_menu.bubbles.iter().fold(resized_menu.button.unwrap(), |r, row| r.union(*row));
        assert!(resized.button.unwrap().center().distance(bounds.center()) < 1.5);
        assert!(resized.viewport.contains_rect(bounds));
        assert_eq!(shell.auto_ui.ball_anchor, Some(anchor));
        let clipped = drag(&mut shell, dest, initial.viewport.max + Vec2::splat(90.0));
        assert!(clipped.actions.is_empty() && clipped.viewport.contains_rect(clipped.button.unwrap()));
        let edge = clipped.button.unwrap().center();
        let press = edge + Vec2::splat(bubble::BUTTON * 0.45);
        let _ = bubbles_at(&folded, &mut shell, size, Lang::En, &[press]);
        let expanded = bubbles_at(&open, &mut shell, size, Lang::En, &[]);
        let bounds = expanded.bubbles.iter().fold(expanded.button.unwrap(), |r, b| r.union(*b));
        assert!(bounds.center().distance(press) <= 1.0, "{bounds:?} press {press:?}");
        assert!(expanded.viewport.contains_rect(bounds));
    }

    #[test]
    fn the_bubbles_dim_to_half_after_a_few_idle_seconds_and_wake_on_the_pointer() {
        assert_eq!(bubble_dim(0.0), 1.0);
        assert_eq!(bubble_dim(bubble::IDLE - 0.1), 1.0);
        assert!((bubble_dim(bubble::IDLE + 5.0) - 0.5).abs() < 1e-6);
        // Time alone: one repaint is asked for when the wait is over.
        assert_eq!(bubble_wake(1.0), Some(bubble::IDLE - 1.0));
        assert_eq!(bubble_wake(bubble::IDLE + 1.0), None, "dimmed: nothing more to repaint");
    }

    #[test]
    fn no_suggestion_bubbles_are_drawn_without_a_round_when_off_or_over_the_tutorial() {
        let size = Vec2::new(1280.0, 800.0);
        let fresh = fresh_suggestions();
        let none = crate::auto_ui::Snapshot::default();
        let drawn = |snapshot: &crate::auto_ui::Snapshot, shell: &mut Shell| {
            let drawn = bubbles_at(snapshot, shell, size, Lang::En, &[]);
            (drawn.button, drawn.bubbles.len())
        };
        assert_eq!(drawn(&none, &mut Shell::default()), (None, 0));
        // Switched off, the engine publishes no round.
        let off = crate::auto_ui::Snapshot { enabled: false, ..fresh.clone() };
        assert_eq!(drawn(&off, &mut Shell::default()), (None, 0));
        let mut shell = Shell::default();
        shell.tutorial = Some(crate::tutorial::Tutorial::new(Lang::En));
        assert_eq!(drawn(&fresh, &mut shell), (None, 0));
        let mut shell = Shell::default();
        shell.close_prompt = true;
        assert_eq!(drawn(&fresh, &mut shell), (None, 0));
        let (button, bubbles) = drawn(&fresh, &mut Shell::default());
        assert!(button.is_some() && bubbles == 5);
    }
}
