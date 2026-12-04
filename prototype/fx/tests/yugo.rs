//! GPU checks of the Yugo style. Skipped (with a note) without a GPU.
//! Like `gpu.rs`, all tests share one device and take turns.

use fx::util::Headless;
use fx::styles::Camera;
use fx::{GpuTimer, HDR_FORMAT, Inputs, PostFx, Settings, Tonemap};
use half::f16;
use std::sync::{Mutex, MutexGuard, OnceLock};

const OUTPUT: wgpu::TextureFormat = wgpu::TextureFormat::Rgba8UnormSrgb;

static GPU: OnceLock<Option<Headless>> = OnceLock::new();
static TURN: Mutex<()> = Mutex::new(());

fn gpu() -> Option<(MutexGuard<'static, ()>, &'static Headless)> {
    let turn = TURN.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
    let gpu = GPU.get_or_init(|| match Headless::new() {
        Ok(gpu) => Some(gpu),
        Err(error) => {
            eprintln!("skipping GPU tests: {error}");
            None
        }
    });
    gpu.as_ref().map(|gpu| (turn, gpu))
}

/// Upload raw texel bytes into a sampled texture.
fn upload(gpu: &Headless, format: wgpu::TextureFormat, width: u32, height: u32, bytes: &[u8]) -> wgpu::Texture {
    let texture = gpu.texture(
        "input",
        width,
        height,
        format,
        wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST,
    );
    let bytes_per_texel = bytes.len() as u32 / (width * height);
    gpu.queue.write_texture(
        texture.as_image_copy(),
        bytes,
        wgpu::TexelCopyBufferLayout {
            offset: 0,
            bytes_per_row: Some(width * bytes_per_texel),
            rows_per_image: Some(height),
        },
        wgpu::Extent3d {
            width,
            height,
            depth_or_array_layers: 1,
        },
    );
    texture
}

/// Linear RGBA HDR colour.
fn hdr(gpu: &Headless, width: u32, height: u32, pixel: impl Fn(u32, u32) -> [f32; 4]) -> wgpu::Texture {
    let mut data = Vec::with_capacity((width * height * 8) as usize);
    for y in 0..height {
        for x in 0..width {
            for v in pixel(x, y) {
                data.extend_from_slice(&f16::from_f32(v).to_bits().to_le_bytes());
            }
        }
    }
    upload(gpu, HDR_FORMAT, width, height, &data)
}

fn grey(gpu: &Headless, width: u32, height: u32) -> wgpu::Texture {
    hdr(gpu, width, height, |_, _| [0.5, 0.5, 0.5, 1.0])
}

/// The character's extra inputs.
struct Style {
    mask_id: wgpu::Texture,
    depth: wgpu::Texture,
    ao: wgpu::Texture,
}

/// Per pixel: (part ID colour, mask, depth, AO).
fn style(gpu: &Headless, width: u32, height: u32, pixel: impl Fn(u32, u32) -> ([u8; 3], u8, f32, u8)) -> Style {
    let (mut mask_id, mut depth, mut ao) = (Vec::new(), Vec::new(), Vec::new());
    for y in 0..height {
        for x in 0..width {
            let (id, mask, d, a) = pixel(x, y);
            mask_id.extend_from_slice(&[id[0], id[1], id[2], mask]);
            depth.extend_from_slice(&d.to_le_bytes());
            ao.push(a);
        }
    }
    Style {
        mask_id: upload(gpu, wgpu::TextureFormat::Rgba8Unorm, width, height, &mask_id),
        depth: upload(gpu, wgpu::TextureFormat::R32Float, width, height, &depth),
        ao: upload(gpu, wgpu::TextureFormat::R8Unorm, width, height, &ao),
    }
}

/// A 40 x 40 character square at (44..84, 500..540) on an empty background.
fn square(gpu: &Headless, width: u32, height: u32) -> Style {
    style(gpu, width, height, |x, y| {
        if (44..84).contains(&x) && (500..540).contains(&y) {
            ([200, 50, 50], 255, 2.0, 255)
        } else {
            ([0; 3], 0, 1e4, 255)
        }
    })
}

/// A 400 x 400 character square at (56..456, 300..700); for the wide halos.
fn big_square(gpu: &Headless, width: u32, height: u32) -> Style {
    style(gpu, width, height, |x, y| {
        if (56..456).contains(&x) && (300..700).contains(&y) {
            ([200, 50, 50], 255, 2.0, 255)
        } else {
            ([0; 3], 0, 1e4, 255)
        }
    })
}

/// Two parts, all character: a near one above y = 540, a far one below.
fn two_parts(gpu: &Headless, width: u32, height: u32, ao: u8) -> Style {
    style(gpu, width, height, |_, y| {
        if y < 540 {
            ([50, 30, 50], 255, 1.9, ao)
        } else {
            ([230, 150, 10], 255, 2.0, ao)
        }
    })
}

