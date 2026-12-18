//! The first-use welcome and the passive notice for a new feature.
use super::{glass, suggestions_id};
use crate::i18n::Lang;
use egui::{Align2, Color32, Context, CornerRadius, FontId, Pos2, Rect, Sense, Stroke, Vec2};

#[derive(Default)]
pub(super) struct Intro {
    welcome_since: Option<f64>,
    acknowledged: bool,
    reduced: bool,
}

impl Intro {
    pub fn observe(&mut self, open: bool, seen: bool, now: f64, reduce: impl FnOnce() -> bool) {
        if !open || seen || self.acknowledged {
            self.welcome_since = None;
        } else if self.welcome_since.is_none() {
            self.welcome_since = Some(now);
            self.reduced = reduce();
        }
    }

    pub fn showing(&self) -> bool { self.welcome_since.is_some() }

    /// Size the visible dialogue before centering the handle and message as one column.
    pub fn layout(&self, ctx: &Context, lang: Lang) -> Option<(std::sync::Arc<egui::Galley>, Vec2)> {
        self.welcome_since?;
        let label = if lang == Lang::ZhTw { "歡迎使用yugodo" } else { "Welcome to yugodo" };
        let galley = ctx.fonts_mut(|fonts| fonts.layout_no_wrap(label.to_owned(), FontId::proportional(14.0), glass::TEXT));
        let size = Vec2::new((galley.size().x + 28.0).ceil(), 72.0);
        Some((galley, size))
    }

    pub fn draw(&mut self, ctx: &Context, rect: Rect, galley: std::sync::Arc<egui::Galley>, lang: Lang, now: f64) -> bool {
        let Some(start) = self.welcome_since else { return false };
        let fade_in = if self.reduced { 1.0 } else { ((now - start) / 0.20).clamp(0.0, 1.0) as f32 };
        if fade_in < 1.0 { ctx.request_repaint(); }
        let zh = lang == Lang::ZhTw;
        let id = suggestions_id().with("intro");
        let clicked = egui::Area::new(id).order(egui::Order::Middle).fixed_pos(rect.min).movable(false)
            .show(ctx, |ui| {
                ui.set_opacity(fade_in);
                let (area, _) = ui.allocate_exact_size(rect.size(), Sense::hover());
                let message = Rect::from_min_size(area.min, Vec2::new(rect.width(), 36.0));
                let painter = ui.painter();
                let fill = glass::FILL;
                painter.rect_filled(message, CornerRadius::same(13), fill);
                painter.rect_stroke(message, CornerRadius::same(13), Stroke::new(1.0, glass::EDGE), egui::StrokeKind::Inside);
                let x = message.left() + super::bubble::BUTTON / 2.0;
                let y = message.top();
                painter.add(egui::Shape::convex_polygon(vec![Pos2::new(x - 3.0, y + 1.0), Pos2::new(x, y - 4.0), Pos2::new(x + 5.0, y + 1.0)], fill, Stroke::NONE));
                let spoken = ui.interact(message, id.with("message"), Sense::hover());
                spoken.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Label, true, galley.text()));
                ui.painter().galley(message.center() - galley.size() / 2.0, galley, glass::TEXT);
                let next = Rect::from_center_size(Pos2::new(message.center().x, message.bottom() + 21.0), Vec2::new(72.0, 30.0));
                let response = ui.interact(next, id.with("next"), Sense::click()).on_hover_cursor(egui::CursorIcon::PointingHand);
                let label = if zh { "下一步" } else { "Next" };
                response.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, true, label));
                let painter = ui.painter();
                let (next, fill) = glass::button_face(next, &response);
                painter.rect_filled(next, CornerRadius::same(15), fill);
                painter.rect_stroke(next, CornerRadius::same(15), Stroke::new(1.0, if response.has_focus() { Color32::WHITE } else { glass::EDGE }), egui::StrokeKind::Inside);
                painter.text(next.center(), Align2::CENTER_CENTER, label, FontId::proportional(13.0), glass::TEXT);
                response.clicked()
            }).inner;
        if clicked {
            self.acknowledged = true;
            self.welcome_since = None;
            ctx.request_repaint();
        }
        clicked
    }
}

pub(super) fn feature_tip(ctx: &Context, viewport: Rect, lang: Lang) {
    let label = if lang == Lang::ZhTw { "接下來您可以.." } else { "Next, you can.." };
    let galley = ctx.fonts_mut(|fonts| fonts.layout_no_wrap(label.to_owned(), FontId::proportional(14.0), glass::TEXT));
    let size = galley.size() + Vec2::new(28.0, 16.0);
    let pos = Pos2::new(viewport.center().x - size.x / 2.0, viewport.top() + 12.0);
    egui::Area::new(suggestions_id().with("feature_tip")).order(egui::Order::Foreground)
        .fixed_pos(pos).interactable(false).show(ctx, |ui| {
            let (rect, response) = ui.allocate_exact_size(size, Sense::hover());
            response.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Label, true, label));
            ui.painter().rect_filled(rect, CornerRadius::same(13), glass::FILL);
            ui.painter().rect_stroke(rect, CornerRadius::same(13), Stroke::new(1.0, glass::EDGE), egui::StrokeKind::Inside);
            ui.painter().galley(rect.center() - galley.size() / 2.0, galley, glass::TEXT);
        });
}

/// Read the desktop accessibility preference when it is first needed.
pub(super) fn reduced_motion(ctx: &Context) -> bool {
    if ctx.global_style().animation_time <= 0.0 { return true; }
    #[cfg(windows)]
    {
        use windows_sys::Win32::UI::WindowsAndMessaging::{SPI_GETCLIENTAREAANIMATION, SystemParametersInfoW};
        let mut enabled: i32 = 1;
        // This read-only SPI key writes a BOOL to the provided pointer.
        unsafe { SystemParametersInfoW(SPI_GETCLIENTAREAANIMATION, 0, (&mut enabled as *mut i32).cast(), 0) != 0 && enabled == 0 }
    }
    #[cfg(target_os = "macos")]
    {
        std::process::Command::new("/usr/bin/defaults").args(["read", "com.apple.universalaccess", "reduceMotion"])
            .output().is_ok_and(|out| out.status.success() && out.stdout.strip_suffix(b"\n").unwrap_or(&out.stdout) == b"1")
    }
    #[cfg(not(any(windows, target_os = "macos")))]
    { false }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_the_unacknowledged_welcome_blocks_choices() {
        let mut intro = Intro::default();
        intro.observe(true, false, 0.0, || false);
        intro.observe(true, false, 8.0, || panic!("refresh does not restart"));
        assert!(intro.showing());
        intro.observe(true, true, 9.0, || panic!("choices need no motion preference lookup"));
        assert!(!intro.showing());
        intro.observe(false, true, 10.0, || false);
        intro.observe(true, true, 11.0, || false);
        assert!(!intro.showing());
    }
}
