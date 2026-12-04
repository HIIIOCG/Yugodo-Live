//! The shader style's character layer (part ID / mask / distance targets,
//! `fx::yugo_style_post`) and what is in front of a character:
//! - behind an opaque wall, a character leaves nothing in the picture
//!   (equal to the frame without the character), forward and deferred, at
//!   render scales 0.75 / 0.85 / 1.0, also when the wall is drawn after the
//!   character (side view: the T-pose arm's box is nearer than the wall);
//! - behind a translucent panel (`glass_frosted`, what the sheer curtains
//!   are made of), the style's effects are scaled by what the panel lets
//!   through, so the panel's own colour stays;
//! - the crowd (instanced characters) is not in the mask unless
//!   `Gpu::crowd_in_style`: the style's passes do not touch its pixels;
//! - the `part_mask` debug view shows that coverage.
//! Needs the sample model HairSample_Female (skips without it or a GPU).
//! Pictures: `target/out/yugo-mask-*.png`. `YUGO_MASK_BACKEND=dx12` runs it
//! on the window's backend.

use std::path::{Path, PathBuf};

use glam::{Mat4, Vec3};
use yugodo::camera::{Subject, View};
use yugodo::feature::{self, Part};
use yugodo::light::Lighting;
use yugodo::render::{Frame, Gpu, GpuModel};

const SIZE: (u32, u32) = (640, 640);

fn here() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).to_path_buf()
}

fn setup() -> Option<(Gpu, yugodo::model::Model)> {
    if let Some(backend) = std::env::var_os("YUGO_MASK_BACKEND") {
        // SAFETY: set before any thread of this test binary reads it (the
        // tests here run one at a time: see `LOCK`).
        unsafe { std::env::set_var("WGPU_BACKEND", backend) };
    }
    let path = here().join("models/vroid-hairsample-female/HairSample_Female.vrm");
    if !path.is_file() {
        eprintln!("SKIP: models/vroid-hairsample-female/HairSample_Female.vrm is not present");
        return None;
    }
    let gpu = match Gpu::new() {
        Ok(gpu) => gpu,
        Err(error) if !error.starts_with("no usable GPU adapter") => panic!("GPU setup failed: {error}"),
        Err(error) => {
            eprintln!("SKIP: no usable GPU ({error})");
            return None;
        }
    };
    Some((gpu, yugodo::model::load_file(&path).expect("load")))
}

/// One GPU job at a time.
static LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());

fn prop(gpu: &mut Gpu, name: &str, parts: &[&str], pbr: bool) -> GpuModel {
    let parts: Vec<Part> = parts.iter().map(|p| serde_json::from_str(p).unwrap()).collect();
    let refs: Vec<&Part> = parts.iter().collect();
    let model = gpu.upload_scene(&feature::group_model(&feature::group_glb(&refs), name).unwrap()).unwrap();
    if pbr {
        gpu.shade_prop_pbr(&model);
    }
    gpu.place_at(&model, Mat4::IDENTITY);
    model
}

/// The style on character row 0, every effect on (the defaults) or all of
/// its post-processing passes off (the character itself shaded the same).
fn post(deferred: bool, scale: f32, effects: bool) -> fx::Settings {
    let mut post = yugodo::render::plain_fx();
    post.deferred = deferred;
    post.render_scale = scale;
    post.upscale = scale < 1.0;
    let mut shader = fx::shaders::CharacterShader::new(fx::yugo_style_post::ID);
    if !effects {
        for key in ["sep_shadow", "sep_rim", "ao", "scene_blend", "tint", "rim_light", "drop_shadow", "dark_halo", "light_halo"] {
            assert!(shader.set(&format!("yugo_style_post.{key}"), 0.0), "{key}");
        }
    }
    *post.character_mut(0) = shader;
    post
}

struct Shot<'a> {
    subject: Subject,
    view: View,
    light: &'a Lighting,
}

