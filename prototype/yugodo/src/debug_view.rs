//! Render debug views: the window can show one channel of the renderer
//! instead of the finished picture (clay, direct / indirect light, a
//! luminance heat map, reflections, AO, shadows, normals, albedo, IDs...).
//!
//! * Chosen with the buttons in the 3D view's corner (ui.rs), the node
//!   parameter `display/quality` → `debug_view` (one of [`VIEWS`]), or F4 /
//!   Shift+F4 in the window. Stored in `Settings::display.debug_view`.
//! * The character / prop shaders fill the view's value while they shade
//!   (debug_view_mesh.wgsl) and write it into the part ID target, not into
//!   the HDR picture: screen-space GI, SSR, haze and lamp halos keep their
//!   input. [`DebugPass`] then draws the picture from the scene targets
//!   (debug_view.wgsl) in place of post-processing. Clay goes through the
//!   normal post-processing.
//! * The final picture (view 0) costs nothing extra: no pass, and only a
//!   few uniform branches in the shaders.
//! * The object and material ID views read back the pixel under the mouse
//!   (`Gpu::debug_pick`), and the window names what is there. The other
//!   views give the number under the mouse ([`probe_text`]: EV, roughness,
//!   metres, lights...), read from a 1×1 float target the pass fills.
//! * Every view has a legend ([`legend`]): the colour scale with numbers
//!   and units, or what each colour means. The window draws it in the 3D
//!   area's corner (ui.rs).
//! * Overdraw and shading cost add up in the part target: the mesh
//!   pipelines are built once more with an additive blend there
//!   ([`ADDITIVE_KEY`]). The noise view keeps two small textures of its
//!   own between frames; the exposure zones are drawn from the finished
//!   picture, after post-processing ([`after_post`]).

use std::sync::Mutex;

/// Every view, by its node value, in button order. The index is the mode
/// number the shaders use (`DBG_*` in debug_view_mesh.wgsl).
pub const VIEWS: [&str; 69] = [
    "final",
    "clay",
    "direct",
    "indirect",
    "luminance",
    "reflections",
    "ao",
    "shadows",
    "shadow_source",
    "normals",
    "albedo",
    "roughness_metallic",
    "emissive",
    "depth",
    "lights",
    "object_id",
    "material_id",
    "part_mask",
    "distance",
    "motion",
    "history",
    "rt_rays",
    "rt_hits",
    "wireframe",
    "triangle_density",
    "crowd_lod",
    "texel_density",
    // The baked GI volume (render/gi_volume.rs): its light, probe dots.
    "gi_probes",
    // Split channels, as Unreal's buffer views.
    "roughness",
    "metallic",
    "specular",
    "diffuse",
    "sun_only",
    "lamps_only",
    "sky_bounce_only",
    // Diagnostics.
    "albedo_check",
    "noise",
    "penumbra",
    "history_length",
    "overdraw",
    "shading_cost",
    "exposure_zones",
    // Every shadow in its own colour (sun, key lamp, other lamps, AO).
    "shadow_layers",
    // The final picture without the grade (fx::grade): no white balance,
    // automatic exposure, contrast or saturation. For comparing.
    "ungraded",
    // The layers the picture is the sum of (linear, shown through the
    // final picture's display transform), their sum, the picture before
    // post-processing and the difference between the two.
    "layer_sun_diffuse",
    "layer_sun_specular",
    "layer_lamp_diffuse",
    "layer_lamp_specular",
    "layer_character_light",
    "layer_indirect_diffuse",
    "layer_indirect_specular",
    "layer_emission",
    "layer_occlusion",
    "layer_sum",
    "beauty",
    "rebuild_error",
    // What post-processing's character stage does to the picture.
    "post_diff",
    "yugo_layers",
    // The rendered light as it is, nothing after the renderer (no grade,
    // tone curve, bloom or character post): what a measurement should read.
    "raw",
    // TOON (scene-lit MToon characters, mtoon_scene): its layers, to take
    // apart and put together again in a paint program.
    "toon_layers",
    "toon_lit_mask",
    "toon_shade2_mask",
    "toon_cast_shadow",
    "toon_lit_colour",
    "toon_shade_colour",
    "toon_light_mix",
    "toon_rim",
    "toon_light_dir",
    // Internal, no button: texture streaming's GPU feedback
    // (texture_stream.rs); the window draws it offscreen, small.
    "texel_feedback",
];

/// Button rows: lighting, material, geometry / IDs, time and performance.
pub const GROUPS: [&[u32]; 6] = [
    &[0, 43, 58, 1, 2, 3, 31, 30, 32, 33, 34, 4, 41, 5, 6, 7, 42, 8, 37, 14, 27],
    &[10, 35, 9, 11, 28, 29, 12, 16, 26],
    &[13, 23, 24, 15, 17, 18, 39],
    &[19, 20, 38, 36, 21, 22, 40, 25],
    &[54, 53, 55, 44, 45, 46, 47, 48, 49, 50, 51, 52, 56, 57],
    &[59, 60, 61, 62, 63, 64, 65, 66, 67],
];

pub const OBJECT_ID: u32 = 15;
/// Texture streaming's feedback (texture_stream.rs): not a button, F4
/// skips it, nothing to pick.
pub const TEXEL_FEEDBACK: u32 = 68;
/// Views without a button.
pub const HIDDEN: [u32; 1] = [TEXEL_FEEDBACK];
pub const MATERIAL_ID: u32 = 16;
pub const NOISE: u32 = 36;
pub const OVERDRAW: u32 = 39;
pub const SHADING_COST: u32 = 40;
pub const EXPOSURE_ZONES: u32 = 41;
pub const LAYER_FIRST: u32 = 44;
pub const BEAUTY: u32 = 54;
pub const REBUILD_ERROR: u32 = 55;
pub const POST_DIFF: u32 = 56;
pub const YUGO: u32 = 57;
/// The Yugo character post's layers the `yugo_layers` view separates: the
/// toggle of each (`yugo_style_post.<key>`), Chinese and English name and
/// tint (sRGB, as debug_view.wgsl).
pub const YUGO_LAYERS: [(&str, &str, &str, [u8; 3]); 9] = [
    ("sep_shadow", "① 分離陰影", "1 separated shadow", [89, 137, 255]),
    ("sep_rim", "② 分離邊光", "2 separated rim", [255, 242, 124]),
    ("ao", "③ 角色 AO", "3 character AO", [196, 196, 196]),
    ("scene_blend", "④ 場景色融合", "4 scene blend", [89, 242, 242]),
    ("tint", "⑤ 陰影染色", "5 shade tint", [203, 149, 255]),
    ("rim_light", "⑥ 邊緣光", "6 rim light", [255, 255, 255]),
    ("drop_shadow", "⑦ 二次陰影", "7 drop shadow", [255, 89, 89]),
    ("dark_halo", "⑧ 暗暈", "8 dark halo", [255, 180, 0]),
    ("light_halo", "⑨ 亮暈", "9 light halo", [124, 255, 149]),
];
/// The final picture with the grade bypassed (`fx::GradeMode::Bypass`):
/// drawn like the final picture, nothing else changes.
pub const UNGRADED: u32 = 43;
/// The rendered light with nothing after the renderer (`fx::Settings::raw`).
pub const RAW: u32 = 58;
/// Added to the key of the mesh pipelines (`Gpu::pipelines`) for the views
/// that add up in the part target (overdraw, shading cost).
pub const ADDITIVE_KEY: u32 = 0x200;
/// Key bit of the mesh pipelines built with the debug views compiled in
/// (`SHADE_DEBUG` in debug_view_mesh.wgsl); without it they are left out.
pub const PIPELINES_KEY: u32 = 0x400;
/// Depth and distance views: metres shown from black (near) to white.
pub const DEPTH_RANGE: f32 = 20.0;

/// The view shows the style's own targets (or goes through the normal
/// post-processing): the mesh shaders do not write its value into the
/// part target, so props keep clearing the character mask where they
/// cover it (render.rs `STYLE_OCCLUDER`). Clay, part / mask, distance.
pub fn shows_style_targets(index: u32) -> bool {
    // (Also the views of the finished picture and of the character post:
    // they run the normal post-processing on the style's own targets.)
    matches!(index, 1 | 17 | 18) || after_post(index) || index == YUGO
}

/// A view's index from its node value (or its index as text).
pub fn index(id: &str) -> Option<u32> {
    VIEWS
        .iter()
        .position(|v| *v == id)
        .map(|i| i as u32)
        .or_else(|| id.parse::<u32>().ok().filter(|&i| (i as usize) < VIEWS.len()))
}

/// A view's node value (the final picture when out of range).
pub fn id(index: u32) -> &'static str {
    VIEWS.get(index as usize).copied().unwrap_or(VIEWS[0])
}

/// The next view (F4) or the one before (Shift+F4), wrapping.
pub fn step(index: u32, back: bool) -> u32 {
    let n = VIEWS.len() as u32;
    let mut i = index.min(n - 1);
    loop {
        i = if back { (i + n - 1) % n } else { (i + 1) % n };
        if !HIDDEN.contains(&i) {
            return i;
        }
    }
}

/// The view needs the debug pass in place of post-processing (everything
/// but the final picture, clay and the views drawn after post-processing).
pub fn uses_pass(index: u32) -> bool {
    index >= 2 && (index as usize) < VIEWS.len() && !after_post(index) && index != UNGRADED && index != RAW
}

/// The view is drawn from the finished picture, after post-processing.
pub fn after_post(index: u32) -> bool {
    index == EXPOSURE_ZONES || index == POST_DIFF
}

/// The view is a linear layer shown through post-processing's display
/// transform (the layers, their sum, the picture before post-processing).
pub fn linear(index: u32) -> bool {
    (LAYER_FIRST..=BEAUTY).contains(&index)
}