/// Run once with the given style inputs (`with`: mask_id, depth, ao) and read back.
fn run(gpu: &Headless, color: &wgpu::Texture, style: &Style, with: [bool; 3], settings: &Settings) -> Vec<u8> {
    let (width, height) = (color.width(), color.height());
    let output = gpu.texture(
        "out",
        width,
        height,
        OUTPUT,
        wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::COPY_SRC,
    );
    let mut fx = PostFx::new(&gpu.device, OUTPUT);
    let mut encoder = gpu.device.create_command_encoder(&Default::default());
    let views = [&style.mask_id, &style.depth, &style.ao].map(|t| t.create_view(&Default::default()));
    let color_view = color.create_view(&Default::default());
    let out_view = output.create_view(&Default::default());
    let inputs = Inputs {
        color: &color_view,
        mask_id: with[0].then_some(&views[0]),
        depth: with[1].then_some(&views[1]),
        ao: with[2].then_some(&views[2]),
        velocity: None,
        width,
        height,
    };
    fx.encode(&gpu.device, &gpu.queue, &mut encoder, &inputs, &out_view, settings, None);
    gpu.queue.submit([encoder.finish()]);
    gpu.read_rgba8(&output).unwrap()
}

const ALL: [bool; 3] = [true, true, true];

fn plain() -> Settings {
    let mut settings = Settings {
        tonemap: Tonemap::None,
        ..Settings::default()
    };
    // No automatic exposure or white balance (tests/grade.rs).
    settings.auto_grade_off();
    settings
}

/// The Yugo preset with only the named effects, and no dither.
fn yugo_only(keys: &[&str]) -> Settings {
    let mut s = Settings::yugo_preset();
    s.dither = false;
    for effect in ["sep_shadow", "sep_rim", "ao", "scene_blend", "tint", "rim_light", "drop_shadow", "dark_halo", "light_halo"] {
        s.set(&format!("yugo_style_post.{effect}"), f64::from(u8::from(keys.contains(&effect))));
    }
    s
}

fn red(img: &[u8], width: u32, x: u32, y: u32) -> u8 {
    img[((y * width + x) * 4) as usize]
}

fn alpha(img: &[u8], width: u32, x: u32, y: u32) -> u8 {
    img[((y * width + x) * 4 + 3) as usize]
}

#[test]
fn style_without_a_character_changes_nothing() {
    let Some((_turn, gpu)) = gpu() else { return };
    let (w, h) = (96, 270);
    let color = hdr(gpu, w, h, |x, y| [x as f32 / 96.0, y as f32 / 270.0, 0.3, 1.0]);
    let empty = style(gpu, w, h, |_, _| ([0; 3], 0, 1e4, 255));
    let mut styled = Settings::yugo_preset();
    styled.dither = false;
    assert_eq!(run(gpu, &color, &empty, ALL, &plain()), run(gpu, &color, &empty, ALL, &styled));
}

#[test]
fn every_effect_changes_the_character() {
    let Some((_turn, gpu)) = gpu() else { return };
    // Height 1080, so the preset's pixel values apply unscaled.
    let (w, h) = (512, 1080);
    let color = grey(gpu, w, h);
    // A large square: a near band between two far ones (so ① has an edge
    // below a near part and ② one above it), AO half open.
    let character = style(gpu, w, h, |x, y| {
        if (56..456).contains(&x) && (300..700).contains(&y) {
            if (450..550).contains(&y) { ([230, 150, 10], 255, 1.9, 128) } else { ([50, 30, 50], 255, 2.0, 128) }
        } else {
            ([0; 3], 0, 1e4, 255)
        }
    });
    let off = run(gpu, &color, &character, ALL, &plain());
    for key in [
        "sep_shadow",
        "sep_rim",
        "ao",
        "scene_blend",
        "tint",
        "rim_light",
        "drop_shadow",
        "dark_halo",
        "light_halo",
    ] {
        let on = run(gpu, &color, &character, ALL, &yugo_only(&[key]));
        // No dither, so any difference is the effect (the light halo moves
        // mid-grey by a single 8-bit step at Yugo's strength 0.2).
        let changed = off.iter().zip(&on).filter(|(a, b)| a != b).count();
        assert!(changed > 20, "{key} changed only {changed} values");
    }
}

#[test]
fn drop_shadow_falls_below_the_character() {
    let Some((_turn, gpu)) = gpu() else { return };
    let (w, h) = (128, 1080);
    let out = run(gpu, &grey(gpu, w, h), &square(gpu, w, h), ALL, &yugo_only(&["drop_shadow"]));
    let below = red(&out, w, 64, 543);
    let above = red(&out, w, 64, 496);
    assert_eq!(red(&out, w, 64, 800), 188, "far from the character nothing changes");
    assert!(below < 140, "shadow just below: {below}");
    assert!(above > below + 40, "the shadow is offset downwards: above {above}, below {below}");
    assert_eq!(red(&out, w, 64, 520), 188, "the character itself is untouched");
}

#[test]
fn halos_reach_further_than_the_drop_shadow() {
    let Some((_turn, gpu)) = gpu() else { return };
    let (w, h) = (512, 1080);
    let color = grey(gpu, w, h);
    let character = big_square(gpu, w, h);
    let drop = run(gpu, &color, &character, ALL, &yugo_only(&["drop_shadow"]));
    let dark = run(gpu, &color, &character, ALL, &yugo_only(&["dark_halo"]));
    let light = run(gpu, &color, &character, ALL, &yugo_only(&["light_halo"]));
    // 40 px below the square. Both halos are subtle at Yugo's strengths
    // (ColorDarken applies its factor twice, the light halo is 0.2).
    assert_eq!(red(&drop, w, 256, 740), 188);
    assert!(red(&dark, w, 256, 740) <= 186, "dark halo: {}", red(&dark, w, 256, 740));
    assert!(red(&light, w, 256, 715) >= 189, "light halo: {}", red(&light, w, 256, 715));
}