/// The settled picture. Deferred: a frame of another size first (the
/// renderer then makes its targets anew: no history, the jitter sequence
/// from its start, so two runs of the same scene are the same frames),
/// then two rounds of the jitter.
fn render(gpu: &mut Gpu, models: &[&GpuModel], shot: &Shot, post: &fx::Settings) -> Frame {
    if post.deferred {
        gpu.render_scene(models, &shot.subject, &shot.view, shot.light, 64, 64, [30, 30, 30], 1, post).unwrap();
    }
    let frames = if post.deferred { 16 } else { 1 };
    let mut frame = None;
    for _ in 0..frames {
        frame = Some(
            gpu.render_scene(models, &shot.subject, &shot.view, shot.light, SIZE.0, SIZE.1, [30, 30, 30], 4, post)
                .unwrap_or_else(|e| panic!("render failed (deferred {}): {e}", post.deferred)),
        );
    }
    frame.unwrap()
}

fn save(frame: &Frame, name: &str) {
    let out = here().join("target/out");
    std::fs::create_dir_all(&out).unwrap();
    std::fs::write(out.join(format!("yugo-mask-{name}.png")), yugodo::render::encode_png(frame).unwrap()).unwrap();
}

/// Largest channel difference and how many pixels differ by more than
/// `over`, inside `keep(x, y)`.
fn differ(a: &Frame, b: &Frame, over: u8, keep: &dyn Fn(usize, usize) -> bool) -> (u8, usize) {
    let w = a.width as usize;
    let mut worst = 0u8;
    let mut count = 0usize;
    for (i, (p, q)) in a.rgb.chunks_exact(3).zip(b.rgb.chunks_exact(3)).enumerate() {
        if !keep(i % w, i / w) {
            continue;
        }
        let d = p.iter().zip(q).map(|(x, y)| x.abs_diff(*y)).max().unwrap();
        worst = worst.max(d);
        if d > over {
            count += 1;
        }
    }
    (worst, count)
}

/// Sum of the channel differences inside `keep`.
fn difference(a: &Frame, b: &Frame, keep: &dyn Fn(usize, usize) -> bool) -> f64 {
    let w = a.width as usize;
    a.rgb
        .chunks_exact(3)
        .zip(b.rgb.chunks_exact(3))
        .enumerate()
        .filter(|(i, _)| keep(i % w, i / w))
        .map(|(_, (p, q))| p.iter().zip(q).map(|(x, y)| f64::from(x.abs_diff(*y))).sum::<f64>())
        .sum()
}

const FLOOR: &str = r##"{"shape":"box","size":[8,0.1,8],"pos":[0,-0.05,0],"color":"#B0A898"}"##;
const BACK: &str = r##"{"shape":"box","size":[8,4,0.1],"pos":[0,2,-1.6],"color":"#9AA7B8"}"##;
/// In front of the whole character (the camera looks down -z).
const WALL: &str = r##"{"shape":"box","size":[2.4,2.4,0.05],"pos":[0,1.2,0.7],"color":"#C8B090"}"##;
const SHEER: &str = r##"{"shape":"box","size":[2.4,2.4,0.01],"pos":[0,1.2,0.7],"color":"#EEE8DC","material":"glass_frosted","cast_shadow":false}"##;
/// Side view (camera on +x): in front of the body, the near arm through it.
const SIDE_WALL: &str = r##"{"shape":"box","size":[0.05,2.4,2.4],"pos":[0.3,1.2,0],"color":"#C8B090"}"##;

/// A difference counts above this: the forward renderer's pictures are
/// compared exactly; the deferred renderer's (same jitter sequence from
/// the start, see `render`) get a few codes: a handful of pixels moved by
/// 3 when only one character's shading changed.
fn noise(deferred: bool) -> u8 {
    if deferred { 4 } else { 0 }
}

const CASES: [(&str, bool, f32); 4] = [("forward", false, 1.0), ("deferred-100", true, 1.0), ("deferred-085", true, 0.85), ("deferred-075", true, 0.75)];