/// `post` with the Yugo character post's layers off, all but `keep` (which
/// stays as the user has it).
pub fn yugo_variant(post: &fx::Settings, keep: Option<usize>) -> fx::Settings {
    let mut out = post.clone();
    for (i, (key, ..)) in YUGO_LAYERS.iter().enumerate() {
        if keep == Some(i) {
            continue;
        }
        let key = format!("yugo_style_post.{key}");
        out.default_character.set(&key, 0.0);
        for c in &mut out.characters {
            c.set(&key, 0.0);
        }
        for s in &mut out.shared {
            s.set_number(&key, 0.0);
        }
    }
    out
}

/// `post` as the layer views' display transform: the final picture's
/// exposure (the metered part from `auto_ev`), white balance setting, tone
/// curve, contrast and saturation; nothing that depends on the picture's
/// content (metering, bloom, glow, the character post) or its place on
/// screen (vignette, sharpening), so every layer goes through the same
/// transform.
pub fn display_settings(post: &fx::Settings, auto_ev: Option<f32>) -> fx::Settings {
    let mut out = yugo_variant(post, None);
    out.exposure_ev += if post.auto_exposure { auto_ev.unwrap_or(0.0) } else { 0.0 };
    out.auto_exposure = false;
    out.auto_wb = false;
    out.highlight_protect = 0.0;
    out.shadow_lift = 0.0;
    out.bloom = false;
    out.glow = false;
    out.fxaa = false;
    out.vignette = 0.0;
    out.sharpen = 0.0;
    out
}

/// The view's mesh pipelines blend the part target additively.
pub fn additive(index: u32) -> bool {
    index == OVERDRAW || index == SHADING_COST
}

/// The view's values are smooth (light, shadow, material channels), so the
/// deferred renderer's TAA accumulates them over frames like the final
/// picture (deferred_taa.wgsl `debug_part`). Without it a view showed each
/// frame's jittered samples as they are and stair-stepped and crawled where
/// the final picture is smooth. IDs, counts and timing views stay per frame.
pub fn accumulates(index: u32) -> bool {
    const SMOOTH: [&str; 30] = [
        "direct",
        "indirect",
        "reflections",
        "ao",
        "shadows",
        "normals",
        "albedo",
        "roughness_metallic",
        "emissive",
        "depth",
        "roughness",
        "metallic",
        "specular",
        "diffuse",
        "sun_only",
        "lamps_only",
        "sky_bounce_only",
        "penumbra",
        "shadow_layers",
        "gi_probes",
        "layer_sun_diffuse",
        "layer_sun_specular",
        "layer_lamp_diffuse",
        "layer_lamp_specular",
        "layer_character_light",
        "layer_indirect_diffuse",
        "layer_indirect_specular",
        "layer_emission",
        "layer_occlusion",
        "layer_sum",
    ];
    (index as usize) < VIEWS.len() && SMOOTH.contains(&VIEWS[index as usize])
}

/// The view names what is under the mouse (object and material ID).
pub fn names(index: u32) -> bool {
    index == OBJECT_ID || index == MATERIAL_ID
}

/// The view reads back the pixel under the mouse: the ID views' name, the
/// others' number ([`probe_text`]).
pub fn picks(index: u32) -> bool {
    names(index) || (index >= 2 && (index as usize) < VIEWS.len() && !matches!(index, 8 | 20 | 22 | 23 | 25 | 27 | 42 | 43 | 58 | TEXEL_FEEDBACK))
}

/// What the grade's metering found (`fx::PostFx::grade_readout`): the
/// estimated light in kelvin and the automatic exposure in stops. The
/// renderer sets it from the window's picture; the legend shows it.
static GRADE: Mutex<Option<(f32, f32)>> = Mutex::new(None);

pub fn set_grade(readout: Option<(f32, f32)>) {
    if let Ok(mut g) = GRADE.lock() {
        *g = readout;
    }
}

/// The last metering (kelvin, automatic exposure in stops), for
/// `GET /api/window` (`grade`).
pub fn grade() -> Option<(f32, f32)> {
    *GRADE.lock().ok()?
}

/// "light ≈ 3100 K · auto exposure +2.4 EV", for the legend of the final
/// picture's views (ungraded, exposure zones).
pub fn grade_text(zh: bool) -> Option<String> {
    let (kelvin, ev) = (*GRADE.lock().ok()?)?;
    let kelvin = (kelvin / 50.0).round() * 50.0;
    Some(if zh {
        format!("估計光源 ≈ {kelvin:.0} K · 自動曝光 {ev:+.1} EV")
    } else {
        format!("light ≈ {kelvin:.0} K · auto exposure {ev:+.1} EV")
    })
}

/// What is under the mouse in the ID views, for the label in the corner.
static PICK_LABEL: Mutex<Option<String>> = Mutex::new(None);

pub fn set_pick_label(label: Option<String>) {
    if let Ok(mut l) = PICK_LABEL.lock() {
        *l = label;
    }
}

pub fn pick_label() -> Option<String> {
    PICK_LABEL.lock().ok().and_then(|l| l.clone())
}

/// The numbers under the mouse (the probe of [`DebugPass`]): the view they
/// are of and its four values (debug_view.wgsl `view`).
static PROBE: Mutex<Option<(u32, [f32; 4])>> = Mutex::new(None);

pub fn probe_value() -> Option<(u32, [f32; 4])> {
    PROBE.lock().ok().and_then(|p| *p)
}

fn set_probe(value: Option<(u32, [f32; 4])>) {
    if let Ok(mut p) = PROBE.lock() {
        *p = value;
    }
}

/// The number under the mouse in view `index`, in words ("-2.3 EV",
/// "roughness 0.62"); `None` where the view has no value there.
pub fn probe_text(index: u32, zh: bool) -> Option<String> {
    let (view, v) = probe_value()?;
    if view != index {
        return None;
    }
    let t = |z: &str, e: &str| if zh { z.to_string() } else { e.to_string() };
    if v[3] < 0.5 {
        return Some(t("（這裡沒有值）", "(no value here)"));
    }
    Some(match index {
        2 | 3 | 4 | 5 | 12 | 30..=34 => {
            if v[0] < -15.0 {
                t("全黑（沒有光）", "black (no light)")
            } else {
                format!("{:+.1} EV", v[0])
            }
        }
        6 => format!("AO {:.2}", v[0]),
        7 => format!("{} {:.0} %", t("照到", "lit"), v[0] * 100.0),
        9 => format!("{} x {:+.2}  y {:+.2}  z {:+.2}", t("法線", "normal"), v[0], v[1], v[2]),
        10 => format!("sRGB {:.0}, {:.0}, {:.0}", v[0], v[1], v[2]),
        11 => format!("{} {:.2} · {} {:.2}", t("粗糙度", "roughness"), v[0], t("金屬", "metallic"), v[1]),
        28 => format!("{} {:.2}", t("粗糙度", "roughness"), v[0]),
        29 => format!("{} {:.2}", t("金屬", "metallic"), v[0]),
        13 | 18 => format!("{:.2} m", v[0]),
        17 => format!("{} {:.0} %", t("角色層", "character layer"), v[0] * 100.0),
        14 => format!("{:.0} {}", v[0], t("盞燈", "lights")),
        19 => format!("{:.1} {} ({:+.1}, {:+.1})", v[2], t("像素／格", "px/frame"), v[0], v[1]),
        21 => format!("{:.0} {}", v[0], t("條光線", "rays")),
        24 => format!("{:.0} {}", v[0], t("條邊", "edges")),
        26 => {
            if v[2] > 0.5 {
                return Some(t("（沒有貼圖）", "(no texture)"));
            }
            let verdict = crate::texel_audit::verdict(v[0], zh);
            format!("{:.2} {} · {:.0} {} · {verdict}", v[0], t("貼圖像素／畫面像素", "texels/px"), v[1], t("貼圖像素／公尺", "texels/m"))
        }
        35 => {
            let verdict = if v[2] < -0.5 {
                t("太暗", "too dark")
            } else if v[2] > 0.5 {
                t("太亮", "too bright")
            } else {
                t("合格", "in range")
            };
            let kind = if v[1] > 0.5 { t("金屬 180–255", "metal 180-255") } else { t("非金屬 30–240", "non-metal 30-240") };
            format!("sRGB {:.0} · {verdict}（{kind}）", v[0])
        }
        36 => format!("{:.2} % {}", v[0], t("亮度變化／格", "change/frame")),
        37 => {
            if v[2] > 0.75 {
                t("背光或沒有光追陰影", "facing away / no traced shadow")
            } else if v[2] < 0.25 {
                t("全亮，沒有遮擋物", "fully lit, no blocker")
            } else {
                format!("{} {:.1} cm · {} {:.1} m", t("半影寬", "penumbra"), v[0], t("遮擋物距離", "blocker"), v[1])
            }
        }
        38 => {
            if v[1] > 0.5 {
                t("沒有歷史緩衝", "no history kept")
            } else {
                format!("{:.0} {}", v[0], t("格歷史", "frames of history"))
            }
        }
        39 => format!("{:.1} {}", v[0], t("次著色", "fragments shaded")),
        40 => format!("{} {:.0}", t("成本", "cost"), v[0]),
        52 => format!("{} {:.2} · {} {:.2} → {} {:.2}", t("材質 AO", "material AO"), v[0], t("螢幕遮蔽", "screen occlusion"), v[1], t("實際用", "applied"), v[2]),
        44..=51 | 53 | 54 => {
            let y = 0.2126 * v[0] + 0.7152 * v[1] + 0.0722 * v[2];
            if y < 1e-5 {
                t("0（這一層在這裡沒有光）", "0 (no light in this layer here)")
            } else {
                format!("{:.3}, {:.3}, {:.3} {} · {:+.1} EV", v[0], v[1], v[2], t("（線性）", "(linear)"), y.log2())
            }
        }
        55 => {
            if v[0] < 2e-4 {
                t("誤差 0（加得回來）", "error 0 (the layers add up)")
            } else {
                format!("{} {:.4}（{} {:.1} %）", t("誤差", "error"), v[0], t("佔這個像素", "of this pixel"), v[1])
            }
        }
        56 => {
            let side = if v[1] > 0.5 { t("角色上", "on a character") } else { t("背景", "background") };
            if v[0].abs() < 0.2 {
                format!("{} · {side}", t("後製沒有改這裡", "post-processing leaves this alone"))
            } else if v[0] < 0.0 {
                format!("{} {:.1} % · {side}", t("後製壓暗", "post darkens"), -v[0])
            } else {
                format!("{} {:.1} % · {side}", t("後製提亮", "post brightens"), v[0])
            }
        }
        57 => {
            if v[0] < 0.0 || v[1].abs() < 0.2 {
                t("角色後製沒有動這裡", "the character post leaves this alone")
            } else {
                let (_, z, e, _) = YUGO_LAYERS[(v[0] as usize).min(8)];
                format!("{} {:+.1} %（{} {:+.1} %）", if zh { z } else { e }, v[1], t("九層合計", "all nine"), v[2])
            }
        }
        41 => {
            let zone = match v[1] as u32 {
                5 => t("爆掉", "clipped"),
                4 => t("快爆", "near clip"),
                3 => t("中間調／膚色", "mid-grey / skin"),
                2 => t("暗部", "shadows"),
                1 => t("死黑", "crushed"),
                _ => t("一般", "normal"),
            };
            format!("{:.0} % · {zone}", v[0])
        }
        _ => return None,
    })
}

