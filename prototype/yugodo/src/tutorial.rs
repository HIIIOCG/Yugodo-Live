//! Tutorial mode: a card over the 3D view that walks through the basics one
//! step at a time, in three parts: using the 3D view (turn, move and zoom,
//! back to the start), the project (workspace) folders in the left menu,
//! and the pin and transparent modes. Everything else is left to the AI.
//!
//! Steps with something to try notice when the user has done it (a drag in
//! the 3D view, the menu opened) and say so; Next always works, nothing is
//! forced. The top bar button a step talks about is outlined.
//!
//! Language: the tutorial starts in the language Yugodo was installed in
//! (`install_language` in preferences.json, written by the installer), or
//! the interface language when that is unknown, and has its own switch.
//! The interface language itself is not changed.
//!
//! Opened from the left menu ("Tutorial") or by an AI with
//! `POST /api/window/tutorial?on=1`.

use crate::i18n::{Lang, TutorialText, fill, tutorial_text};
use crate::ui::theme;
use egui::{Align, Align2, Color32, CornerRadius, Frame, Id, Layout, Margin, Pos2, Rect, RichText, Sense, Stroke, Vec2};

/// What a step asks the user to try.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Goal {
    None,
    /// Left drag in the 3D view.
    Orbit,
    /// Right or middle drag, or the wheel, in the 3D view.
    PanOrZoom,
    /// Double click in the 3D view, or R / Home.
    Reset,
    /// The left menu open.
    LeftMenu,
    /// The window pinned on top.
    Pinned,
    /// Transparent mode entered (this ends the tutorial: its card is not
    /// shown in transparent mode).
    Transparent,
}

/// The steps in order: what each asks, and the top bar button it points at.
/// Their words are in [`TutorialText::steps`], the part each belongs to in
/// [`PART`].
pub const STEPS: [(Goal, Option<Target>); 8] = [
    (Goal::None, None),
    // 1. The 3D view.
    (Goal::Orbit, None),
    (Goal::PanOrZoom, None),
    (Goal::Reset, None),
    // 2. Project folders.
    (Goal::LeftMenu, Some(Target::Menu)),
    (Goal::None, None),
    // 3. Pin and transparent mode.
    (Goal::Pinned, Some(Target::Pin)),
    (Goal::Transparent, Some(Target::Transparent)),
];

/// Which part each step is in (0: the welcome), an index into
/// [`TutorialText::parts`].
pub const PART: [usize; STEPS.len()] = [0, 1, 1, 1, 2, 2, 3, 3];

/// Outline and "done" colour: the brand green.
const ACCENT: Color32 = Color32::from_rgb(0xfe, 0x49, 0x13); // brand orange, docs/brand/2026-12-11

/// Buttons a step can point at; the top bar records where they are.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Target {
    Menu,
    Pin,
    Transparent,
}

/// The tutorial while it is open.
#[derive(Debug, Clone, PartialEq)]
pub struct Tutorial {
    pub step: usize,
    pub lang: Lang,
    /// Which steps' goals were reached.
    pub done: [bool; STEPS.len()],
}

impl Tutorial {
    pub fn new(lang: Lang) -> Tutorial {
        Tutorial { step: 0, lang, done: [false; STEPS.len()] }
    }

    pub fn goal(&self) -> Goal {
        STEPS[self.step].0
    }
}

/// The language the tutorial starts in: the install language when known,
/// else the interface's.
pub fn start_lang(install: Option<Lang>, interface: Lang) -> Lang {
    install.unwrap_or(interface)
}

fn targets_id() -> Id {
    Id::unique("tutorial-targets")
}

/// Called by the top bar: where a button the tutorial may point at is.
pub fn mark_target(ctx: &egui::Context, target: Target, rect: Rect) {
    ctx.data_mut(|d| {
        d.get_temp_mut_or_default::<std::collections::HashMap<Target, Rect>>(targets_id())
            .insert(target, rect);
    });
}

fn target_rect(ctx: &egui::Context, target: Target) -> Option<Rect> {
    ctx.data(|d| {
        d.get_temp::<std::collections::HashMap<Target, Rect>>(targets_id())
            .and_then(|map| map.get(&target).copied())
    })
}