#[test]
fn a_character_behind_a_wall_leaves_no_trace() {
    let _guard = LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let Some((mut gpu, model)) = setup() else { return };
    let character = gpu.upload(&model).unwrap();
    // No shadow on the floor beside the wall: only the style is tested.
    character.set_shadowless(vec![true; 4096]);
    let room = prop(&mut gpu, "room", &[FLOOR, BACK], false);
    let light = Lighting::from_direction(Vec3::new(0.25, 0.64, 0.73).normalize().to_array()).unwrap();
    let subject = Subject { min: Vec3::new(-1.0, 0.0, -0.5), max: Vec3::new(1.0, 1.8, 0.5), head: None, eyes: None };
    for pbr_wall in [false, true] {
        let wall = prop(&mut gpu, "wall", &[WALL], pbr_wall);
        let side_wall = prop(&mut gpu, "side wall", &[SIDE_WALL], pbr_wall);
        for (name, deferred, scale) in CASES {
            let post = post(deferred, scale, true);
            let tag = format!("{name}{}", if pbr_wall { "-pbr" } else { "" });
            // Front view: fully hidden.
            let shot = Shot { subject, view: View::default(), light: &light };
            let open = render(&mut gpu, &[&room, &character], &shot, &post);
            let empty = render(&mut gpu, &[&room, &wall], &shot, &post);
            let hidden = render(&mut gpu, &[&room, &wall, &character], &shot, &post);
            save(&hidden, &format!("wall-{tag}"));
            let (seen, _) = differ(&open, &empty, 8, &|_, _| true);
            assert!(seen > 60, "{tag}: the character should show without the wall");
            let (worst, count) = differ(&hidden, &empty, noise(deferred), &|_, _| true);
            eprintln!("{tag}: behind the wall: largest difference {worst}, {count} pixels differ by more than {}", noise(deferred));
            if count > 0 {
                let again = render(&mut gpu, &[&room, &wall], &shot, &post);
                let w = SIZE.0 as usize;
                let at: Vec<usize> = changed(&hidden, &empty, 0).iter().enumerate().filter(|(_, c)| **c).map(|(i, _)| i).collect();
                let (x0, x1) = (at.iter().map(|i| i % w).min().unwrap(), at.iter().map(|i| i % w).max().unwrap());
                eprintln!("{tag}: the same frame twice differs by {:?}; differences in x {x0}..{x1}, y {}..{}", differ(&again, &empty, 0, &|_, _| true), at[0] / w, at[at.len() - 1] / w);
            }
            assert_eq!(count, 0, "{tag}: a hidden character changed the picture (largest {worst})");
            // The mask itself (debug view): nothing either.
            gpu.debug_view = yugodo::debug_view::index("part_mask").unwrap();
            let mask_open = render(&mut gpu, &[&room, &character], &shot, &post);
            let mask_empty = render(&mut gpu, &[&room, &wall], &shot, &post);
            let mask_hidden = render(&mut gpu, &[&room, &wall, &character], &shot, &post);
            gpu.debug_view = 0;
            assert!(differ(&mask_open, &mask_empty, 8, &|_, _| true).1 > 5000, "{tag}: the mask view should show the character");
            assert_eq!(differ(&mask_hidden, &mask_empty, noise(deferred), &|_, _| true).1, 0, "{tag}: mask behind the wall");

            // Side view: the wall is drawn after the character (its box is
            // farther than the arm's), the near arm comes through it at
            // shoulder height. Away from the arm (its halo reaches 60 px at
            // this size) the wall is as without the character: below the
            // hips and above the head.
            let side = Shot { subject, view: View { yaw_degrees: 90.0, ..View::default() }, light: &light };
            let empty = render(&mut gpu, &[&room, &side_wall], &side, &post);
            let hidden = render(&mut gpu, &[&room, &side_wall, &character], &side, &post);
            save(&hidden, &format!("side-{tag}"));
            // Where the arm shows: rows of the pixels that differ a lot.
            let w = SIZE.0 as usize;
            let rows: Vec<usize> = hidden
                .rgb
                .chunks_exact(3)
                .zip(empty.rgb.chunks_exact(3))
                .enumerate()
                .filter(|(_, (p, q))| p.iter().zip(*q).any(|(x, y)| x.abs_diff(*y) > 40))
                .map(|(i, _)| i / w)
                .collect();
            assert!(rows.len() > 30, "{tag}: the arm should come through the wall ({} pixels)", rows.len());
            let (top, bottom) = (*rows.iter().min().unwrap(), *rows.iter().max().unwrap());
            assert!(bottom - top < 200, "{tag}: more than the arm shows (rows {top}..{bottom})");
            let away = |_: usize, y: usize| y + 110 < top || y > bottom + 110;
            let (worst, count) = differ(&hidden, &empty, noise(deferred).max(1), &away);
            eprintln!("{tag}: side view, arm rows {top}..{bottom}: away from it largest difference {worst}, {count} pixels over {}", noise(deferred).max(1));
            assert_eq!(count, 0, "{tag}: the hidden body shows on the wall (largest {worst})");
        }
    }
}

