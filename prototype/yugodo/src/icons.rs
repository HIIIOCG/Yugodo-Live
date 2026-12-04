//! Interface icons: Lucide 1.77.0 (ISC; a few derived from Feather, MIT),
//! drawn from the prebuilt white atlases in `assets/icons/`.
//!
//! The atlases, their position table and the license text are compiled into
//! the program, so it needs no files at run time. At start both atlases are
//! uploaded as egui textures; each icon is drawn from the one that matches
//! the screen scale (2x above 125 %), tinted with a colour of the theme.
//! Icons are looked up by *role* (`card.scene`, `topbar.close`...): the map
//! from roles to Lucide names is `assets/icons/ui-icons.json`, so changing an
//! icon is a data change (then `tools/build-icon-atlas.py`).

use egui::{Color32, Pos2, Rect, TextureHandle, Vec2};
use serde_json::Value;
use std::collections::HashMap;
use std::sync::Arc;

const ATLAS_JSON: &str = include_str!("../assets/icons/lucide-atlas.json");
const ATLAS_1X: &[u8] = include_bytes!("../assets/icons/lucide-24@1x.png");
const ATLAS_2X: &[u8] = include_bytes!("../assets/icons/lucide-24@2x.png");
/// Full text of Lucide's license (ISC, plus MIT for the Feather icons).
pub const LUCIDE_LICENSE: &str = include_str!("../assets/icons/lucide/LICENSE");
/// The Lucide release the atlases were made from.
pub const LUCIDE_VERSION: &str = "1.77.0";

struct Atlas {
    texture: TextureHandle,
    size: Vec2,
    /// Lucide name to its cell, in pixels of this atlas.
    rects: HashMap<String, Rect>,
}

pub struct Icons {
    one: Atlas,
    two: Atlas,
    /// Role to Lucide name.
    roles: HashMap<String, String>,
}

impl Icons {
    /// Decode the atlases and upload them. `None` (and a warning) if the
    /// embedded data is broken, in which case the UI falls back to letters.
    pub fn load(ctx: &egui::Context) -> Option<Icons> {
        let table: Value = serde_json::from_str(ATLAS_JSON).ok()?;
        let roles = table["roles"]
            .as_object()?
            .iter()
            .filter_map(|(role, name)| Some((role.clone(), name.as_str()?.to_string())))
            .collect();
        let atlas = |key: &str, bytes: &[u8]| -> Option<Atlas> {
            let image = image::load_from_memory_with_format(bytes, image::ImageFormat::Png)
                .ok()?
                .to_rgba8();
            let (w, h) = image.dimensions();
            let color = egui::ColorImage::from_rgba_unmultiplied([w as usize, h as usize], image.as_raw());
            let texture = ctx.load_texture(format!("lucide@{key}"), color, egui::TextureOptions::LINEAR);
            let rects = table["atlases"][key]["rects"]
                .as_object()?
                .iter()
                .filter_map(|(name, r)| {
                    let r = r.as_array()?;
                    let v = |i: usize| r.get(i)?.as_f64().map(|x| x as f32);
                    let rect = Rect::from_min_size(Pos2::new(v(0)?, v(1)?), Vec2::new(v(2)?, v(3)?));
                    Some((name.clone(), rect))
                })
                .collect();
            Some(Atlas {
                texture,
                size: Vec2::new(w as f32, h as f32),
                rects,
            })
        };
        let loaded = atlas("1x", ATLAS_1X).zip(atlas("2x", ATLAS_2X));
        if loaded.is_none() {
            eprintln!("warning: the icon atlas could not be read; the UI shows letters instead");
        }
        let (one, two) = loaded?;
        Some(Icons { one, two, roles })
    }

    /// Whether a role has an icon.
    pub fn has(&self, role: &str) -> bool {
        self.roles
            .get(role)
            .is_some_and(|name| self.one.rects.contains_key(name))
    }

    /// The icon of a role as an egui image of `size` points, tinted.
    pub fn image(&self, ctx: &egui::Context, role: &str, size: f32, color: Color32) -> Option<egui::Image<'static>> {
        let name = self.roles.get(role)?;
        let atlas = if ctx.pixels_per_point() > 1.25 { &self.two } else { &self.one };
        let cell = *atlas.rects.get(name)?;
        let uv = Rect::from_min_max(
            (cell.min.to_vec2() / atlas.size).to_pos2(),
            (cell.max.to_vec2() / atlas.size).to_pos2(),
        );
        Some(
            egui::Image::from_texture((atlas.texture.id(), Vec2::splat(size)))
                .uv(uv)
                .tint(color),
        )
    }

    /// Paint a role's icon into `rect`, turned by `angle` radians about its
    /// centre (the expand arrow turns as it opens).
    pub fn paint(&self, ui: &egui::Ui, role: &str, rect: Rect, color: Color32, angle: f32) -> bool {
        match self.image(ui.ctx(), role, rect.width(), color) {
            Some(image) => {
                let image = if angle != 0.0 {
                    image.rotate(angle, Vec2::splat(0.5))
                } else {
                    image
                };
                image.paint_at(ui, rect);
                true
            }
            None => false,
        }
    }
}

fn store_id() -> egui::Id {
    egui::Id::unique("lucide-icons")
}

/// Load the icons once and keep them with the context.
pub fn install(ctx: &egui::Context) {
    if let Some(icons) = Icons::load(ctx) {
        ctx.data_mut(|data| data.insert_temp(store_id(), Arc::new(icons)));
    }
}

/// The icons installed in this context, if any.
pub fn get(ctx: &egui::Context) -> Option<Arc<Icons>> {
    ctx.data(|data| data.get_temp::<Arc<Icons>>(store_id()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_role_has_a_cell_in_both_atlases() {
        let ctx = egui::Context::default();
        let icons = Icons::load(&ctx).expect("embedded atlases decode");
        assert!(icons.roles.len() >= 33);
        for (role, name) in &icons.roles {
            assert!(icons.one.rects.contains_key(name), "{role} -> {name} missing in 1x");
            assert!(icons.two.rects.contains_key(name), "{role} -> {name} missing in 2x");
            assert!(icons.has(role));
        }
        // The cells lie inside their atlas.
        for atlas in [&icons.one, &icons.two] {
            let bounds = Rect::from_min_size(Pos2::ZERO, atlas.size);
            assert!(atlas.rects.values().all(|r| bounds.contains_rect(*r)));
        }
        assert!(LUCIDE_LICENSE.contains("ISC") && LUCIDE_LICENSE.contains("MIT"));
    }
}