/// How a legend's scale is painted.
#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Scale {
    /// No scale (only colours with names).
    None,
    /// Blue, green, red: the heat maps.
    Heat,
    /// Black to white.
    Grey,
    /// Red, yellow, green (history length).
    Health,
}

/// A view's legend: the scale's numbers (position 0–1 and label), its unit,
/// and colours with their meaning (sRGB, Chinese, English).
pub struct Legend {
    pub scale: Scale,
    pub ticks: &'static [(f32, &'static str)],
    pub unit: (&'static str, &'static str),
    pub swatches: &'static [([u8; 3], &'static str, &'static str)],
}

/// A heat map's colour (as debug_view.wgsl `heat`), sRGB.
pub fn heat(t: f32) -> [u8; 3] {
    let x = t.clamp(0.0, 1.0);
    let c = |k: f32| ((1.5 - (4.0 * x - k).abs()).clamp(0.0, 1.0) * 255.0) as u8;
    [c(3.0), c(2.0), c(1.0)]
}

/// The colour of scale `scale` at `t` (0–1), sRGB.
pub fn scale_colour(scale: Scale, t: f32) -> [u8; 3] {
    let t = t.clamp(0.0, 1.0);
    match scale {
        Scale::None => [0, 0, 0],
        Scale::Heat => heat(t),
        Scale::Grey => [(t * 255.0) as u8; 3],
        Scale::Health => {
            let mix = |a: [f32; 3], b: [f32; 3], k: f32| [a[0] + (b[0] - a[0]) * k, a[1] + (b[1] - a[1]) * k, a[2] + (b[2] - a[2]) * k];
            let c = if t < 0.5 { mix([0.9, 0.05, 0.03], [0.9, 0.8, 0.05], t * 2.0) } else { mix([0.9, 0.8, 0.05], [0.05, 0.75, 0.15], t * 2.0 - 1.0) };
            // The shader's colours are linear; the legend's are sRGB.
            c.map(|x| (x.powf(1.0 / 2.2) * 255.0) as u8)
        }
    }
}