/// Has the user just done what `goal` asks? Read from this frame's input.
fn reached(ctx: &egui::Context, goal: Goal, viewport: Rect, card: Option<Rect>, left_open: bool, pinned: bool) -> bool {
    let in_view = |pos: Option<Pos2>| pos.is_some_and(|p| viewport.contains(p) && !card.is_some_and(|c| c.contains(p)));
    ctx.input(|i| {
        let pos = i.pointer.interact_pos().or(i.pointer.hover_pos());
        let moving = i.pointer.delta().length() > 0.5;
        match goal {
            Goal::None => false,
            Goal::Orbit => {
                moving && in_view(pos) && i.pointer.primary_down() && !i.modifiers.shift && !i.modifiers.ctrl
            }
            Goal::PanOrZoom => {
                (moving && in_view(pos) && (i.pointer.secondary_down() || i.pointer.middle_down()))
                    || (in_view(pos) && i.smooth_scroll_delta.y.abs() > 0.0)
            }
            Goal::Reset => {
                (in_view(pos) && i.pointer.button_double_clicked(egui::PointerButton::Primary))
                    || i.key_pressed(egui::Key::R)
                    || i.key_pressed(egui::Key::Home)
            }
            Goal::LeftMenu => left_open,
            Goal::Pinned => pinned,
            // Seen by the window, which closes the tutorial.
            Goal::Transparent => false,
        }
    })
}

/// Draw the tutorial card over the 3D view (when open) and follow what
/// the user does. Closing sets `tutorial` to `None`.
pub fn show(
    ctx: &egui::Context,
    viewport: Rect,
    tutorial: &mut Option<Tutorial>,
    ui_lang: Lang,
    left_open: bool,
    pinned: bool,
) {
    let Some(tour) = tutorial.as_mut() else { return };
    let t = theme();
    let text: &TutorialText = tutorial_text(tour.lang);
    let (goal, target) = STEPS[tour.step];

    // The card's rect from the last frame, so a click on it is not taken
    // for a click in the 3D view.
    let card_id = Id::unique("tutorial-card");
    let last_card = ctx.memory(|m| m.area_rect(card_id));
    if !tour.done[tour.step] && reached(ctx, goal, viewport, last_card, left_open, pinned) {
        tour.done[tour.step] = true;
    }
    let done = tour.done[tour.step];

    // Outline the button the step talks about, pulsing until it is used.
    if let Some(target) = target
        && let Some(rect) = target_rect(ctx, target)
    {
        let pulse = if done { 1.0 } else { 0.55 + 0.45 * (ctx.input(|i| i.time) as f32 * 4.0).sin().abs() };
        let color = if done { ACCENT } else { ACCENT.gamma_multiply(pulse) };
        ctx.layer_painter(egui::LayerId::new(egui::Order::Foreground, Id::unique("tutorial-target")))
            .rect_stroke(rect.shrink(2.0), CornerRadius::same(6), Stroke::new(2.0, color), egui::StrokeKind::Inside);
        if !done {
            ctx.request_repaint();
        }
    }

    let width = (viewport.width() - 32.0).clamp(240.0, 400.0);
    let mut close = false;
    let mut next = false;
    let mut back = false;
    let mut switch_lang = false;
    let last = tour.step + 1 == STEPS.len();
    // At the bottom centre of the 3D view (it moves when side panels open).
    egui::Area::new(card_id)
        .order(egui::Order::Foreground)
        .fixed_pos(Pos2::new(viewport.center().x, viewport.bottom() - 20.0))
        .pivot(Align2::CENTER_BOTTOM)
        .constrain_to(viewport)
        .show(ctx, |ui| {
            Frame::new()
                .fill(t.bar.gamma_multiply(0.97))
                .stroke(Stroke::new(1.0, t.line))
                .corner_radius(CornerRadius::same(8))
                .inner_margin(Margin::symmetric(16, 12))
                .shadow(egui::Shadow { offset: [0, 4], blur: 16, spread: 0, color: Color32::from_black_alpha(120) })
                .show(ui, |ui| {
                    ui.set_width(width);
                    ui.horizontal(|ui| {
                        ui.label(
                            RichText::new(format!(
                                "{} · {}",
                                text.parts[PART[tour.step]],
                                fill(text.step_of, format!("{} / {}", tour.step + 1, STEPS.len()))
                            ))
                                .size(11.5)
                                .color(t.weak),
                        );
                        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                            if ui.small_button("×").on_hover_text(text.close).clicked() {
                                close = true;
                            }
                            let other = other_lang(tour.lang);
                            if ui.small_button(other.native_name()).on_hover_text(text.switch_lang).clicked() {
                                switch_lang = true;
                            }
                        });
                    });
                    ui.add_space(4.0);
                    let (title, body) = text.steps[tour.step];
                    let body = with_labels(body, ui_lang);
                    ui.label(RichText::new(title).size(16.0).color(t.strong));
                    ui.add_space(2.0);
                    ui.add(egui::Label::new(RichText::new(body).size(13.0).color(t.text)).wrap());
                    if goal != Goal::None {
                        ui.add_space(6.0);
                        // "●" for both: the fonts have no check mark.
                        let (mark, words, color) = if done { ("●", text.nice, ACCENT) } else { ("●", text.try_it, t.weak) };
                        ui.label(RichText::new(format!("{mark} {words}")).size(12.0).color(color));
                    }
                    ui.add_space(8.0);
                    ui.horizontal(|ui| {
                        if tour.step > 0 && ui.button(text.back).clicked() {
                            back = true;
                        }
                        // Progress dots.
                        let (rect, _) = ui.allocate_exact_size(Vec2::new(STEPS.len() as f32 * 10.0 + 8.0, 16.0), Sense::hover());
                        for i in 0..STEPS.len() {
                            let c = Pos2::new(rect.left() + 8.0 + i as f32 * 10.0, rect.center().y);
                            let color = if i == tour.step { t.strong } else if i < tour.step { t.weak } else { t.disabled };
                            ui.painter().circle_filled(c, 3.0, color);
                        }
                        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                            let label = if last { text.finish } else { text.next };
                            let mut button = egui::Button::new(RichText::new(label).color(t.strong));
                            if done || goal == Goal::None {
                                button = button.fill(t.selection);
                            }
                            if ui.add(button).clicked() {
                                next = true;
                            }
                        });
                    });
                });
        });

    if switch_lang {
        tour.lang = other_lang(tour.lang);
    }
    if back {
        tour.step -= 1;
    }
    if next {
        if last {
            close = true;
        } else {
            tour.step += 1;
        }
    }
    if close {
        *tutorial = None;
    }
}