#[test]
fn rim_light_brightens_the_inside_of_the_outline() {
    let Some((_turn, gpu)) = gpu() else { return };
    let (w, h) = (128, 1080);
    let out = run(gpu, &grey(gpu, w, h), &square(gpu, w, h), ALL, &yugo_only(&["rim_light"]));
    // The offset (0.7, -3) samples above, so the band is along the top edge.
    assert!(red(&out, w, 64, 501) > 195, "top edge: {}", red(&out, w, 64, 501));
    assert_eq!(red(&out, w, 64, 470), 188, "outside");
}

#[test]
fn separated_shadow_and_rim_follow_depth() {
    let Some((_turn, gpu)) = gpu() else { return };
    let (w, h) = (64, 1080);
    let color = grey(gpu, w, h);
    let parts = two_parts(gpu, w, h, 255);
    let off = run(gpu, &color, &parts, ALL, &plain());
    let shadow = run(gpu, &color, &parts, ALL, &yugo_only(&["sep_shadow"]));
    let at = |img: &[u8], y| red(img, w, 32, y);
    assert!(at(&shadow, 544) + 30 < at(&off, 544), "contact shadow below the edge: {} vs {}", at(&shadow, 544), at(&off, 544));
    assert_eq!(at(&shadow, 530), at(&off, 530), "the near part is not shadowed");
    assert_eq!(at(&shadow, 600), at(&off, 600), "away from the edge nothing changes");
    // The rim lights the top edge of a near part below a far one (the
    // offset samples upwards): swap the depths.
    let swapped = style(gpu, w, h, |_, y| if y < 540 { ([50, 30, 50], 255, 2.0, 255) } else { ([230, 150, 10], 255, 1.9, 255) });
    let rim = run(gpu, &color, &swapped, ALL, &yugo_only(&["sep_rim"]));
    assert!(at(&rim, 542) > at(&off, 542) + 20, "rim on the near part: {} vs {}", at(&rim, 542), at(&off, 542));
    assert_eq!(at(&rim, 535), at(&off, 535), "no rim on the far part");
    assert_eq!(at(&rim, 600), at(&off, 600), "no rim away from the edge");
}

#[test]
fn missing_inputs_skip_their_effects() {
    let Some((_turn, gpu)) = gpu() else { return };
    let (w, h) = (64, 1080);
    let color = grey(gpu, w, h);
    let parts = two_parts(gpu, w, h, 0);
    let depth_effects = yugo_only(&["sep_shadow", "sep_rim", "ao"]);
    let off = run(gpu, &color, &parts, ALL, &plain());
    assert_eq!(run(gpu, &color, &parts, [true, false, false], &depth_effects), off, "no depth, no AO: ① ② ③ skipped");
    let with_ao = run(gpu, &color, &parts, [true, false, true], &depth_effects);
    assert!(red(&with_ao, w, 32, 800) < red(&off, w, 32, 800), "AO 0 darkens");

    let view = parts.mask_id.create_view(&Default::default());
    let color_view = color.create_view(&Default::default());
    let mut inputs = Inputs {
        color: &color_view,
        mask_id: Some(&view),
        depth: None,
        ao: None,
        velocity: None,
        width: w,
        height: h,
    };
    let preset = Settings::yugo_preset();
    assert_eq!(PostFx::unavailable(&preset, &inputs), ["yugo_style_post.sep_shadow", "yugo_style_post.sep_rim", "yugo_style_post.ao"]);
    inputs.mask_id = None;
    assert_eq!(PostFx::unavailable(&preset, &inputs), ["yugo_style_post"]);
    assert!(PostFx::unavailable(&Settings::default(), &inputs).is_empty());
}

#[test]
fn outer_alpha_shows_the_shadow_on_a_transparent_background() {
    let Some((_turn, gpu)) = gpu() else { return };
    let (w, h) = (128, 1080);
    let inside = |x: u32, y: u32| (44..84).contains(&x) && (500..540).contains(&y);
    let color = hdr(gpu, w, h, |x, y| [0.5, 0.5, 0.5, if inside(x, y) { 1.0 } else { 0.0 }]);
    let character = square(gpu, w, h);
    let rgb_only = run(gpu, &color, &character, ALL, &yugo_only(&["drop_shadow"]));
    assert_eq!(alpha(&rgb_only, w, 64, 543), 0, "like Yugo, alpha is left alone");
    let mut settings = yugo_only(&["drop_shadow"]);
    settings.set("yugo_style_post.outer_alpha", 1.0);
    let with_alpha = run(gpu, &color, &character, ALL, &settings);
    assert!(alpha(&with_alpha, w, 64, 543) > 100, "{}", alpha(&with_alpha, w, 64, 543));
    assert_eq!(alpha(&with_alpha, w, 64, 800), 0);
}