/// The legend of view `index` (none: the picture explains itself).
pub fn legend(index: u32) -> Option<Legend> {
    const NONE: &[(f32, &str)] = &[];
    const NO_SWATCH: &[([u8; 3], &str, &str)] = &[];
    // Light stored for display: code = (1 - exp(-2^EV))^(1 / 2.2).
    const LIGHT: &[(f32, &str)] = &[(0.28, "-4"), (0.50, "-2"), (0.65, "-1"), (0.81, "0"), (0.94, "+1"), (0.99, "+2")];
    let light = Legend { scale: Scale::Grey, ticks: LIGHT, unit: ("EV（0 = 主光下的白色表面）", "EV (0 = white under the main light)"), swatches: NO_SWATCH };
    Some(match index {
        2 | 3 | 5 | 12 | 30..=34 | 63..=66 => light,
        59 => Legend {
            scale: Scale::None,
            ticks: NONE,
            unit: ("TOON 的三層（只有吃場景光的 MToon 角色）", "TOON's three layers (scene-lit MToon characters)"),
            swatches: &[([255, 255, 255], "亮面", "lit"), ([188, 188, 188], "暗面", "shade"), ([131, 131, 131], "雙層影", "second shade")],
        },
        60 | 61 | 62 => Legend {
            scale: Scale::Grey,
            ticks: &[(0.0, "0"), (1.0, "1")],
            unit: match index {
                60 => ("白 = 亮面（唯一的明暗交界）", "white = lit side (the one light / shade edge)"),
                61 => ("白 = 雙層影（暗面裡更深的那層）", "white = second shade (the deeper layer in the shade)"),
                _ => ("白 = 被擋住的投影（窗框、葉子…）", "white = cast shadow (window bars, leaves...)"),
            },
            swatches: NO_SWATCH,
        },
        67 => Legend {
            scale: Scale::None,
            ticks: NONE,
            unit: ("角色光的方向（每個角色一個顏色，RGB = XYZ × 0.5 + 0.5）", "the character light's direction (one colour per character, RGB = XYZ x 0.5 + 0.5)"),
            swatches: &[([255, 128, 128], "從 +X（右）", "from +X (right)"), ([128, 255, 128], "從上方", "from above"), ([128, 128, 255], "從 +Z（前）", "from +Z (front)")],
        },
        4 => Legend {
            scale: Scale::Heat,
            ticks: &[(0.0, "-8"), (1.0 / 6.0, "-6"), (2.0 / 6.0, "-4"), (0.5, "-2"), (4.0 / 6.0, "0"), (5.0 / 6.0, "+2"), (1.0, "+4")],
            unit: ("EV（0 = 主光下的白色表面，每條線 1 EV）", "EV (0 = white under the main light, a line per EV)"),
            swatches: NO_SWATCH,
        },
        6 => Legend { scale: Scale::Grey, ticks: &[(0.0, "0"), (0.5, "0.5"), (1.0, "1")], unit: ("AO（1 = 沒被遮住）", "AO (1 = open)"), swatches: NO_SWATCH },
        7 => Legend { scale: Scale::Grey, ticks: &[(0.0, "0 %"), (0.5, "50 %"), (1.0, "100 %")], unit: ("照得到的光的比例", "share of the light that arrives"), swatches: NO_SWATCH },
        8 => Legend {
            scale: Scale::None,
            ticks: NONE,
            unit: ("底色 = 太陽陰影走哪條路；亮色 = 被誰擋住", "tint = the sun shadow's path; bright = what blocks"),
            swatches: &[
                ([13, 56, 64], "光追", "ray traced"),
                ([71, 46, 10], "城市陰影圖", "city map"),
                ([46, 20, 64], "場景陰影圖", "scene map"),
                ([31, 31, 31], "陰影關", "off"),
                ([230, 56, 64], "被場景擋", "blocked by the scene"),
                ([13, 255, 64], "被角色擋", "by a character"),
                ([13, 56, 255], "被燈影擋", "by a lamp shadow"),
            ],
        },
        9 => Legend {
            scale: Scale::None,
            ticks: NONE,
            unit: ("世界座標的法線方向", "world-space normal direction"),
            swatches: &[([255, 128, 128], "朝 +X（右）", "+X (right)"), ([128, 255, 128], "朝 +Y（上）", "+Y (up)"), ([128, 128, 255], "朝 +Z（前）", "+Z (front)")],
        },
        10 => Legend { scale: Scale::None, ticks: NONE, unit: ("底色，sRGB 0–255", "base colour, sRGB 0-255"), swatches: NO_SWATCH },
        11 => Legend {
            scale: Scale::None,
            ticks: NONE,
            unit: ("紅 = 粗糙度，綠 = 金屬", "red = roughness, green = metallic"),
            swatches: &[([0, 0, 0], "光滑非金屬", "smooth non-metal"), ([255, 0, 0], "粗糙非金屬", "rough non-metal"), ([0, 255, 0], "光滑金屬", "smooth metal"), ([255, 255, 0], "粗糙金屬", "rough metal")],
        },
        13 => Legend { scale: Scale::Grey, ticks: &[(0.0, "0"), (0.25, "5"), (0.5, "10"), (0.75, "15"), (1.0, "20+")], unit: ("公尺（到鏡頭）", "metres from the camera"), swatches: NO_SWATCH },
        14 => Legend { scale: Scale::Heat, ticks: &[(0.0, "0"), (0.25, "2"), (0.5, "4"), (0.75, "6"), (1.0, "8+")], unit: ("盞燈／像素", "lights per pixel"), swatches: NO_SWATCH },
        17 => Legend {
            scale: Scale::None,
            ticks: NONE,
            unit: ("角色層的覆蓋（被擋住之後）；顏色 = 部件 ID", "character layer coverage after occlusion; colour = part ID"),
            swatches: &[([255, 40, 30], "被半透明的東西擋住（玻璃、紗簾），越紅擋越多", "behind something translucent (glass, sheers): redder = more hidden"), ([40, 40, 40], "不在角色層（道具、人群、被擋住）", "not in the layer (props, the crowd, hidden)")],
        },
        18 => Legend { scale: Scale::Grey, ticks: &[(0.0, "20+"), (0.5, "10"), (1.0, "0")], unit: ("公尺（只有角色）", "metres (characters only)"), swatches: NO_SWATCH },
        19 => Legend {
            scale: Scale::Grey,
            ticks: &[(0.0, "0"), (0.25, "4"), (0.5, "8"), (0.75, "12"), (1.0, "16+")],
            unit: ("像素／格（越亮越快，顏色 = 方向）", "pixels per frame (brighter = faster, hue = direction)"),
            swatches: &[([255, 0, 0], "往右", "right"), ([128, 255, 0], "往下", "down"), ([0, 255, 255], "往左", "left"), ([128, 0, 255], "往上", "up")],
        },
        20 => Legend {
            scale: Scale::None,
            ticks: NONE,
            unit: ("反彈光／AO 能不能沿用上一格", "can bounced light / AO reuse last frame"),
            swatches: &[([38, 217, 64], "可以", "yes"), ([255, 140, 0], "深度不合（剛露出來）", "depth mismatch (just uncovered)"), ([255, 26, 26], "上一格在畫面外", "off screen last frame"), ([64, 64, 64], "沒有歷史", "no history")],
        },
        21 => Legend { scale: Scale::Heat, ticks: &[(0.0, "0"), (0.25, "8"), (0.5, "16"), (0.75, "24"), (1.0, "32+")], unit: ("條光線／像素", "rays per pixel"), swatches: NO_SWATCH },
        22 => Legend {
            scale: Scale::None,
            ticks: NONE,
            unit: ("光追反射打到哪", "where reflection rays land"),
            swatches: &[([31, 31, 31], "沒追", "not traced"), ([26, 89, 255], "沒打到（天空）", "miss (sky)"), ([255, 0, 0], "打到，很近", "hit, near"), ([255, 255, 0], "打到，5 m 以上", "hit, 5 m or more")],
        },
        24 => Legend { scale: Scale::Heat, ticks: &[(0.0, "0"), (0.5, "12"), (1.0, "24+")], unit: ("條三角形邊／7×7 像素", "triangle edges per 7x7 pixels"), swatches: NO_SWATCH },
        25 => Legend {
            scale: Scale::None,
            ticks: NONE,
            unit: ("群眾多久更新一次", "how often the crowd updates"),
            swatches: &[([51, 230, 77], "每格更新", "every frame"), ([255, 140, 26], "隔格更新", "every other frame"), ([90, 90, 90], "不是群眾", "not crowd")],
        },
        26 => Legend {
            scale: Scale::Heat,
            ticks: &[(0.0, "1/4"), (0.25, "1/2"), (0.5, "1"), (0.75, "2"), (1.0, "4+")],
            unit: ("貼圖像素／畫面像素，照 8 倍非等向過濾實際取樣算（1 = 剛好；藍 < 1/2 會糊，紅只是多用記憶體）", "texels per pixel as the 8x anisotropic sampler reads them (1 = right; blue under 1/2 blurs, red only costs memory)"),
            swatches: &[([124, 124, 124], "沒有貼圖", "no texture")],
        },
        27 => Legend {
            scale: Scale::None,
            ticks: NONE,
            unit: ("烘焙 GI 的光與探針", "baked GI light and its probes"),
            swatches: &[([26, 255, 51], "探針可用", "probe usable"), ([255, 26, 26], "探針埋在物體裡", "probe inside geometry"), ([115, 13, 115], "還沒烘焙", "nothing baked")],
        },
        28 => Legend { scale: Scale::Grey, ticks: &[(0.0, "0"), (0.25, "0.25"), (0.5, "0.5"), (0.75, "0.75"), (1.0, "1")], unit: ("粗糙度（0 鏡面 → 1 霧面）", "roughness (0 mirror to 1 matte)"), swatches: NO_SWATCH },
        29 => Legend { scale: Scale::Grey, ticks: &[(0.0, "0"), (1.0, "1")], unit: ("金屬（0 非金屬、1 金屬；中間值通常是錯的）", "metallic (0 or 1; in-between is usually wrong)"), swatches: NO_SWATCH },
        35 => Legend {
            scale: Scale::None,
            ticks: NONE,
            unit: ("底色亮度（sRGB）在不在 PBR 合理範圍", "is the base colour's sRGB brightness in the PBR range"),
            swatches: &[([150, 150, 150], "合格（灰階 = 亮度）", "in range (grey = brightness)"), ([230, 20, 10], "太暗：低於 30（金屬低於 180）", "too dark: under 30 (metal under 180)"), ([20, 90, 255], "太亮：高於 240", "too bright: over 240")],
        },
        36 => Legend { scale: Scale::Heat, ticks: &[(0.0, "0"), (0.25, "1"), (0.5, "2"), (0.75, "3"), (1.0, "4+")], unit: ("% 亮度變化／格（約 8 格平均）", "% brightness change per frame (about 8 frames)"), swatches: NO_SWATCH },
        37 => Legend {
            scale: Scale::Heat,
            ticks: &[(0.0, "0"), (0.25, "8"), (0.5, "16"), (0.75, "24"), (1.0, "32+")],
            unit: ("太陽半影寬度，公分（越寬降噪抹越開）", "sun penumbra width, cm (wider = more denoiser blur)"),
            swatches: &[([110, 110, 110], "全亮，沒有遮擋物", "fully lit, no blocker"), ([20, 20, 20], "背光／沒有光追陰影", "facing away / no traced shadow")],
        },
        38 => Legend {
            scale: Scale::Health,
            ticks: &[(0.0, "0"), (0.25, "6"), (0.5, "12"), (0.75, "18"), (1.0, "24+")],
            unit: ("累積了幾格歷史（少 = 剛露出來，會有雜點）", "frames of history (few = just uncovered, noisy)"),
            swatches: &[([60, 60, 60], "這裡不留歷史", "no history kept here")],
        },
        39 => Legend { scale: Scale::Heat, ticks: &[(0.125, "1"), (0.25, "2"), (0.5, "4"), (0.75, "6"), (1.0, "8+")], unit: ("同一個像素著色幾次（1 = 沒有白算）", "fragments shaded per pixel (1 = nothing wasted)"), swatches: NO_SWATCH },
        40 => Legend { scale: Scale::Heat, ticks: &[(0.0, "0"), (0.25, "10"), (0.5, "20"), (0.75, "30"), (1.0, "40+")], unit: ("成本 = 算燈次數＋光線數（疊起來的全算）", "cost = lights evaluated + rays (every layer)"), swatches: NO_SWATCH },
        41 => Legend {
            scale: Scale::None,
            ticks: NONE,
            unit: ("最終畫面的曝光分區（sRGB %）", "exposure zones of the final picture (sRGB %)"),
            swatches: &[
                ([255, 40, 40], "爆掉：98.5 % 以上", "clipped: 98.5 % and up"),
                ([255, 236, 0], "快爆：90–98 %", "near clip: 90-98 %"),
                ([64, 203, 89], "中間調／膚色：38–56 %", "mid-grey / skin: 38-56 %"),
                ([0, 97, 231], "暗部：10 % 以下", "shadows: 10 % and under"),
                ([159, 0, 203], "死黑：2.5 % 以下", "crushed: 2.5 % and under"),
                ([128, 128, 128], "其他（灰階）", "the rest (greyscale)"),
            ],
        },
        44..=51 | 53 | 54 => Legend {
            scale: Scale::None,
            ticks: NONE,
            unit: ("線性的光（曝光前），用和最終畫面同一個曝光／色調曲線顯示；各層相加 = 成品", "linear light (before exposure), shown with the final picture's exposure / tone curve; the layers add up to the picture"),
            swatches: NO_SWATCH,
        },
        52 => Legend {
            scale: Scale::None,
            ticks: NONE,
            unit: ("實際套在間接光上的遮蔽（越暗擋越多）", "the occlusion applied to indirect light (darker = more)"),
            swatches: &[([255, 0, 0], "紅：材質的 AO 貼圖", "red: the material's AO map"), ([0, 255, 0], "綠：螢幕空間／膠囊遮蔽", "green: screen-space / capsule term"), ([0, 0, 255], "藍：實際用的（兩者取小）", "blue: the one used (smaller of the two)"), ([255, 255, 255], "白：沒有遮蔽", "white: no occlusion")],
        },
        55 => Legend {
            scale: Scale::Heat,
            ticks: &[(0.0, "0"), (0.25, "0.001"), (0.5, "0.004"), (0.75, "0.016"), (1.0, "0.06+")],
            unit: ("成品 − 各層相加（線性，1 = 主光下的白；對數刻度）；全藍才對", "picture - sum of layers (linear, 1 = white under the main light; log scale); all blue = correct"),
            swatches: NO_SWATCH,
        },
        56 => Legend {
            scale: Scale::None,
            ticks: NONE,
            unit: ("最終畫面 − 沒有角色後製的畫面（顯示亮度；12.5 % 全亮）", "final picture - the picture without the character post (display brightness; full at 12.5 %)"),
            swatches: &[([255, 40, 40], "後製壓暗", "post darkens"), ([60, 255, 80], "後製提亮", "post brightens"), ([30, 30, 100], "角色的範圍（藍底）", "the characters (blue ground)"), ([40, 40, 40], "沒有改", "unchanged")],
        },
        57 => Legend {
            scale: Scale::None,
            ticks: NONE,
            unit: ("角色後製每一層單獨改了多少亮度（越亮改越多；約 10 格輪一次）", "how much each character-post layer alone changes brightness (cycles over about 10 frames)"),
            swatches: &[
                (YUGO_LAYERS[0].3, YUGO_LAYERS[0].1, YUGO_LAYERS[0].2),
                (YUGO_LAYERS[1].3, YUGO_LAYERS[1].1, YUGO_LAYERS[1].2),
                (YUGO_LAYERS[2].3, YUGO_LAYERS[2].1, YUGO_LAYERS[2].2),
                (YUGO_LAYERS[3].3, YUGO_LAYERS[3].1, YUGO_LAYERS[3].2),
                (YUGO_LAYERS[4].3, YUGO_LAYERS[4].1, YUGO_LAYERS[4].2),
                (YUGO_LAYERS[5].3, YUGO_LAYERS[5].1, YUGO_LAYERS[5].2),
                (YUGO_LAYERS[6].3, YUGO_LAYERS[6].1, YUGO_LAYERS[6].2),
                (YUGO_LAYERS[7].3, YUGO_LAYERS[7].1, YUGO_LAYERS[7].2),
                (YUGO_LAYERS[8].3, YUGO_LAYERS[8].1, YUGO_LAYERS[8].2),
            ],
        },
        42 => Legend {
            scale: Scale::None,
            ticks: NONE,
            unit: ("每一層陰影各一個顏色（越亮擋得越多，重疊會混色）", "each shadow layer in its own colour (brighter = more blocked; overlaps mix)"),
            swatches: &[
                ([96, 83, 22], "太陽的陰影（室內大部分都是，所以畫得淡）", "the sun's shadow (most of an interior, so drawn dim)"),
                ([22, 216, 255], "主燈（這裡最亮的那盞）的陰影", "the key lamp's shadow (the brightest lamp here)"),
                ([255, 48, 230], "其他燈的陰影", "the other lamps' shadows"),
                ([128, 128, 128], "接觸陰影（AO）", "contact occlusion (AO)"),
                ([10, 10, 10], "沒有任何陰影", "no shadow at all"),
            ],
        },
        _ => return None,
    })
}

