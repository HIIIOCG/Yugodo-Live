//! Measure labels and controls, then place the visible column in stage coordinates.
use super::{AutoUiShell, UiInfo, bubble, glass};
use crate::i18n::Lang;
use egui::{FontId, Pos2, Rect, Vec2};

pub(super) struct Row {
    pub galley: std::sync::Arc<egui::Galley>,
    pub size: Vec2,
    pub interactive_content: bool,
}

pub(super) struct Column {
    pub button: Rect,
    pub rows: Vec<Rect>,
    pub bounds: Rect,
}

pub(super) fn measure(
    ctx: &egui::Context, viewport: Rect, room: Vec2, state: &AutoUiShell,
    info: &UiInfo, home: bool, chat_unavailable: bool,
) -> (Vec<Row>, f32) {
    let lang = info.lang;
    let bubbles = &state.bubbles;
    let avoid = &info.suggestions.menu.avoid;
    let max_width = if home {
        // Leave the face and body clear on a narrow stage. The widest clear
        // side is a useful upper bound when the character is centred.
        let left = avoid.iter().map(|r| r[0]).fold(1.0, f32::min);
        let right = avoid.iter().map(|r| 1.0 - r[2]).fold(1.0, f32::min);
        let clear = (viewport.width() * left.max(right) - (viewport.width() * 0.038).clamp(12.0, 60.0) - 6.0).max(165.0);
        (viewport.width() * 0.4).clamp(165.0, 248.0).min(clear)
    } else { (viewport.width() * 0.29).clamp(152.0, 310.0) }.min(room.x.max(100.0));
    let home_height = (max_width / 4.75).min((viewport.height() - bubble::BUTTON - 16.0) / 6.25).clamp(32.0, 52.0);
    let gap = if home { (home_height * 0.23).round() } else { bubble::GAP };
    let actions = bubbles.iter().filter(|b| b.kind != "chat_link").count().max(1) as f32;
    let home_height = home_height.min(((room.y - bubble::BUTTON - 26.0 - bubbles.len() as f32 * gap) / actions).max(24.0));
    let icon_size = if home { home_height * 0.43 } else { bubble::ICON };
    let label_room = max_width - bubble::PAD * 2.0 - icon_size - 8.0;
    let rows = bubbles.iter()
        .map(|b| {
            if b.kind == "chat_link" {
                let text = if chat_unavailable {
                    if lang == Lang::ZhTw { "尚未連接聊天視窗" } else { "No chat window connected" }
                } else { b.label.get(lang) };
                let galley = ctx.fonts_mut(|fonts| fonts.layout_no_wrap(text.to_owned(), FontId::proportional(11.5), glass::WEAK));
                let size = Vec2::new((galley.size().x + 12.0).ceil().max(52.0), 26.0);
                return Row { galley, size, interactive_content: false };
            }
            // A sentence for the AI may take three lines; everything else
            // is one line, cut short with an ellipsis when it has to be.
            let sentence = b.kind == "prompt";
            let text = b.label.get(lang);
            let main_font = if home { (home_height * 0.33).clamp(12.0, 16.0) } else { 13.0 };
            let mut job = egui::text::LayoutJob::simple(text.to_string(), FontId::proportional(main_font), glass::TEXT, label_room - if b.dismiss { bubble::CLOSE + 4.0 } else { 0.0 });
            if let Some(secondary) = &b.secondary {
                let suffix = format!("({})", secondary.get(lang));
                job.append(&suffix, 4.0, egui::TextFormat::simple(FontId::proportional((main_font * 0.75).max(9.0)), glass::WEAK));
                // Keep both tracking labels on one line even when a nearby
                // character limits the width of the floating controls.
                let available = job.wrap.max_width;
                job.wrap.max_width = f32::INFINITY;
                let natural = ctx.fonts_mut(|fonts| fonts.layout_job(job.clone()).size().x);
                if natural > available {
                    let scale = (available - 3.0) / natural;
                    for section in &mut job.sections {
                        section.format.font_id.size *= scale;
                        section.leading_space *= scale;
                    }
                }
            }
            job.wrap.max_rows = if sentence && viewport.height() >= 380.0 { 2 } else { 1 };
            job.wrap.break_anywhere = !sentence;
            let galley = ctx.fonts_mut(|fonts| fonts.layout_job(job));
            let width = bubble::PAD + bubble::ICON + 8.0 + galley.size().x + if b.dismiss { 4.0 + bubble::CLOSE + 6.0 } else { bubble::PAD + 1.0 };
            let content_size = state.content.size(b, max_width, room.y.min(viewport.height()));
            let size = if home { Vec2::new(max_width, home_height) } else {
                content_size
                    .unwrap_or_else(|| Vec2::new(width.ceil(), bubble::HEIGHT.max(galley.size().y + 16.0).ceil()))
            };
            Row { galley, size, interactive_content: content_size.is_some() }
        })
        .collect();
    (rows, gap)
}

/// The folded handle marks the centre of the whole column. Keep the column
/// on stage when the user places the handle near an edge.
pub(super) fn column(view: Rect, center: Pos2, sizes: impl ExactSizeIterator<Item = Vec2> + Clone, gap: f32) -> Column {
    let available = view.shrink(6.0);
    let width = sizes.clone().map(|s| s.x).fold(bubble::BUTTON, f32::max);
    let rows: f32 = sizes.clone().map(|s| s.y).sum();
    let count = sizes.len();
    let gap = gap.min((available.height() - bubble::BUTTON - rows) / count.max(1) as f32).max(0.0);
    let size = Vec2::new(width, bubble::BUTTON + rows + gap * count as f32);
    let origin = (center - size * 0.5).clamp(available.min, (available.max - size).max(available.min));
    let button = Rect::from_min_size(origin, Vec2::splat(bubble::BUTTON));
    let mut y = button.bottom();
    let rows = sizes.map(|row| {
        y += gap;
        let pos = Pos2::new(origin.x, y);
        y += row.y;
        Rect::from_min_size(pos, row)
    }).collect();
    Column { button, rows, bounds: Rect::from_min_size(origin, size) }
}