#[test]
fn offsets_and_blurs_scale_with_resolution() {
    let Some((_turn, gpu)) = gpu() else { return };
    // The same layout at 1080 and 2160 rows: the shadow profile matches.
    let profile = |h: u32| {
        let s = h / 1080;
        let w = 128 * s;
        let color = grey(gpu, w, h);
        let character = style(gpu, w, h, |x, y| {
            if (44 * s..84 * s).contains(&x) && (500 * s..540 * s).contains(&y) {
                ([200, 50, 50], 255, 2.0, 255)
            } else {
                ([0; 3], 0, 1e4, 255)
            }
        });
        let out = run(gpu, &color, &character, ALL, &yugo_only(&["drop_shadow"]));
        [541, 543, 546, 550].map(|y| red(&out, w, 64 * s, y * s))
    };
    let (a, b) = (profile(1080), profile(2160));
    for (x, y) in a.iter().zip(&b) {
        assert!(x.abs_diff(*y) <= 12, "1080p {a:?} vs 4K {b:?}");
    }
}

#[test]
fn dither_moves_values_by_at_most_one_step() {
    let Some((_turn, gpu)) = gpu() else { return };
    let (w, h) = (64, 64);
    let color = hdr(gpu, w, h, |x, _| [x as f32 / 64.0, x as f32 / 64.0, x as f32 / 64.0, 1.0]);
    let empty = style(gpu, w, h, |_, _| ([0; 3], 0, 1e4, 255));
    let clean = run(gpu, &color, &empty, ALL, &plain());
    let dithered = run(gpu, &color, &empty, ALL, &Settings { dither: true, ..plain() });
    let mut changed = 0;
    for (a, b) in clean.iter().zip(&dithered) {
        assert!(a.abs_diff(*b) <= 1);
        changed += usize::from(a != b);
    }
    assert!(changed > 100, "dither changed only {changed} values");
}

#[test]
fn style_timer_scopes() {
    let Some((_turn, gpu)) = gpu() else { return };
    let (w, h) = (64, 270);
    let color = grey(gpu, w, h);
    let character = style(gpu, w, h, |x, _| if x > 20 { ([200, 50, 50], 255, 2.0, 200) } else { ([0; 3], 0, 1e4, 255) });
    let views = [&character.mask_id, &character.depth, &character.ao].map(|t| t.create_view(&Default::default()));
    let color_view = color.create_view(&Default::default());
    let output = gpu.texture("out", w, h, OUTPUT, wgpu::TextureUsages::RENDER_ATTACHMENT);
    let out_view = output.create_view(&Default::default());
    let inputs = Inputs {
        color: &color_view,
        mask_id: Some(&views[0]),
        depth: Some(&views[1]),
        ao: Some(&views[2]),
        velocity: None,
        width: w,
        height: h,
    };
    let mut fx = PostFx::new(&gpu.device, OUTPUT);
    let mut timer = GpuTimer::new(&gpu.device, &gpu.queue, 16);
    let mut encoder = gpu.device.create_command_encoder(&Default::default());
    // Without the lamps' glow (on by default; it adds the bloom scopes).
    let settings = Settings { glow: false, ..Settings::yugo_preset() };
    fx.encode(&gpu.device, &gpu.queue, &mut encoder, &inputs, &out_view, &settings, Some(&mut timer));
    timer.resolve(&mut encoder);
    gpu.queue.submit([encoder.finish()]);
    timer.after_submit();
    gpu.wait().unwrap();
    timer.collect();
    let names: Vec<&str> = timer.latest().iter().map(|t| t.name).collect();
    assert_eq!(names, ["yugo parts", "yugo base", "yugo env", "yugo masks", "yugo final", "composite"]);
}

/// Like `run`, but with a camera set on the post chain (for screen-space AO).
fn run_with_camera(gpu: &Headless, color: &wgpu::Texture, style: &Style, with: [bool; 3], settings: &Settings) -> Vec<u8> {
    let (width, height) = (color.width(), color.height());
    let output = gpu.texture(
        "out",
        width,
        height,
        OUTPUT,
        wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::COPY_SRC,
    );
    let mut fx = PostFx::new(&gpu.device, OUTPUT);
    fx.set_camera(Some(Camera::from_fov_y(0.6, width as f32 / height as f32)));
    let mut encoder = gpu.device.create_command_encoder(&Default::default());
    let views = [&style.mask_id, &style.depth, &style.ao].map(|t| t.create_view(&Default::default()));
    let color_view = color.create_view(&Default::default());
    let out_view = output.create_view(&Default::default());
    let inputs = Inputs {
        color: &color_view,
        mask_id: with[0].then_some(&views[0]),
        depth: with[1].then_some(&views[1]),
        ao: with[2].then_some(&views[2]),
        velocity: None,
        width,
        height,
    };
    assert!(fx.missing_inputs(settings, &inputs).is_empty());
    fx.encode(&gpu.device, &gpu.queue, &mut encoder, &inputs, &out_view, settings, None);
    gpu.queue.submit([encoder.finish()]);
    gpu.read_rgba8(&output).unwrap()
}