#[test]
fn a_translucent_panel_scales_the_style_behind_it() {
    let _guard = LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let Some((mut gpu, model)) = setup() else { return };
    let character = gpu.upload(&model).unwrap();
    character.set_shadowless(vec![true; 4096]);
    let room = prop(&mut gpu, "room", &[FLOOR, BACK], false);
    let light = Lighting::from_direction(Vec3::new(0.25, 0.64, 0.73).normalize().to_array()).unwrap();
    let subject = Subject { min: Vec3::new(-1.0, 0.0, -0.5), max: Vec3::new(1.0, 1.8, 0.5), head: None, eyes: None };
    let shot = Shot { subject, view: View::default(), light: &light };
    for pbr_panel in [true, false] {
        let sheer = prop(&mut gpu, "sheer", &[SHEER], pbr_panel);
        for (name, deferred, scale) in CASES {
            let tag = format!("{name}{}", if pbr_panel { "-pbr" } else { "" });
            // The Blender setup's own maths (scene integration off): there
            // every effect is the mask times a strength, so "how much of
            // the style is left" can be compared with "how much shows
            // through". (In a room, by default, the effects also follow the
            // brightness of what they are over.)
            let mut on = post(deferred, scale, true);
            let mut off = post(deferred, scale, false);
            for p in [&mut on, &mut off] {
                assert!(p.character_mut(0).set("yugo_style_post.scene_mode", 1.0));
            }
            // What the style adds to the open character, and behind the panel.
            let open_on = render(&mut gpu, &[&room, &character], &shot, &on);
            let open_off = render(&mut gpu, &[&room, &character], &shot, &off);
            let sheer_on = render(&mut gpu, &[&room, &sheer, &character], &shot, &on);
            let sheer_off = render(&mut gpu, &[&room, &sheer, &character], &shot, &off);
            // How much of what is behind the panel shows (the character
            // itself, without the style): its contrast against the empty
            // room, with and without the panel.
            let empty = render(&mut gpu, &[&room], &shot, &off);
            let sheer_empty = render(&mut gpu, &[&room, &sheer], &shot, &off);
            save(&sheer_on, &format!("sheer-{tag}-on"));
            save(&sheer_off, &format!("sheer-{tag}-off"));
            let all = |_: usize, _: usize| true;
            let style_open = difference(&open_on, &open_off, &all);
            let style_sheer = difference(&sheer_on, &sheer_off, &all);
            let through = difference(&sheer_off, &sheer_empty, &all) / difference(&open_off, &empty, &all);
            let ratio = style_sheer / style_open;
            eprintln!("{tag}: style open {style_open:.0}, behind the panel {style_sheer:.0} = {:.0} % (the panel lets {:.0} % through)", ratio * 100.0, through * 100.0);
            assert!(style_open > 100_000.0, "{tag}: the style should change the open character ({style_open})");
            assert!((0.05..0.95).contains(&through), "{tag}: the panel should be translucent ({through})");
            // The style behind the panel: about as much as shows through
            // (before the fix: all of it, ratio about 1).
            assert!(ratio < through * 2.0 + 0.05, "{tag}: the style is drawn over the panel ({ratio:.2} of the open character's, {through:.2} shows through)");
            assert!(ratio > through * 0.3, "{tag}: the style is gone behind the panel ({ratio:.2}, {through:.2} shows through)");
        }
    }
}