/// debug_view_mesh.wgsl for the mesh shaders, with the ray the penumbra
/// view needs: the distance to what blocks the sun (0 nothing; -1 without
/// ray tracing).
pub fn mesh_wgsl(ray_query: bool) -> String {
    let blocker = if ray_query {
        "fn dbg_blocker(origin: vec3<f32>, dir: vec3<f32>) -> f32 {\n    var rq: ray_query;\n    rayQueryInitialize(&rq, scene_accel, RayDesc(RAY_FLAG_FORCE_OPAQUE, u32(shadow.rays.z), 0.0, 10000.0, origin, dir));\n    rayQueryProceed(&rq);\n    let hit = rayQueryGetCommittedIntersection(&rq);\n    if hit.kind == RAY_QUERY_INTERSECTION_NONE {\n        return 0.0;\n    }\n    return hit.t;\n}\n"
    } else {
        "fn dbg_blocker(origin: vec3<f32>, dir: vec3<f32>) -> f32 {\n    return -1.0;\n}\n"
    };
    format!("{}\n{}", include_str!("debug_view_mesh.wgsl"), blocker)
}

/// Material code of a draw for the material ID view: the feature `material`
/// preset (index in `texgen::Material::ALL`) from its base texture's name,
/// 254 for a texture of its own (characters, models), 0 plain colour.
pub fn material_code(base_image: Option<&str>) -> u32 {
    let Some(name) = base_image else { return 0 };
    let Some(rest) = name.strip_prefix(crate::texgen::NAME_PREFIX) else { return 254 };
    let id = rest.split('/').next().unwrap_or("");
    crate::texgen::Material::ALL
        .iter()
        .position(|m| m.id() == id)
        .map_or(254, |i| i as u32)
}

/// Words for a material code and reflection kind (the ID view's label).
pub fn material_label(code: u32, reflect_kind: u32) -> String {
    let material = match code {
        254 => "texture".to_string(),
        c => crate::texgen::Material::ALL
            .get(c as usize)
            .map_or_else(|| format!("#{c}"), |m| m.id().to_string()),
    };
    let reflect = match reflect_kind {
        1 => " + clearcoat",
        2 => " + glass",
        3 => " + mirror",
        _ => "",
    };
    format!("{material}{reflect}")
}

/// Unique id of every uploaded draw (the object ID view), 24 bits.
static NEXT_UID: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(1);

pub fn next_uid() -> u32 {
    (NEXT_UID.fetch_add(1, std::sync::atomic::Ordering::Relaxed) & 0x00ff_ffff).max(1)
}

#[repr(C)]
#[derive(Clone, Copy, bytemuck::Pod, bytemuck::Zeroable)]
struct Params {
    params: [f32; 4],
    pick: [f32; 4],
    size: [f32; 4],
}

/// What a view is drawn from.
pub struct Inputs<'a> {
    /// The HDR scene, the part target and the view distance (resolved, the
    /// picture's size).
    pub hdr: &'a wgpu::TextureView,
    pub part: &'a wgpu::TextureView,
    pub distance: &'a wgpu::TextureView,
    /// The deferred renderer's motion vectors (uv units), when it drew.
    pub motion: Option<&'a wgpu::TextureView>,
    /// The deferred renderer's traced sun as its denoiser keeps it (r
    /// visibility, g view depth, b blocker distance, a frames of history),
    /// when it traced.
    pub sun_history: Option<&'a wgpu::TextureView>,
    /// The picture's size.
    pub size: (u32, u32),
    /// 2^exposure.
    pub exposure: f32,
    /// The pixel under the mouse: its numbers are read back ([`probe_value`]).
    pub pick: Option<(u32, u32)>,
    /// The frame's post-processing settings, the exposure its metering
    /// adds (stops) and its camera (the character post's AO): the layer
    /// views' display transform and the post views.
    pub post: &'a fx::Settings,
    pub auto_ev: Option<f32>,
    pub camera: Option<fx::styles::Camera>,
    /// How the frame's post-processing meters (as render.rs sets its own):
    /// the grade's mode, whether a scene is around the characters, and the
    /// camera for the white balance's region.
    pub grade_mode: fx::GradeMode,
    pub scene_present: bool,
    pub grade_view: Option<fx::grade::View>,
    /// The scene depth that goes with `grade_view` (`PostFx::set_grade_depth`).
    pub grade_depth: Option<&'a wgpu::TextureView>,
}

/// What the `yugo_layers` view keeps: the picture without the character
/// post, one brightness difference per layer, and which is next.
struct YugoState {
    size: (u32, u32),
    base: wgpu::Texture,
    base_view: wgpu::TextureView,
    layers: Vec<wgpu::TextureView>,
    array: wgpu::TextureView,
    step: usize,
}

/// The sun disc's angular radius the ray-traced shadows use (deferred.rs,
/// scene_pbr.rs).
const SUN_RADIUS_DEGREES: f32 = 0.265;
const YUGO_FORMAT: wgpu::TextureFormat = wgpu::TextureFormat::R16Float;
const NOISE_FORMAT: wgpu::TextureFormat = wgpu::TextureFormat::Rg16Float;
const PROBE_FORMAT: wgpu::TextureFormat = wgpu::TextureFormat::Rgba32Float;
const PROBE_IDLE: u8 = 0;
const PROBE_COPIED: u8 = 1;
const PROBE_MAPPING: u8 = 2;
const PROBE_READY: u8 = 3;

/// The noise view's state for one picture size: last frame's brightness and
/// the accumulated change, two textures swapped every frame.
struct NoiseState {
    size: (u32, u32),
    views: [wgpu::TextureView; 2],
    /// Which one the last frame wrote.
    last: usize,
    /// The last frame's is usable (not the first frame).
    valid: bool,
}

/// The full-screen pass of the views (debug_view.wgsl).
pub struct DebugPass {
    pipeline: wgpu::RenderPipeline,
    probe_pipeline: wgpu::RenderPipeline,
    noise_pipeline: wgpu::RenderPipeline,
    linear_pipeline: wgpu::RenderPipeline,
    yugo_store_pipeline: wgpu::RenderPipeline,
    /// Post-processing for the layer and post views (made on first use):
    /// the same shaders as the final picture's, with settings of its own.
    display: Option<fx::PostFx>,
    /// A layer's linear value at the picture's size (the display's input).
    linear: Option<((u32, u32), wgpu::TextureView)>,
    /// A picture from `display` (without the character post, or with one
    /// layer of it).
    stage: Option<((u32, u32), wgpu::Texture, wgpu::TextureView)>,
    yugo: Option<YugoState>,
    blank_array: wgpu::TextureView,
    layout: wgpu::BindGroupLayout,
    uniform: wgpu::Buffer,
    sampler: wgpu::Sampler,
    format: wgpu::TextureFormat,
    /// 1×1, for the inputs a view does not use.
    blank: wgpu::TextureView,
    noise: Vec<NoiseState>,
    /// A copy of the finished picture (the exposure zones read it while
    /// they draw over it).
    finished: Option<((u32, u32), wgpu::Texture, wgpu::TextureView)>,
    probe_target: wgpu::Texture,
    probe_view: wgpu::TextureView,
    probe_buffer: wgpu::Buffer,
    probe_state: std::sync::Arc<std::sync::atomic::AtomicU8>,
    /// The view the copy in `probe_buffer` is of.
    probe_mode: u32,
}