#[test]
fn screen_space_ao_darkens_the_inside_corner() {
    let Some((_turn, gpu)) = gpu() else { return };
    let (w, h) = (256, 256);
    let color = grey(gpu, w, h);
    // All character: a step 10 cm towards the camera on the left half.
    let step = style(gpu, w, h, |x, _| if x < 128 { ([50, 30, 50], 255, 1.9, 255) } else { ([50, 30, 50], 255, 2.0, 255) });
    let settings = yugo_only(&["ao"]);
    let off = run_with_camera(gpu, &color, &step, [true, true, false], &yugo_only(&[]));
    let on = run_with_camera(gpu, &color, &step, [true, true, false], &settings);
    // The far side right next to the step is occluded; far from it is open.
    assert!(red(&on, w, 132, 128) < red(&off, w, 132, 128), "{} vs {}", red(&on, w, 132, 128), red(&off, w, 132, 128));
    assert!(red(&on, w, 250, 128).abs_diff(red(&off, w, 250, 128)) <= 1);
    // Flat open ground stays unchanged.
    assert!(red(&on, w, 10, 128).abs_diff(red(&off, w, 10, 128)) <= 1);
}

#[test]
fn a_character_without_a_shader_is_left_alone() {
    let Some((_turn, gpu)) = gpu() else { return };
    let (w, h) = (128, 1080);
    let color = grey(gpu, w, h);
    let character = square(gpu, w, h);
    let mut settings = Settings::yugo_preset();
    settings.dither = false;
    settings.default_character.choose(None);
    let off = run(gpu, &color, &character, ALL, &settings);
    settings.default_character.choose(Some("yugo_style_post"));
    let on = run(gpu, &color, &character, ALL, &settings);
    let plain_style = run(gpu, &color, &character, ALL, &Settings { dither: false, ..plain() });
    assert_eq!(off, plain_style);
    assert_ne!(on, off);
}

/// Two 40 x 40 characters side by side: slot 0 at x 4..44, slot 1 at
/// x 84..124, both at y 500..540 (slot code in the part colour's blue).
fn two_characters(gpu: &Headless, width: u32, height: u32) -> Style {
    let code = |slot: usize| (fx::shaders::slot_code(slot) * 255.0).round() as u8;
    style(gpu, width, height, |x, y| {
        let row = (500..540).contains(&y);
        if row && (4..44).contains(&x) {
            ([200, 50, code(0)], 255, 2.0, 255)
        } else if row && (84..124).contains(&x) {
            ([50, 200, code(1)], 255, 2.0, 255)
        } else {
            ([0; 3], 0, 1e4, 255)
        }
    })
}

#[test]
fn each_character_gets_its_own_shader() {
    let Some((_turn, gpu)) = gpu() else { return };
    let (w, h) = (128, 1080);
    let color = grey(gpu, w, h);
    let pair = two_characters(gpu, w, h);
    let plain_picture = run(gpu, &color, &pair, ALL, &yugo_only(&[]));
    // Slot 0: drop shadow only; slot 1: no shader.
    let mut settings = yugo_only(&["drop_shadow"]);
    settings.character_mut(1).choose(None);
    let mixed = run(gpu, &color, &pair, ALL, &settings);
    // Below the left character: shadow. Below the right one: unchanged.
    assert!(red(&mixed, w, 24, 543) + 10 < red(&plain_picture, w, 24, 543), "left shadow");
    assert_eq!(red(&mixed, w, 104, 543), red(&plain_picture, w, 104, 543), "right untouched");
    // Swapped: slot 1 has it, slot 0 does not.
    let mut swapped = yugo_only(&[]);
    swapped.default_character.choose(None);
    *swapped.character_mut(1) = yugo_only(&["drop_shadow"]).default_character.clone();
    let swapped_picture = run(gpu, &color, &pair, ALL, &swapped);
    assert_eq!(red(&swapped_picture, w, 24, 543), red(&plain_picture, w, 24, 543), "left untouched");
    assert!(red(&swapped_picture, w, 104, 543) + 10 < red(&plain_picture, w, 104, 543), "right shadow");
    // Same shader, different values: a stronger shadow on slot 1.
    let mut two = yugo_only(&["drop_shadow"]);
    two.character_mut(0).set("yugo_style_post.drop_shadow_strength", 0.3);
    let both = run(gpu, &color, &pair, ALL, &two);
    assert!(red(&both, w, 104, 543) + 5 < red(&both, w, 24, 543), "{} vs {}", red(&both, w, 104, 543), red(&both, w, 24, 543));
}

#[test]
fn everyone_alike_matches_the_single_run() {
    let Some((_turn, gpu)) = gpu() else { return };
    let (w, h) = (128, 1080);
    let color = grey(gpu, w, h);
    let pair = two_characters(gpu, w, h);
    let shared = yugo_only(&["drop_shadow", "rim_light", "dark_halo"]);
    let single = run(gpu, &color, &pair, ALL, &shared);
    // Each character listed with the same values: still one group.
    let mut listed = shared.clone();
    listed.character_mut(1);
    assert_eq!(listed.shader_groups().len(), 1);
    assert_eq!(run(gpu, &color, &pair, ALL, &listed), single);
}