#[test]
fn the_crowd_is_background_unless_asked() {
    use yugodo::render::crowd::Crowd;
    let _guard = LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let Some((mut gpu, model)) = setup() else { return };
    let light = Lighting::default();
    for (name, deferred, scale) in [CASES[0], CASES[2]] {
        let on = post(deferred, scale, true);
        let off = post(deferred, scale, false);
        let mut touched = [0usize; 2];
        let mut masked = [0usize; 2];
        for (i, in_style) in [false, true].into_iter().enumerate() {
            gpu.crowd_in_style = in_style;
            let mut crowd = Crowd::lineup(&mut gpu, &model, 4).unwrap();
            crowd.update(&gpu, 0.0);
            let models: Vec<&GpuModel> = crowd.models().collect();
            let shot = Shot { subject: crowd.subject, view: View::default(), light: &light };
            let with = render(&mut gpu, &models, &shot, &on);
            let without = render(&mut gpu, &models, &shot, &off);
            save(&with, &format!("crowd-{name}-{}", if in_style { "styled" } else { "plain" }));
            // Drawing the same picture twice can differ by one code in a
            // few pixels (README, "同一張畫面重畫": seen on Direct3D 12).
            let (worst, by_one) = differ(&with, &without, 0, &|_, _| true);
            touched[i] = differ(&with, &without, noise(deferred).max(1), &|_, _| true).1;
            if !in_style {
                eprintln!("{name}: background crowd, style on against off: largest difference {worst}, {by_one} pixels differ at all");
                assert!(by_one <= 16 || deferred, "{name}: {by_one} pixels differ between two drawings");
            }
            // The mask view: grey backdrop without the crowd in the mask.
            gpu.debug_view = yugodo::debug_view::index("part_mask").unwrap();
            let mask = render(&mut gpu, &models, &shot, &on);
            gpu.debug_view = 0;
            masked[i] = mask.rgb.chunks_exact(3).filter(|p| p.iter().max().unwrap() - p.iter().min().unwrap() > 24).count();
        }
        gpu.crowd_in_style = false;
        eprintln!("{name}: pixels the style changes: crowd as background {}, in the style {}; mask pixels {} / {}", touched[0], touched[1], masked[0], masked[1]);
        assert_eq!(touched[0], 0, "{name}: the style's passes touched the background crowd");
        assert_eq!(masked[0], 0, "{name}: the background crowd is in the mask");
        assert!(touched[1] > 2000 && masked[1] > 2000, "{name}: crowd_in_style should bring the style back ({touched:?}, {masked:?})");
    }
}

/// Where two frames differ by more than `over`.
fn changed(a: &Frame, b: &Frame, over: u8) -> Vec<bool> {
    a.rgb.chunks_exact(3).zip(b.rgb.chunks_exact(3)).map(|(p, q)| p.iter().zip(q).any(|(x, y)| x.abs_diff(*y) > over)).collect()
}

/// `set` pixels grown by `radius` (a square: more than a disc).
fn dilate(set: &[bool], w: usize, h: usize, radius: usize) -> Vec<bool> {
    let mut rows = vec![false; set.len()];
    for y in 0..h {
        let mut last: Option<usize> = None;
        for x in 0..w {
            if set[y * w + x] {
                last = Some(x);
            }
            rows[y * w + x] = last.is_some_and(|l| x - l <= radius);
        }
        let mut next: Option<usize> = None;
        for x in (0..w).rev() {
            if set[y * w + x] {
                next = Some(x);
            }
            rows[y * w + x] |= next.is_some_and(|n| n - x <= radius);
        }
    }
    let mut out = vec![false; set.len()];
    for x in 0..w {
        let mut last: Option<usize> = None;
        for y in 0..h {
            if rows[y * w + x] {
                last = Some(y);
            }
            out[y * w + x] = last.is_some_and(|l| y - l <= radius);
        }
        let mut next: Option<usize> = None;
        for y in (0..h).rev() {
            if rows[y * w + x] {
                next = Some(y);
            }
            out[y * w + x] |= next.is_some_and(|n| n - y <= radius);
        }
    }
    out
}