impl DebugPass {
    pub fn new(device: &wgpu::Device, format: wgpu::TextureFormat) -> DebugPass {
        let texture = |binding: u32, filterable: bool| wgpu::BindGroupLayoutEntry {
            binding,
            visibility: wgpu::ShaderStages::FRAGMENT,
            ty: wgpu::BindingType::Texture {
                sample_type: wgpu::TextureSampleType::Float { filterable },
                view_dimension: wgpu::TextureViewDimension::D2,
                multisampled: false,
            },
            count: None,
        };
        let layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("debug view"),
            entries: &[
                texture(0, false),
                texture(1, false),
                texture(2, false),
                wgpu::BindGroupLayoutEntry {
                    binding: 3,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Buffer {
                        ty: wgpu::BufferBindingType::Uniform,
                        has_dynamic_offset: false,
                        min_binding_size: None,
                    },
                    count: None,
                },
                texture(4, false),
                texture(5, true),
                texture(6, false),
                wgpu::BindGroupLayoutEntry {
                    binding: 7,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Sampler(wgpu::SamplerBindingType::Filtering),
                    count: None,
                },
                texture(8, false),
                wgpu::BindGroupLayoutEntry {
                    binding: 9,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Texture {
                        sample_type: wgpu::TextureSampleType::Float { filterable: false },
                        view_dimension: wgpu::TextureViewDimension::D2Array,
                        multisampled: false,
                    },
                    count: None,
                },
            ],
        });
        let module = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("debug view"),
            source: wgpu::ShaderSource::Wgsl(include_str!("debug_view.wgsl").into()),
        });
        let pipeline_layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("debug view"),
            bind_group_layouts: &[Some(&layout)],
            immediate_size: 0,
        });
        let make = |label: &str, entry: &str, format: wgpu::TextureFormat| {
            device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
                label: Some(label),
                layout: Some(&pipeline_layout),
                vertex: wgpu::VertexState {
                    module: &module,
                    entry_point: Some("vs_fullscreen"),
                    compilation_options: Default::default(),
                    buffers: &[],
                },
                primitive: wgpu::PrimitiveState::default(),
                depth_stencil: None,
                multisample: wgpu::MultisampleState::default(),
                fragment: Some(wgpu::FragmentState {
                    module: &module,
                    entry_point: Some(entry),
                    compilation_options: Default::default(),
                    targets: &[Some(wgpu::ColorTargetState { format, blend: None, write_mask: wgpu::ColorWrites::ALL })],
                }),
                multiview_mask: None,
                cache: None,
            })
        };
        let pipeline = make("debug view", "fs_debug", format);
        let probe_pipeline = make("debug view probe", "fs_probe", PROBE_FORMAT);
        let noise_pipeline = make("debug view noise", "fs_noise", NOISE_FORMAT);
        let linear_pipeline = make("debug view linear", "fs_linear", fx::HDR_FORMAT);
        let yugo_store_pipeline = make("debug view yugo", "fs_yugo_store", YUGO_FORMAT);
        let blank_array = Self::layer_array(device, (1, 1)).1;
        let uniform = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("debug view"),
            size: std::mem::size_of::<Params>() as u64,
            usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        let sampler = device.create_sampler(&wgpu::SamplerDescriptor {
            label: Some("debug view"),
            mag_filter: wgpu::FilterMode::Linear,
            min_filter: wgpu::FilterMode::Linear,
            ..Default::default()
        });
        let small = |label: &str, format: wgpu::TextureFormat, usage: wgpu::TextureUsages| {
            device.create_texture(&wgpu::TextureDescriptor {
                label: Some(label),
                size: wgpu::Extent3d { width: 1, height: 1, depth_or_array_layers: 1 },
                mip_level_count: 1,
                sample_count: 1,
                dimension: wgpu::TextureDimension::D2,
                format,
                usage,
                view_formats: &[],
            })
        };
        let blank = small("debug view blank", wgpu::TextureFormat::Rgba8Unorm, wgpu::TextureUsages::TEXTURE_BINDING)
            .create_view(&wgpu::TextureViewDescriptor::default());
        let probe_target = small("debug view probe", PROBE_FORMAT, wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::COPY_SRC);
        let probe_view = probe_target.create_view(&wgpu::TextureViewDescriptor::default());
        let probe_buffer = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("debug view probe"),
            size: 256,
            usage: wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::MAP_READ,
            mapped_at_creation: false,
        });
        DebugPass {
            pipeline,
            probe_pipeline,
            noise_pipeline,
            linear_pipeline,
            yugo_store_pipeline,
            display: None,
            linear: None,
            stage: None,
            yugo: None,
            blank_array,
            layout,
            uniform,
            sampler,
            format,
            blank,
            noise: Vec::new(),
            finished: None,
            probe_target,
            probe_view,
            probe_buffer,
            probe_state: std::sync::Arc::new(std::sync::atomic::AtomicU8::new(PROBE_IDLE)),
            probe_mode: 0,
        }
    }

    fn group(&self, device: &wgpu::Device, inputs: &Inputs, noise: &wgpu::TextureView, finished: &wgpu::TextureView) -> wgpu::BindGroup {
        device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("debug view"),
            layout: &self.layout,
            entries: &[
                wgpu::BindGroupEntry { binding: 0, resource: wgpu::BindingResource::TextureView(inputs.hdr) },
                wgpu::BindGroupEntry { binding: 1, resource: wgpu::BindingResource::TextureView(inputs.part) },
                wgpu::BindGroupEntry { binding: 2, resource: wgpu::BindingResource::TextureView(inputs.distance) },
                wgpu::BindGroupEntry { binding: 3, resource: self.uniform.as_entire_binding() },
                wgpu::BindGroupEntry { binding: 4, resource: wgpu::BindingResource::TextureView(inputs.motion.unwrap_or(&self.blank)) },
                wgpu::BindGroupEntry { binding: 5, resource: wgpu::BindingResource::TextureView(noise) },
                wgpu::BindGroupEntry { binding: 6, resource: wgpu::BindingResource::TextureView(finished) },
                wgpu::BindGroupEntry { binding: 7, resource: wgpu::BindingResource::Sampler(&self.sampler) },
                wgpu::BindGroupEntry { binding: 8, resource: wgpu::BindingResource::TextureView(inputs.sun_history.unwrap_or(&self.blank)) },
                wgpu::BindGroupEntry { binding: 9, resource: wgpu::BindingResource::TextureView(self.yugo.as_ref().map_or(&self.blank_array, |y| &y.array)) },
            ],
        })
    }

    fn fullscreen(encoder: &mut wgpu::CommandEncoder, label: &str, pipeline: &wgpu::RenderPipeline, group: &wgpu::BindGroup, target: &wgpu::TextureView) {
        let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
            label: Some(label),
            color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                view: target,
                depth_slice: None,
                resolve_target: None,
                ops: wgpu::Operations { load: wgpu::LoadOp::Clear(wgpu::Color::BLACK), store: wgpu::StoreOp::Store },
            })],
            depth_stencil_attachment: None,
            timestamp_writes: None,
            occlusion_query_set: None,
            multiview_mask: None,
        });
        pass.set_pipeline(pipeline);
        pass.set_bind_group(0, group, &[]);
        pass.draw(0..3, 0..1);
    }

    /// The numbers under the mouse: last frame's copy read (or asked for),
    /// this frame's drawn and copied. One read is in flight at a time.
    fn probe(&mut self, encoder: &mut wgpu::CommandEncoder, group: &wgpu::BindGroup, mode: u32, pick: bool) {
        use std::sync::atomic::Ordering;
        match self.probe_state.load(Ordering::Acquire) {
            PROBE_READY => {
                if let Ok(view) = self.probe_buffer.slice(..16).get_mapped_range() {
                    let v: [f32; 4] = bytemuck::pod_read_unaligned(&view[..16]);
                    set_probe(Some((self.probe_mode, v)));
                }
                self.probe_buffer.unmap();
                self.probe_state.store(PROBE_IDLE, Ordering::Release);
            }
            PROBE_COPIED => {
                // Last frame's commands are submitted by now.
                self.probe_state.store(PROBE_MAPPING, Ordering::Release);
                let state = self.probe_state.clone();
                self.probe_buffer.slice(..16).map_async(wgpu::MapMode::Read, move |result| {
                    state.store(if result.is_ok() { PROBE_READY } else { PROBE_IDLE }, Ordering::Release);
                });
            }
            _ => {}
        }
        if !pick {
            if probe_value().is_some() {
                set_probe(None);
            }
            return;
        }
        if self.probe_state.load(Ordering::Acquire) != PROBE_IDLE {
            return;
        }
        Self::fullscreen(encoder, "debug view probe", &self.probe_pipeline, group, &self.probe_view);
        encoder.copy_texture_to_buffer(
            wgpu::TexelCopyTextureInfo { texture: &self.probe_target, mip_level: 0, origin: wgpu::Origin3d::ZERO, aspect: wgpu::TextureAspect::All },
            wgpu::TexelCopyBufferInfo {
                buffer: &self.probe_buffer,
                layout: wgpu::TexelCopyBufferLayout { offset: 0, bytes_per_row: Some(256), rows_per_image: Some(1) },
            },
            wgpu::Extent3d { width: 1, height: 1, depth_or_array_layers: 1 },
        );
        self.probe_mode = mode;
        self.probe_state.store(PROBE_COPIED, Ordering::Release);
    }

    fn write_params(&self, queue: &wgpu::Queue, inputs: &Inputs, mode: u32, noise_valid: bool) {
        let (px, py) = inputs.pick.unwrap_or((0, 0));
        let params = Params {
            params: [mode as f32, inputs.exposure, DEPTH_RANGE, if inputs.motion.is_some() { 1.0 } else { 0.0 }],
            pick: [px as f32, py as f32, if noise_valid { 1.0 } else { 0.0 }, 0.0],
            size: [inputs.size.0 as f32, inputs.size.1 as f32, SUN_RADIUS_DEGREES.to_radians().tan(), if inputs.sun_history.is_some() { 1.0 } else { 0.0 }],
        };
        queue.write_buffer(&self.uniform, 0, bytemuck::bytes_of(&params));
    }

    /// The Yugo view's layers: one R16Float layer each, and all as an array.
    fn layer_array(device: &wgpu::Device, size: (u32, u32)) -> (Vec<wgpu::TextureView>, wgpu::TextureView) {
        let texture = device.create_texture(&wgpu::TextureDescriptor {
            label: Some("debug view yugo layers"),
            size: wgpu::Extent3d { width: size.0.max(1), height: size.1.max(1), depth_or_array_layers: YUGO_LAYERS.len() as u32 },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: YUGO_FORMAT,
            usage: wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::TEXTURE_BINDING,
            view_formats: &[],
        });
        let layers = (0..YUGO_LAYERS.len() as u32)
            .map(|layer| {
                texture.create_view(&wgpu::TextureViewDescriptor {
                    dimension: Some(wgpu::TextureViewDimension::D2),
                    base_array_layer: layer,
                    array_layer_count: Some(1),
                    ..Default::default()
                })
            })
            .collect();
        let array = texture.create_view(&wgpu::TextureViewDescriptor { dimension: Some(wgpu::TextureViewDimension::D2Array), ..Default::default() });
        (layers, array)
    }

    /// A picture-sized texture of the output format `display` draws into.
    fn ensure_stage(&mut self, device: &wgpu::Device, size: (u32, u32)) -> (wgpu::Texture, wgpu::TextureView) {
        if self.stage.as_ref().is_none_or(|s| s.0 != size) {
            let texture = device.create_texture(&wgpu::TextureDescriptor {
                label: Some("debug view stage"),
                size: wgpu::Extent3d { width: size.0.max(1), height: size.1.max(1), depth_or_array_layers: 1 },
                mip_level_count: 1,
                sample_count: 1,
                dimension: wgpu::TextureDimension::D2,
                format: self.format,
                usage: wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_SRC,
                view_formats: &[],
            });
            let view = texture.create_view(&wgpu::TextureViewDescriptor::default());
            self.stage = Some((size, texture, view));
        }
        let (_, texture, view) = self.stage.as_ref().expect("just made");
        (texture.clone(), view.clone())
    }

    /// Post-processing of `color` into `output` with `settings` (the
    /// character post only with `style`: it needs the part and distance
    /// targets as the Yugo style wrote them).
    #[allow(clippy::too_many_arguments)]
    fn display(&mut self, device: &wgpu::Device, queue: &wgpu::Queue, encoder: &mut wgpu::CommandEncoder, inputs: &Inputs, color: &wgpu::TextureView, output: &wgpu::TextureView, settings: &fx::Settings, style: bool, mode: fx::GradeMode) {
        let format = self.format;
        let display = self.display.get_or_insert_with(|| fx::PostFx::new(device, format));
        display.set_camera(inputs.camera);
        // The layers: no metering at all (their exposure is in the
        // settings). The post views: metered as the frame's own.
        display.set_grade_mode(mode);
        display.set_scene_present(inputs.scene_present);
        display.set_grade_view(inputs.grade_view.clone());
        display.set_grade_depth(inputs.grade_depth);
        display.encode(
            device,
            queue,
            encoder,
            &fx::Inputs {
                color,
                mask_id: style.then_some(inputs.part),
                depth: style.then_some(inputs.distance),
                ao: None,
                velocity: None,
                width: inputs.size.0,
                height: inputs.size.1,
            },
            output,
            settings,
            None,
        );
    }

    /// A layer view: its linear value, then post-processing's display
    /// transform (the final picture's exposure and tone curve).
    fn encode_linear(&mut self, device: &wgpu::Device, queue: &wgpu::Queue, encoder: &mut wgpu::CommandEncoder, inputs: &Inputs, target: &wgpu::TextureView, mode: u32) {
        if self.linear.as_ref().is_none_or(|l| l.0 != inputs.size) {
            let view = device
                .create_texture(&wgpu::TextureDescriptor {
                    label: Some("debug view linear"),
                    size: wgpu::Extent3d { width: inputs.size.0.max(1), height: inputs.size.1.max(1), depth_or_array_layers: 1 },
                    mip_level_count: 1,
                    sample_count: 1,
                    dimension: wgpu::TextureDimension::D2,
                    format: fx::HDR_FORMAT,
                    usage: wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::TEXTURE_BINDING,
                    view_formats: &[],
                })
                .create_view(&wgpu::TextureViewDescriptor::default());
            self.linear = Some((inputs.size, view));
        }
        let linear = self.linear.as_ref().expect("just made").1.clone();
        self.write_params(queue, inputs, mode, false);
        let blank = self.blank.clone();
        let group = self.group(device, inputs, &blank, &blank);
        Self::fullscreen(encoder, "debug view linear", &self.linear_pipeline, &group, &linear);
        let settings = display_settings(inputs.post, inputs.auto_ev);
        self.display(device, queue, encoder, inputs, &linear, target, &settings, false, fx::GradeMode::Manual);
        self.probe(encoder, &group, mode, inputs.pick.is_some());
    }

    /// The Yugo layers view: this frame one more layer is measured (the
    /// picture with only that layer against the picture with none; the
    /// first step draws the one with none), then all are drawn.
    fn encode_yugo(&mut self, device: &wgpu::Device, queue: &wgpu::Queue, encoder: &mut wgpu::CommandEncoder, inputs: &Inputs, target: &wgpu::TextureView, mode: u32) {
        if self.yugo.as_ref().is_none_or(|y| y.size != inputs.size) {
            let base = device.create_texture(&wgpu::TextureDescriptor {
                label: Some("debug view yugo base"),
                size: wgpu::Extent3d { width: inputs.size.0.max(1), height: inputs.size.1.max(1), depth_or_array_layers: 1 },
                mip_level_count: 1,
                sample_count: 1,
                dimension: wgpu::TextureDimension::D2,
                format: self.format,
                usage: wgpu::TextureUsages::COPY_DST | wgpu::TextureUsages::TEXTURE_BINDING,
                view_formats: &[],
            });
            let base_view = base.create_view(&wgpu::TextureViewDescriptor::default());
            let (layers, array) = Self::layer_array(device, inputs.size);
            self.yugo = Some(YugoState { size: inputs.size, base, base_view, layers, array, step: 0 });
        }
        let (stage, stage_view) = self.ensure_stage(device, inputs.size);
        let (step, base, base_view) = {
            let y = self.yugo.as_ref().expect("just made");
            (y.step, y.base.clone(), y.base_view.clone())
        };
        let keep = step.checked_sub(1);
        let settings = yugo_variant(inputs.post, keep);
        self.display(device, queue, encoder, inputs, inputs.hdr, &stage_view, &settings, true, inputs.grade_mode);
        self.write_params(queue, inputs, mode, false);
        let extent = wgpu::Extent3d { width: inputs.size.0, height: inputs.size.1, depth_or_array_layers: 1 };
        match keep {
            None => encoder.copy_texture_to_texture(
                wgpu::TexelCopyTextureInfo { texture: &stage, mip_level: 0, origin: wgpu::Origin3d::ZERO, aspect: wgpu::TextureAspect::All },
                wgpu::TexelCopyTextureInfo { texture: &base, mip_level: 0, origin: wgpu::Origin3d::ZERO, aspect: wgpu::TextureAspect::All },
                extent,
            ),
            Some(layer) => {
                // (The array is not bound while one of its layers is drawn.)
                let layer_view = self.yugo.as_ref().expect("made above").layers[layer].clone();
                let held = self.yugo.take();
                let group = self.group(device, inputs, &stage_view, &base_view);
                self.yugo = held;
                Self::fullscreen(encoder, "debug view yugo layer", &self.yugo_store_pipeline, &group, &layer_view);
            }
        }
        if let Some(y) = self.yugo.as_mut() {
            y.step = (y.step + 1) % (YUGO_LAYERS.len() + 1);
        }
        let blank = self.blank.clone();
        let group = self.group(device, inputs, &blank, &base_view);
        Self::fullscreen(encoder, "debug view", &self.pipeline, &group, target);
        self.probe(encoder, &group, mode, inputs.pick.is_some());
    }

    /// Draw view `mode` from the scene targets into `target`.
    pub fn encode(&mut self, device: &wgpu::Device, queue: &wgpu::Queue, encoder: &mut wgpu::CommandEncoder, inputs: &Inputs, target: &wgpu::TextureView, mode: u32) {
        if linear(mode) {
            return self.encode_linear(device, queue, encoder, inputs, target, mode);
        }
        if mode == YUGO {
            return self.encode_yugo(device, queue, encoder, inputs, target, mode);
        }
        let blank = self.blank.clone();
        let mut noise_view = blank.clone();
        let mut noise_valid = false;
        if mode == NOISE {
            // This frame's state from last frame's, then the picture from it.
            let at = match self.noise.iter().position(|n| n.size == inputs.size) {
                Some(at) => at,
                None => {
                    if self.noise.len() >= 2 {
                        self.noise.remove(0);
                    }
                    let make = || {
                        device
                            .create_texture(&wgpu::TextureDescriptor {
                                label: Some("debug view noise"),
                                size: wgpu::Extent3d { width: inputs.size.0.max(1), height: inputs.size.1.max(1), depth_or_array_layers: 1 },
                                mip_level_count: 1,
                                sample_count: 1,
                                dimension: wgpu::TextureDimension::D2,
                                format: NOISE_FORMAT,
                                usage: wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::TEXTURE_BINDING,
                                view_formats: &[],
                            })
                            .create_view(&wgpu::TextureViewDescriptor::default())
                    };
                    self.noise.push(NoiseState { size: inputs.size, views: [make(), make()], last: 0, valid: false });
                    self.noise.len() - 1
                }
            };
            let state = &self.noise[at];
            let (before, now) = (state.views[state.last].clone(), state.views[1 - state.last].clone());
            noise_valid = state.valid;
            self.write_params(queue, inputs, mode, noise_valid);
            let group = self.group(device, inputs, &before, &blank);
            Self::fullscreen(encoder, "debug view noise", &self.noise_pipeline, &group, &now);
            let state = &mut self.noise[at];
            state.last = 1 - state.last;
            state.valid = true;
            noise_view = now;
        } else if !self.noise.is_empty() {
            self.noise.clear();
        }
        if mode != NOISE {
            self.write_params(queue, inputs, mode, noise_valid);
        }
        let group = self.group(device, inputs, &noise_view, &blank);
        Self::fullscreen(encoder, "debug view", &self.pipeline, &group, target);
        self.probe(encoder, &group, mode, inputs.pick.is_some());
    }

    /// Draw a view of the finished picture (the exposure zones) over
    /// `target`, which holds that picture (`picture`: its texture).
    pub fn encode_finished(
        &mut self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        encoder: &mut wgpu::CommandEncoder,
        inputs: &Inputs,
        (picture, target): (&wgpu::Texture, &wgpu::TextureView),
        mode: u32,
    ) {
        let size = (picture.width(), picture.height());
        if self.finished.as_ref().is_none_or(|f| f.0 != size) {
            let texture = device.create_texture(&wgpu::TextureDescriptor {
                label: Some("debug view finished"),
                size: wgpu::Extent3d { width: size.0, height: size.1, depth_or_array_layers: 1 },
                mip_level_count: 1,
                sample_count: 1,
                dimension: wgpu::TextureDimension::D2,
                format: self.format,
                usage: wgpu::TextureUsages::COPY_DST | wgpu::TextureUsages::TEXTURE_BINDING,
                view_formats: &[],
            });
            let view = texture.create_view(&wgpu::TextureViewDescriptor::default());
            self.finished = Some((size, texture, view));
        }
        let Some((_, copy, copy_view)) = &self.finished else { return };
        encoder.copy_texture_to_texture(
            wgpu::TexelCopyTextureInfo { texture: picture, mip_level: 0, origin: wgpu::Origin3d::ZERO, aspect: wgpu::TextureAspect::All },
            wgpu::TexelCopyTextureInfo { texture: copy, mip_level: 0, origin: wgpu::Origin3d::ZERO, aspect: wgpu::TextureAspect::All },
            wgpu::Extent3d { width: size.0, height: size.1, depth_or_array_layers: 1 },
        );
        let copy_view = copy_view.clone();
        // The post difference: against the reference picture the frame's
        // own post-processing drew (`reference_target`): the same frame
        // without the character shaders, same metering and grade.
        let mut before = self.blank.clone();
        if mode == POST_DIFF {
            before = self.ensure_stage(device, size).1;
        }
        self.write_params(queue, inputs, mode, false);
        let group = self.group(device, inputs, &before, &copy_view);
        Self::fullscreen(encoder, "debug view", &self.pipeline, &group, target);
        self.probe(encoder, &group, mode, inputs.pick.is_some());
    }

    /// Where the frame's post-processing draws its reference picture for
    /// the post difference (`fx::PostFx::set_reference_output`).
    pub fn reference_target(&mut self, device: &wgpu::Device, size: (u32, u32)) -> wgpu::TextureView {
        self.ensure_stage(device, size).1
    }

    /// No view is drawn this frame: let go of what the views keep.
    pub fn idle(&mut self) {
        self.noise.clear();
        self.finished = None;
        self.display = None;
        self.linear = None;
        self.stage = None;
        self.yugo = None;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn smooth_views_accumulate_and_id_views_do_not() {
        let smooth = (0..VIEWS.len() as u32).filter(|&i| accumulates(i)).count();
        assert_eq!(smooth, 30, "a name in `accumulates` is not a view");
        for id in ["final", "object_id", "material_id", "motion", "history_length", "noise", "overdraw", "shading_cost", "wireframe"] {
            assert!(!accumulates(index(id).unwrap()), "{id}");
        }
        assert!(accumulates(index("direct").unwrap()));
    }

    #[test]
    fn ids_round_trip_and_groups_cover_every_view() {
        for (i, v) in VIEWS.iter().enumerate() {
            assert_eq!(index(v), Some(i as u32));
            assert_eq!(id(i as u32), *v);
        }
        let mut seen: Vec<u32> = GROUPS.iter().flat_map(|g| g.iter().copied()).chain(HIDDEN).collect();
        seen.sort();
        assert_eq!(seen, (0..VIEWS.len() as u32).collect::<Vec<_>>());
        let last = (0..VIEWS.len() as u32).rev().find(|i| !HIDDEN.contains(i)).unwrap();
        assert_eq!(step(0, true), last);
        assert_eq!(step(last, false), 0);
        assert_eq!(index("texel_feedback"), Some(TEXEL_FEEDBACK));
        assert!(include_str!("debug_view_mesh.wgsl").contains(&format!("const DBG_TEXEL_FEEDBACK: u32 = {TEXEL_FEEDBACK}u;")));
        assert_eq!(index("7"), Some(7));
        assert_eq!(index("nope"), None);
        assert_eq!(material_code(None), 0);
        assert_eq!(material_code(Some("hair.png")), 254);
        let wood = crate::texgen::image_name(crate::texgen::Material::Wood, 256, "base");
        assert_eq!(material_label(material_code(Some(&wood)), 3), "wood + mirror");
    }

    #[test]
    fn views_have_names_legends_and_shader_numbers() {
        // No two views share a name; the shader's constants follow VIEWS.
        let mut names: Vec<&str> = VIEWS.to_vec();
        names.sort();
        names.dedup();
        assert_eq!(names.len(), VIEWS.len());
        let mesh = include_str!("debug_view_mesh.wgsl");
        for (id, constant) in [
            ("gi_probes", "DBG_GI_PROBES"),
            ("roughness", "DBG_ROUGHNESS"),
            ("metallic", "DBG_METALLIC"),
            ("specular", "DBG_SPECULAR"),
            ("diffuse", "DBG_DIFFUSE"),
            ("sun_only", "DBG_SUN_ONLY"),
            ("lamps_only", "DBG_LAMPS_ONLY"),
            ("sky_bounce_only", "DBG_SKY_BOUNCE"),
            ("albedo_check", "DBG_ALBEDO_CHECK"),
            ("noise", "DBG_NOISE"),
            ("penumbra", "DBG_PENUMBRA"),
            ("history_length", "DBG_HISTORY_LEN"),
            ("overdraw", "DBG_OVERDRAW"),
            ("shading_cost", "DBG_COST"),
            ("exposure_zones", "DBG_EXPOSURE"),
            ("shadow_layers", "DBG_SHADOW_LAYERS"),
            ("layer_sun_diffuse", "DBG_L_SUN_D"),
            ("layer_emission", "DBG_L_EMIT"),
            ("layer_sum", "DBG_L_SUM"),
            ("beauty", "DBG_BEAUTY"),
            ("rebuild_error", "DBG_REBUILD"),
            ("post_diff", "DBG_POST_DIFF"),
            ("yugo_layers", "DBG_YUGO"),
        ] {
            let i = index(id).unwrap();
            assert!(mesh.contains(&format!("const {constant}: u32 = {i}u;")), "{id} is not {constant} = {i}");
        }
        assert_eq!(index("noise"), Some(NOISE));
        assert_eq!(index("overdraw"), Some(OVERDRAW));
        assert_eq!(index("shading_cost"), Some(SHADING_COST));
        assert_eq!(index("exposure_zones"), Some(EXPOSURE_ZONES));
        assert!(!uses_pass(EXPOSURE_ZONES) && after_post(EXPOSURE_ZONES));
        // The ungraded picture is the final one drawn without the grade:
        // no pass, no shader constant, nothing to pick.
        assert_eq!(index("ungraded"), Some(UNGRADED));
        assert!(!uses_pass(UNGRADED) && !after_post(UNGRADED) && !picks(UNGRADED) && !additive(UNGRADED));
        // So is the raw light (with nothing else after the renderer either).
        assert_eq!(index("raw"), Some(RAW));
        assert!(!uses_pass(RAW) && !after_post(RAW) && !picks(RAW) && !additive(RAW));
        set_grade(Some((3120.0, 2.44)));
        assert_eq!(grade_text(false).as_deref(), Some("light ≈ 3100 K · auto exposure +2.4 EV"));
        set_grade(None);
        assert_eq!(grade_text(true), None);
        // Every view but the pictures that explain themselves has a
        // legend; its ticks are in order and inside the bar.
        for i in 0..VIEWS.len() as u32 {
            let plain = matches!(i, 0 | 1 | 15 | 16 | 23 | 43 | 58) || HIDDEN.contains(&i);
            let Some(l) = legend(i) else {
                assert!(plain, "{} has no legend", VIEWS[i as usize]);
                continue;
            };
            assert!(!l.unit.0.is_empty() && !l.unit.1.is_empty(), "{}", VIEWS[i as usize]);
            assert!(l.scale != Scale::None || !l.swatches.is_empty() || i == 10 || linear(i), "{}", VIEWS[i as usize]);
            assert!(l.ticks.windows(2).all(|w| w[0].0 < w[1].0) && l.ticks.iter().all(|t| (0.0..=1.0).contains(&t.0)));
        }
        assert_eq!(heat(0.0), [0, 0, 127]);
        assert_eq!(heat(1.0), [127, 0, 0]);
    }

    #[test]
    fn probe_words() {
        set_probe(Some((4, [-2.31, 0.0, 0.0, 1.0])));
        assert_eq!(probe_text(4, false).as_deref(), Some("-2.3 EV"));
        assert_eq!(probe_text(28, false), None, "another view's numbers");
        set_probe(Some((28, [0.62, 0.0, 0.0, 1.0])));
        assert_eq!(probe_text(28, false).as_deref(), Some("roughness 0.62"));
        assert_eq!(probe_text(28, true).as_deref(), Some("粗糙度 0.62"));
        set_probe(Some((35, [12.0, 0.0, -1.0, 1.0])));
        assert!(probe_text(35, false).unwrap().contains("too dark"));
        set_probe(Some((13, [3.5, 0.0, 0.0, 0.0])));
        assert_eq!(probe_text(13, false).as_deref(), Some("(no value here)"));
        set_probe(None);
    }
}