/// Something translucent in front of a character scales the whole mask
/// texel (ID premultiplied, as yugodo writes it): one part half behind a
/// 50 % panel. The panel's edge across the part is not a part boundary (no
/// separated shadow or rim along it), and the occlusion darkens the
/// covered half about half as much.
#[test]
fn a_half_covered_mask_scales_the_style() {
    let Some((_turn, gpu)) = gpu() else { return };
    let (w, h) = (64, 1080);
    let color = grey(gpu, w, h);
    // One part, the same distance everywhere; below y = 540 behind the panel.
    let covered = style(gpu, w, h, |_, y| if y < 540 { ([230, 150, 10], 255, 2.0, 255) } else { ([115, 75, 5], 128, 2.0, 255) });
    let off = run(gpu, &color, &covered, ALL, &plain());
    let at = |img: &[u8], y| i32::from(red(img, w, 32, y));
    for effect in ["sep_shadow", "sep_rim"] {
        let img = run(gpu, &color, &covered, ALL, &yugo_only(&[effect]));
        for y in 520..560 {
            assert!((at(&img, y) - at(&off, y)).abs() <= 1, "{effect}: a line at the panel's edge (y {y}: {} vs {})", at(&img, y), at(&off, y));
        }
    }
    // ③ with the occlusion input at 0 everywhere: its factor is the mask.
    let closed = style(gpu, w, h, |_, y| if y < 540 { ([230, 150, 10], 255, 2.0, 0) } else { ([115, 75, 5], 128, 2.0, 0) });
    let ao = run(gpu, &color, &closed, ALL, &yugo_only(&["ao"]));
    let (open, behind) = (at(&ao, 300) - at(&off, 300), at(&ao, 800) - at(&off, 800));
    assert!(open <= -10, "the occlusion should darken the open half ({open})");
    assert!(behind < 0 && behind * 10 <= open * 3 && behind * 10 >= open * 7, "behind the panel about half: {behind} vs {open}");
}

// ---- Scene integration (yugo_style_post.rs `SceneMode`) -----------------

/// [`run`], with the renderer saying a room is there or not.
fn run_in(gpu: &Headless, color: &wgpu::Texture, style: &Style, settings: &Settings, room: bool) -> Vec<u8> {
    let (width, height) = (color.width(), color.height());
    let output = gpu.texture("out", width, height, OUTPUT, wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::COPY_SRC);
    let mut fx = PostFx::new(&gpu.device, OUTPUT);
    fx.set_scene_present(room);
    let mut encoder = gpu.device.create_command_encoder(&Default::default());
    let views = [&style.mask_id, &style.depth, &style.ao].map(|t| t.create_view(&Default::default()));
    let color_view = color.create_view(&Default::default());
    let out_view = output.create_view(&Default::default());
    let inputs = Inputs { color: &color_view, mask_id: Some(&views[0]), depth: Some(&views[1]), ao: Some(&views[2]), velocity: None, width, height };
    fx.encode(&gpu.device, &gpu.queue, &mut encoder, &inputs, &out_view, settings, None);
    gpu.queue.submit([encoder.finish()]);
    gpu.read_rgba8(&output).unwrap()
}

/// `yugo_only`, with the scene mode set (0 automatic, 1 off, 2 on).
fn scene(keys: &[&str], mode: f64) -> Settings {
    let mut s = yugo_only(keys);
    // In a room the bloom reads the picture before the style, whatever the
    // mode: left out here, the tests are about the style's own passes.
    s.bloom = false;
    s.glow = false;
    assert!(s.set("yugo_style_post.scene_mode", mode));
    s
}

fn rgb_at(img: &[u8], width: u32, x: u32, y: u32) -> [i32; 3] {
    let i = ((y * width + x) * 4) as usize;
    [i32::from(img[i]), i32::from(img[i + 1]), i32::from(img[i + 2])]
}

const EFFECTS: [&str; 9] = ["sep_shadow", "sep_rim", "ao", "scene_blend", "tint", "rim_light", "drop_shadow", "dark_halo", "light_halo"];

/// Without a room (the Blender setup, every picture so far) nothing moves:
/// automatic = off to the bit; a room, or the mode on, changes the picture.
#[test]
fn scene_integration_is_off_without_a_room() {
    let Some((_turn, gpu)) = gpu() else { return };
    let (w, h) = (512, 1080);
    let color = grey(gpu, w, h);
    let character = big_square(gpu, w, h);
    let auto = run_in(gpu, &color, &character, &scene(&EFFECTS, 0.0), false);
    assert!(auto == run(gpu, &color, &character, ALL, &scene(&EFFECTS, 1.0)), "the default is the picture as before");
    assert!(auto == run_in(gpu, &color, &character, &scene(&EFFECTS, 1.0), false), "automatic without a room = off");
    assert!(auto == run_in(gpu, &color, &character, &scene(&EFFECTS, 1.0), true), "off stays off in a room");
    let room = run_in(gpu, &color, &character, &scene(&EFFECTS, 0.0), true);
    assert!(auto != room, "automatic in a room = on");
    assert!(room == run_in(gpu, &color, &character, &scene(&EFFECTS, 2.0), false), "on without a room is the same picture");
    // Nothing of it without a character either.
    let empty = style(gpu, w, h, |_, _| ([0; 3], 0, 1e4, 255));
    assert!(run_in(gpu, &color, &empty, &scene(&EFFECTS, 2.0), true) == run(gpu, &color, &empty, ALL, &scene(&[], 1.0)), "nothing without a character");
}