/// Row `row`'s style with every number moved a long way from the default.
fn restyle(post: &fx::Settings, row: usize) -> fx::Settings {
    let mut post = post.clone();
    let shader = post.character_mut(row);
    for (key, value) in [
        ("sep_shadow_strength", 0.1),
        ("sep_rim_strength", 0.1),
        ("ao_strength", 0.05),
        ("tint_strength", 1.0),
        ("rim_light_strength", 1.0),
        ("drop_shadow_strength", 0.3),
        ("dark_halo_strength", 1.0),
        ("light_exposure", 1.0),
        ("light_env", 2.0),
    ] {
        assert!(shader.set(&format!("yugo_style_post.{key}"), value), "{key}");
    }
    assert!(shader.set_color("yugo_style_post.dark_halo_color", [1.0, 0.0, 0.0]));
    assert!(shader.set_color("yugo_style_post.tint_color", [0.0, 1.0, 0.0]));
    post
}

/// How far (pixels at this size) a character's style may reach past its
/// silhouette: the widest halo (160 px at 1080) and its blur's tail.
const REACH: usize = 150;

#[test]
fn a_row_s_style_changes_only_its_own_character() {
    use yugodo::render::crowd::Crowd;
    let _guard = LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let Some((mut gpu, model)) = setup() else { return };
    let light = Lighting::from_direction(Vec3::new(0.25, 0.64, 0.73).normalize().to_array()).unwrap();
    let (w, h) = (SIZE.0 as usize, SIZE.1 as usize);

    // Two rows side by side, far enough apart that each has pixels out of
    // the other's reach.
    let one = gpu.upload(&model).unwrap();
    let two = gpu.upload(&model).unwrap();
    one.set_shadowless(vec![true; 4096]);
    two.set_shadowless(vec![true; 4096]);
    gpu.place(&one, Vec3::new(-0.9, 0.0, 0.3));
    gpu.place(&two, Vec3::new(0.9, 0.0, -0.3));
    let room = prop(
        &mut gpu,
        "room",
        &[
            r##"{"shape":"box","size":[12,0.1,8],"pos":[0,-0.05,0],"color":"#B0A898"}"##,
            r##"{"shape":"box","size":[12,4,0.1],"pos":[0,2,-1.6],"color":"#9AA7B8"}"##,
        ],
        false,
    );
    let subject = Subject { min: Vec3::new(-2.6, 0.0, -0.5), max: Vec3::new(2.6, 1.8, 0.5), head: None, eyes: None };
    let shot = Shot { subject, view: View::default(), light: &light };
    for (name, deferred, scale) in [CASES[0], CASES[2]] {
        // Row 1 with the style, row 2 with its own (effects off).
        let mut base = post(deferred, scale, true);
        *base.character_mut(1) = post(deferred, scale, false).character(0).clone();
        let apply = |gpu: &Gpu, p: &fx::Settings| {
            gpu.set_character(&one, 0, p.character(0), None);
            gpu.set_character(&two, 1, p.character(1), None);
        };
        apply(&gpu, &base);
        let both = render(&mut gpu, &[&room, &one, &two], &shot, &base);
        let only_two = render(&mut gpu, &[&room, &two], &shot, &base);
        let only_one = render(&mut gpu, &[&room, &one], &shot, &base);
        save(&both, &format!("rows-{name}"));
        let near_one = dilate(&changed(&both, &only_two, 6), w, h, REACH);
        let near_two = dilate(&changed(&both, &only_one, 6), w, h, REACH);
        for (row, near) in [(0usize, &near_one), (1, &near_two)] {
            let other = restyle(&base, row);
            apply(&gpu, &other);
            let moved = render(&mut gpu, &[&room, &one, &two], &shot, &other);
            apply(&gpu, &base);
            save(&moved, &format!("rows-{name}-row{}", row + 1));
            let inside = differ(&moved, &both, 2, &|x, y| near[y * w + x]).1;
            let (worst, outside) = differ(&moved, &both, noise(deferred), &|x, y| !near[y * w + x]);
            eprintln!("{name}: restyling row {}: {inside} pixels change near it, {outside} elsewhere (largest {worst})", row + 1);
            assert!(inside > 3000, "{name}: restyling row {} should change it ({inside})", row + 1);
            assert_eq!(outside, 0, "{name}: restyling row {} changed pixels away from it (largest {worst})", row + 1);
        }
    }

    // Row 1 in a room, a crowd outside behind a window with a glass pane
    // and a sheer over its left half: restyling row 1 changes nothing away
    // from row 1 (the crowd's pixels in the window stay as they are).
    gpu.crowd_in_style = false;
    let mut crowd = Crowd::lineup(&mut gpu, &model, 6).unwrap();
    crowd.update(&gpu, 0.0);
    let c = crowd.subject;
    let (cx, cz) = ((c.min.x + c.max.x) * 0.5, c.max.z);
    let window = prop(
        &mut gpu,
        "window wall",
        &[
            r##"{"shape":"box","size":[14,0.1,10],"pos":[0,-0.05,2],"color":"#B0A898"}"##,
            r##"{"shape":"box","size":[14,0.9,0.1],"pos":[0,0.45,0],"color":"#D8D4CC"}"##,
            r##"{"shape":"box","size":[14,1.2,0.1],"pos":[0,2.6,0],"color":"#D8D4CC"}"##,
            r##"{"shape":"box","size":[4,1.1,0.1],"pos":[-5,1.45,0],"color":"#D8D4CC"}"##,
            r##"{"shape":"box","size":[4,1.1,0.1],"pos":[5,1.45,0],"color":"#D8D4CC"}"##,
            r##"{"shape":"box","size":[6,1.1,0.02],"pos":[0,1.45,0],"color":"#DDEEFF","material":"glass_clear","cast_shadow":false}"##,
            r##"{"shape":"box","size":[3,1.1,0.01],"pos":[-1.5,1.45,0.2],"color":"#EEE8DC","material":"glass_frosted","cast_shadow":false}"##,
        ],
        true,
    );
    gpu.place_at(&window, Mat4::from_translation(Vec3::new(cx, 0.0, cz + 1.0)));
    gpu.place(&one, Vec3::new(cx + 1.2, 0.0, cz + 2.5));
    let subject = Subject { min: Vec3::new(cx - 2.6, 0.0, cz + 1.0), max: Vec3::new(cx + 2.6, 2.0, cz + 3.0), head: None, eyes: None };
    let shot = Shot { subject, view: View::default(), light: &light };
    for (name, deferred, scale) in [CASES[0], CASES[2]] {
        let base = post(deferred, scale, true);
        gpu.set_character(&one, 0, base.character(0), None);
        let mut with: Vec<&GpuModel> = vec![&window];
        with.extend(crowd.models());
        let without = render(&mut gpu, &with, &shot, &base);
        let empty = render(&mut gpu, &[&window], &shot, &base);
        with.push(&one);
        let picture = render(&mut gpu, &with, &shot, &base);
        save(&picture, &format!("window-{name}"));
        let crowd_seen = changed(&without, &empty, 12);
        let crowd_pixels = crowd_seen.iter().filter(|c| **c).count();
        assert!(crowd_pixels > 1500, "{name}: the crowd should show in the window ({crowd_pixels} pixels)");
        let near = dilate(&changed(&picture, &without, 6), w, h, REACH);
        let far_crowd = crowd_seen.iter().zip(&near).filter(|(c, n)| **c && !**n).count();
        assert!(far_crowd > 800, "{name}: crowd pixels away from the character ({far_crowd})");
        let other = restyle(&base, 0);
        gpu.set_character(&one, 0, other.character(0), None);
        let moved = render(&mut gpu, &with, &shot, &other);
        save(&moved, &format!("window-{name}-restyled"));
        let inside = differ(&moved, &picture, 2, &|x, y| near[y * w + x]).1;
        let (worst, outside) = differ(&moved, &picture, noise(deferred), &|x, y| !near[y * w + x]);
        eprintln!("{name}: with a crowd behind the window ({crowd_pixels} px, {far_crowd} away from row 1): restyling row 1 changes {inside} pixels near it, {outside} elsewhere (largest {worst})");
        assert!(inside > 2000, "{name}: restyling row 1 should change it ({inside})");
        assert_eq!(outside, 0, "{name}: restyling row 1 changed pixels away from it (largest {worst})");
    }
}