/// Put the interface's own labels (in its language, which may not be the
/// tutorial's) into a step's text, so it names what is on screen.
pub fn with_labels(body: &str, ui_lang: Lang) -> String {
    let s = ui_lang.strings();
    body.replace("{list}", s.workspaces)
        .replace("{new}", s.new_workspace)
        .replace("{open}", s.open_folder.trim_end_matches('…'))
        .replace("{opaque}", s.menu_opaque)
}

fn other_lang(lang: Lang) -> Lang {
    match lang {
        Lang::En => Lang::ZhTw,
        Lang::ZhTw => Lang::En,
    }
}

/// `install_language` as written by the installer (`zh-TW`, `zh`, `en`...).
pub fn parse_install_lang(code: &str) -> Option<Lang> {
    let code = code.trim().to_ascii_lowercase();
    if code.starts_with("zh") {
        Some(Lang::ZhTw)
    } else if code.starts_with("en") {
        Some(Lang::En)
    } else {
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn install_language_decides_the_start() {
        assert_eq!(parse_install_lang("zh-TW"), Some(Lang::ZhTw));
        assert_eq!(parse_install_lang("zh"), Some(Lang::ZhTw));
        assert_eq!(parse_install_lang("en"), Some(Lang::En));
        assert_eq!(parse_install_lang("fr"), None);
        assert_eq!(start_lang(Some(Lang::ZhTw), Lang::En), Lang::ZhTw);
        assert_eq!(start_lang(None, Lang::En), Lang::En);
    }

    #[test]
    fn every_step_has_text_in_both_languages() {
        for lang in Lang::ALL {
            let text = tutorial_text(lang);
            assert_eq!(text.steps.len(), STEPS.len());
            assert!(text.steps.iter().all(|(title, body)| !title.is_empty() && !body.is_empty()));
            // Labels come from the interface's language, whatever the tutorial's.
            let folders = with_labels(text.steps[5].1, Lang::En);
            assert!(folders.contains("New workspace") && !folders.contains('{'), "{folders}");
            assert!(!with_labels(text.steps[7].1, Lang::ZhTw).contains('{'));
        }
    }
}