/// ⑦ ⑧ in a room: the floor around the character keeps most of its light
/// and is shaded towards the room's colour, where the Blender setup
/// multiplies it towards black.
#[test]
fn scene_integration_does_not_blacken_the_background() {
    let Some((_turn, gpu)) = gpu() else { return };
    let (w, h) = (512, 1080);
    // A warm room.
    let color = hdr(gpu, w, h, |_, _| [0.6, 0.45, 0.3, 1.0]);
    let character = big_square(gpu, w, h);
    let off = run(gpu, &color, &character, ALL, &plain());
    let keys = ["drop_shadow", "dark_halo"];
    let blender = run_in(gpu, &color, &character, &scene(&keys, 1.0), true);
    let room = run_in(gpu, &color, &character, &scene(&keys, 2.0), true);
    // Just below the square (the offsets point down).
    let (x, y) = (256, 703);
    let (o, b, r) = (rgb_at(&off, w, x, y), rgb_at(&blender, w, x, y), rgb_at(&room, w, x, y));
    eprintln!("below the character: plain {o:?}, Blender setup {b:?}, scene integration {r:?}");
    assert!(b[0] * 100 < o[0] * 65, "the Blender setup's drop shadow and halo are dark here: {b:?} of {o:?}");
    assert!(r[0] * 100 >= o[0] * 65 && r[0] * 100 < o[0] * 92, "in a room a visible shade, not black: {r:?} of {o:?}");
    // Still the room's colour (red over green over blue as before, not grey;
    // the dark tone of a warm room is a little warmer).
    assert!(r[0] > r[1] && r[1] > r[2] && (r[0] - r[2]) * 100 >= (o[0] - o[2]) * 90, "the shade keeps the room's hue: {r:?} of {o:?}");
    // The darkest pixel anywhere outside the square keeps three fifths.
    let mut least = 255;
    for yy in 0..h {
        for xx in 0..w {
            if !((56..456).contains(&xx) && (300..700).contains(&yy)) {
                least = least.min(rgb_at(&room, w, xx, yy)[0]);
            }
        }
    }
    assert!(least * 100 >= o[0] * 60, "no pixel of the background below 60 %: {least} of {}", o[0]);
}

/// The blends are worked out on the exposed picture: a dark scene shown
/// two stops up gets the same effect as the bright scene, whatever
/// its brightness.
#[test]
fn scene_integration_follows_the_exposure() {
    let Some((_turn, gpu)) = gpu() else { return };
    let (w, h) = (512, 1080);
    let character = big_square(gpu, w, h);
    let keys = ["tint", "rim_light", "light_halo", "drop_shadow", "dark_halo", "scene_blend"];
    let bright = hdr(gpu, w, h, |_, _| [0.4, 0.36, 0.32, 1.0]);
    let dark = hdr(gpu, w, h, |_, _| [0.1, 0.09, 0.08, 1.0]);
    let at_ev0 = run_in(gpu, &bright, &character, &scene(&keys, 2.0), true);
    let mut up = scene(&keys, 2.0);
    up.exposure_ev = 2.0;
    let at_ev2 = run_in(gpu, &dark, &character, &up, true);
    let worst = at_ev0.iter().zip(&at_ev2).map(|(a, b)| a.abs_diff(*b)).max().unwrap();
    assert!(worst <= 2, "the same picture two stops apart (largest difference {worst})");
    // The Blender setup on the same pair differs (its blends see 0.1, not 0.4).
    let b0 = run_in(gpu, &bright, &character, &scene(&keys, 1.0), true);
    let mut up_off = scene(&keys, 1.0);
    up_off.exposure_ev = 2.0;
    let b2 = run_in(gpu, &dark, &character, &up_off, true);
    assert!(b0.iter().zip(&b2).map(|(a, b)| a.abs_diff(*b)).max().unwrap() > 4, "the Blender setup depends on the scene's brightness");
}

/// ③ in a room: a coloured character under full occlusion gets darker but
/// keeps its saturation (the Blender setup's curve greys it), and the lit
/// side is left alone.
#[test]
fn scene_integration_ao_keeps_the_colour() {
    let Some((_turn, gpu)) = gpu() else { return };
    let (w, h) = (512, 1080);
    // Left half in shade (dim), right half lit (bright), same hue.
    let color = hdr(gpu, w, h, |x, _| if x < 256 { [0.30, 0.15, 0.10, 1.0] } else { [0.90, 0.45, 0.30, 1.0] });
    let occluded = style(gpu, w, h, |x, y| if (56..456).contains(&x) && (300..700).contains(&y) { ([200, 50, 50], 255, 2.0, 0) } else { ([0; 3], 0, 1e4, 255) });
    let off = run(gpu, &color, &occluded, ALL, &plain());
    let blender = run_in(gpu, &color, &occluded, &scene(&["ao"], 1.0), true);
    let room = run_in(gpu, &color, &occluded, &scene(&["ao"], 2.0), true);
    let saturation = |c: [i32; 3]| {
        let lin = c.map(|v| (v as f32 / 255.0).powf(2.2));
        let (hi, lo) = (lin[0].max(lin[1]).max(lin[2]), lin[0].min(lin[1]).min(lin[2]));
        (hi - lo) / hi.max(1e-4)
    };
    let (o, b, r) = (rgb_at(&off, w, 150, 500), rgb_at(&blender, w, 150, 500), rgb_at(&room, w, 150, 500));
    eprintln!("occluded shade side: plain {o:?} (saturation {:.2}), Blender setup {b:?} ({:.2}), scene integration {r:?} ({:.2})", saturation(o), saturation(b), saturation(r));
    assert!(r[0] < o[0] - 8, "the occluded shade side gets darker: {r:?} from {o:?}");
    assert!(saturation(r) >= saturation(o) - 0.01, "and keeps its saturation: {:.2} from {:.2}", saturation(r), saturation(o));
    assert!(saturation(r) > saturation(b) + 0.02, "more than the Blender setup's curve leaves: {:.2} against {:.2}", saturation(r), saturation(b));
    // The lit side: untouched in a room, darkened by the Blender setup.
    let (o, b, r) = (rgb_at(&off, w, 360, 500), rgb_at(&blender, w, 360, 500), rgb_at(&room, w, 360, 500));
    assert!((r[0] - o[0]).abs() <= 2, "the lit side keeps its light: {r:?} from {o:?}");
    assert!(b[0] < o[0] - 8, "the Blender setup darkens it too: {b:?} from {o:?}");
}

/// ④ in a room: a light wrap. The middle of the character is not touched
/// (the Blender setup multiplies all of it by the blurred scene); a bright
/// background lights the character's edge.
#[test]
fn scene_integration_blend_is_a_light_wrap() {
    let Some((_turn, gpu)) = gpu() else { return };
    let (w, h) = (512, 1080);
    // A mid-grey character on a bright warm background.
    let color = hdr(gpu, w, h, |x, y| if (56..456).contains(&x) && (300..700).contains(&y) { [0.3, 0.3, 0.3, 1.0] } else { [0.9, 0.7, 0.4, 1.0] });
    let character = big_square(gpu, w, h);
    let off = run(gpu, &color, &character, ALL, &plain());
    let blender = run_in(gpu, &color, &character, &scene(&["scene_blend"], 1.0), true);
    let room = run_in(gpu, &color, &character, &scene(&["scene_blend"], 2.0), true);
    let middle = (256, 500);
    assert_eq!(rgb_at(&room, w, middle.0, middle.1), rgb_at(&off, w, middle.0, middle.1), "the middle of the character is as it was");
    assert_ne!(rgb_at(&blender, w, middle.0, middle.1), rgb_at(&off, w, middle.0, middle.1), "the Blender setup changes all of it");
    // One pixel inside the left edge: brighter, warmer (more red than blue added).
    let (o, r) = (rgb_at(&off, w, 56, 500), rgb_at(&room, w, 56, 500));
    eprintln!("edge pixel: plain {o:?}, light wrap {r:?}");
    assert!(r[0] > o[0] + 4 && r[0] - o[0] > r[2] - o[2], "the background's light on the edge: {r:?} from {o:?}");
    // Ten pixels in: nothing.
    assert_eq!(rgb_at(&room, w, 70, 500), rgb_at(&off, w, 70, 500), "the wrap is a few pixels wide");
    // The background itself: nothing.
    assert_eq!(rgb_at(&room, w, 30, 500), rgb_at(&off, w, 30, 500));
}

/// How strongly each effect shows (8-bit steps on the output): the largest
/// change anywhere, and the 99th percentile of the pixels it changes.
fn visibility(a: &[u8], b: &[u8]) -> (i32, i32) {
    let mut d: Vec<i32> = a.chunks(4).zip(b.chunks(4)).map(|(p, q)| (0..3).map(|i| (i32::from(p[i]) - i32::from(q[i])).abs()).max().unwrap()).filter(|v| *v > 0).collect();
    if d.is_empty() {
        return (0, 0);
    }
    d.sort_unstable();
    (*d.last().unwrap(), d[d.len() * 99 / 100])
}

/// Each effect at the Yugo preset in a mid-grey room, scene integration on
/// and off (the Blender setup): in a room every one shows (`--nocapture` prints them).
#[test]
fn scene_integration_effects_show() {
    let Some((_turn, gpu)) = gpu() else { return };
    let (w, h) = (512, 1080);
    let color = hdr(gpu, w, h, |x, y| if (56..456).contains(&x) && (300..700).contains(&y) { [0.30, 0.24, 0.26, 1.0] } else { [0.32, 0.28, 0.24, 1.0] });
    let character = big_square(gpu, w, h);
    let off = run_in(gpu, &color, &character, &scene(&[], 2.0), true);
    let mut weakest = i32::MAX;
    for effect in EFFECTS {
        if effect == "sep_shadow" || effect == "sep_rim" || effect == "ao" {
            continue; // one flat part, no occlusion: nothing to show
        }
        let blender = visibility(&run_in(gpu, &color, &character, &scene(&[effect], 1.0), true), &off);
        let room = visibility(&run_in(gpu, &color, &character, &scene(&[effect], 2.0), true), &off);
        eprintln!("{effect:12} Blender max {:3} p99 {:3} | scene max {:3} p99 {:3}", blender.0, blender.1, room.0, room.1);
        // ⑤ is a tint of 0.1 in the preset: meant to be faint.
        if effect != "tint" {
            weakest = weakest.min(room.0);
        }
    }
    assert!(weakest >= 10, "every effect shows in a room (weakest {weakest} steps)");
}
