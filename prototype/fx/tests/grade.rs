//! The grade (white balance, automatic exposure, highlight protection,
//! shadow lift, contrast and saturation) on a real GPU. Skipped (with a
//! note) on machines without one.

use fx::grade::light_rgb;
use fx::util::Headless;
use fx::{GradeMode, HDR_FORMAT, Inputs, PostFx, Settings, Tonemap};
use half::f16;
use std::sync::{Mutex, MutexGuard, OnceLock};

const OUTPUT: wgpu::TextureFormat = wgpu::TextureFormat::Rgba8UnormSrgb;
const W: u32 = 256;
const H: u32 = 144;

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

fn hdr_input(gpu: &Headless, pixel: impl Fn(u32, u32) -> [f32; 3]) -> wgpu::Texture {
    let texture = gpu.texture("hdr", W, H, HDR_FORMAT, wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST);
    let mut data = Vec::with_capacity((W * H * 8) as usize);
    for y in 0..H {
        for x in 0..W {
            let [r, g, b] = pixel(x, y);
            for v in [r, g, b, 1.0] {
                data.extend_from_slice(&f16::from_f32(v).to_bits().to_le_bytes());
            }
        }
    }
    gpu.queue.write_texture(
        texture.as_image_copy(),
        &data,
        wgpu::TexelCopyBufferLayout { offset: 0, bytes_per_row: Some(W * 8), rows_per_image: Some(H) },
        wgpu::Extent3d { width: W, height: H, depth_or_array_layers: 1 },
    );
    texture
}

/// One frame through `fx`, read back as sRGB bytes.
fn frame(gpu: &Headless, fx: &mut PostFx, input: &wgpu::Texture, mask: Option<&wgpu::TextureView>, settings: &Settings) -> Vec<u8> {
    let output = gpu.texture("out", W, H, OUTPUT, wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::COPY_SRC);
    let mut encoder = gpu.device.create_command_encoder(&Default::default());
    let color = input.create_view(&Default::default());
    let out_view = output.create_view(&Default::default());
    let inputs = Inputs { color: &color, mask_id: mask, depth: None, ao: None, velocity: None, width: W, height: H };
    fx.encode(&gpu.device, &gpu.queue, &mut encoder, &inputs, &out_view, settings, None);
    gpu.queue.submit([encoder.finish()]);
    gpu.read_rgba8(&output).unwrap()
}

fn process(gpu: &Headless, input: &wgpu::Texture, settings: &Settings) -> Vec<u8> {
    frame(gpu, &mut PostFx::new(&gpu.device, OUTPUT), input, None, settings)
}

/// No tone curve, no glow, and every part of the grade off or neutral.
fn off() -> Settings {
    let mut s = Settings { tonemap: Tonemap::None, glow: false, ..Settings::default() };
    s.auto_grade_off();
    s
}

fn decode(v: u8) -> f32 {
    let c = f32::from(v) / 255.0;
    if c <= 0.04045 { c / 12.92 } else { ((c + 0.055) / 1.055).powf(2.4) }
}

/// Linear RGB of the output pixel at (x, y).
fn linear_at(rgba: &[u8], x: u32, y: u32) -> [f32; 3] {
    let i = ((y * W + x) * 4) as usize;
    [decode(rgba[i]), decode(rgba[i + 1]), decode(rgba[i + 2])]
}

fn luma(c: [f32; 3]) -> f32 {
    0.2126 * c[0] + 0.7152 * c[1] + 0.0722 * c[2]
}

/// Mean linear luminance, and the share of pixels whose encoded luma is
/// above 98.5 % / below 2 %.
fn stats(rgba: &[u8]) -> (f32, f32, f32) {
    let (mut sum, mut clipped, mut crushed) = (0.0, 0, 0);
    for p in rgba.chunks_exact(4) {
        sum += luma([decode(p[0]), decode(p[1]), decode(p[2])]);
        let encoded = (0.2126 * f32::from(p[0]) + 0.7152 * f32::from(p[1]) + 0.0722 * f32::from(p[2])) / 255.0;
        clipped += u32::from(encoded > 0.985);
        crushed += u32::from(encoded < 0.02);
    }
    let n = (rgba.len() / 4) as f32;
    (sum / n, clipped as f32 / n, crushed as f32 / n)
}

/// Deterministic 0..1 per pixel block.
fn hash(x: u32, y: u32) -> f32 {
    let n = (x.wrapping_mul(374_761_393) ^ y.wrapping_mul(668_265_263)).wrapping_mul(2_246_822_519);
    ((n ^ (n >> 13)).wrapping_mul(3_266_489_917) >> 8) as f32 / 16_777_216.0
}

/// A room of grey surfaces (reflectance 0.1–0.8 in 16-pixel blocks) under
/// `light`, with a saturated red and a green sign that are not lit by it.
fn grey_room(light: [f32; 3], level: f32) -> impl Fn(u32, u32) -> [f32; 3] {
    move |x, y| {
        if (200..232).contains(&x) && (16..48).contains(&y) {
            return [level * 3.0, 0.0, level * 0.3];
        }
        if (24..56).contains(&x) && (96..128).contains(&y) {
            return [0.0, level * 2.0, level * 0.1];
        }
        let reflectance = 0.1 + 0.7 * hash(x / 16, y / 16);
        light.map(|c| c * reflectance * level)
    }
}

#[test]
fn auto_white_balance_makes_a_grey_card_under_warm_light_neutral() {
    let Some((_turn, gpu)) = gpu() else { return };
    let light = light_rgb(3000.0);
    assert!(light[0] > 1.3 && light[2] < 0.5, "3000 K is orange: {light:?}");
    let input = hdr_input(gpu, grey_room(light, 0.5));
    let before = process(gpu, &input, &off());
    let balanced = process(gpu, &input, &Settings { auto_wb: true, auto_wb_strength: 1.0, ..off() });
    // Grey blocks all over the picture (away from the two signs).
    for (x, y) in [(8, 8), (120, 72), (72, 40), (168, 104), (248, 136), (136, 24)] {
        let was = linear_at(&before, x, y);
        assert!(was[0] > was[2] * 1.5, "the card is orange without the balance: {was:?}");
        let c = linear_at(&balanced, x, y);
        let grey = luma(c);
        for channel in c {
            assert!((channel - grey).abs() < 0.02 * grey.max(0.05), "({x}, {y}) is not neutral: {c:?}");
        }
        // The balance keeps the brightness.
        assert!((grey - luma(was)).abs() < 0.08 * luma(was).max(0.02), "({x}, {y}) {grey} was {}", luma(was));
    }
    // The red sign is still red.
    let sign = linear_at(&balanced, 216, 32);
    assert!(sign[0] > 0.5 && sign[1] < 0.2, "{sign:?}");
    // Half strength leaves about half of the cast (some warmth stays).
    let half = process(gpu, &input, &Settings { auto_wb: true, auto_wb_strength: 0.5, ..off() });
    let (w, h, b) = (linear_at(&before, 120, 72), linear_at(&half, 120, 72), linear_at(&balanced, 120, 72));
    assert!(h[0] / h[2] < w[0] / w[2] * 0.75 && h[0] / h[2] > b[0] / b[2] * 1.2, "{w:?} {h:?} {b:?}");
}

#[test]
fn manual_white_balance_warms_and_cools() {
    let Some((_turn, gpu)) = gpu() else { return };
    let input = hdr_input(gpu, |_, _| [0.3; 3]);
    let warm = linear_at(&process(gpu, &input, &Settings { wb_temperature: 9000.0, ..off() }), 100, 70);
    let cool = linear_at(&process(gpu, &input, &Settings { wb_temperature: 4000.0, ..off() }), 100, 70);
    let magenta = linear_at(&process(gpu, &input, &Settings { wb_tint: 0.6, ..off() }), 100, 70);
    assert!(warm[0] > warm[2] * 1.1, "{warm:?}");
    assert!(cool[2] > cool[0] * 1.1, "{cool:?}");
    assert!(magenta[1] < magenta[0] && magenta[1] < magenta[2], "{magenta:?}");
    for c in [warm, cool, magenta] {
        assert!((luma(c) - 0.3).abs() < 0.03, "brightness kept: {c:?}");
    }
}

#[test]
fn auto_exposure_brings_dim_and_bright_scenes_to_mid_grey() {
    let Some((_turn, gpu)) = gpu() else { return };
    for (level, tonemap) in [(0.05, Tonemap::None), (0.6, Tonemap::None), (0.05, Tonemap::Neutral), (0.6, Tonemap::Neutral)] {
        // Reflectances 0.1–0.8 average 0.45: scale so the mean is `level`.
        let input = hdr_input(gpu, grey_room([1.0; 3], level / 0.45));
        let settings = Settings { auto_exposure: true, auto_exposure_min: -3.0, auto_exposure_max: 6.0, tonemap, ..off() };
        let (plain_mean, _, _) = stats(&process(gpu, &input, &Settings { tonemap, ..off() }));
        let (mean, clipped, crushed) = stats(&process(gpu, &input, &settings));
        assert!((0.17..=0.26).contains(&mean), "mean {mean} for a scene at {level} ({tonemap:?}; {plain_mean} without)");
        assert!(clipped < 0.01 && crushed < 0.01, "clipped {clipped}, crushed {crushed} at {level}");
        // The compensation goes on top; the manual exposure (a value saved
        // before there was automatic exposure) is not added again.
        let (brighter, _, _) = stats(&process(gpu, &input, &Settings { exposure_compensation: 0.5, ..settings.clone() }));
        assert!(brighter > mean * 1.25 && brighter < mean * 1.6, "{brighter} vs {mean}");
        let (same, _, _) = stats(&process(gpu, &input, &Settings { exposure_ev: 2.6, ..settings.clone() }));
        assert!((same - mean).abs() < 0.002, "{same} vs {mean}");
    }
    // The limits hold: a very dark scene gets at most the highest EV.
    let input = hdr_input(gpu, grey_room([1.0; 3], 0.002));
    let capped = Settings { auto_exposure: true, auto_exposure_min: -1.0, auto_exposure_max: 2.0, ..off() };
    let (mean, _, _) = stats(&process(gpu, &input, &capped));
    let (plain_mean, _, _) = stats(&process(gpu, &input, &off()));
    assert!(mean < plain_mean * 4.6 + 0.002 && mean > plain_mean * 2.5, "{mean} from {plain_mean}");
}

/// A dim room with a window: 4 % of the picture far brighter than the rest.
fn room_with_window(x: u32, y: u32) -> [f32; 3] {
    if (96..160).contains(&x) && (20..44).contains(&y) {
        let v = 6.0 + 6.0 * hash(x / 4, y / 4);
        return [v, v, v * 1.1];
    }
    // A dark corner: 3 % of the picture nearly black.
    if x < 40 && y > 116 {
        return [0.0006; 3];
    }
    [0.04 + 0.08 * hash(x / 8, y / 8); 3]
}

#[test]
fn highlights_are_protected_and_shadows_lifted() {
    let Some((_turn, gpu)) = gpu() else { return };
    let input = hdr_input(gpu, room_with_window);
    for tonemap in [Tonemap::None, Tonemap::Neutral] {
        let auto = Settings { auto_exposure: true, auto_exposure_min: -3.0, auto_exposure_max: 6.0, tonemap, ..off() };
        // Exposed for the room, the window is blown and the corner is black.
        let (_, clipped, crushed) = stats(&process(gpu, &input, &auto));
        assert!(clipped > 0.03 && crushed > 0.02, "{tonemap:?}: clipped {clipped}, crushed {crushed} without protection");
        let protected = Settings { highlight_protect: 1.0, shadow_lift: 1.0, ..auto.clone() };
        let out = process(gpu, &input, &protected);
        let (mean, clipped, crushed) = stats(&out);
        assert!(clipped < 0.01, "{tonemap:?}: {clipped} of the picture clips");
        assert!(crushed < 0.01, "{tonemap:?}: {crushed} of the picture is crushed");
        // The room itself keeps its exposure (no grey veil, no dimming).
        let (unprotected_mean, _, _) = stats(&process(gpu, &input, &auto));
        assert!((mean - unprotected_mean).abs() < 0.05, "{tonemap:?}: {mean} vs {unprotected_mean}");
        // The window still shows its pattern, and is the brightest thing.
        let (a, b) = (luma(linear_at(&out, 98, 22)), luma(linear_at(&out, 102, 22)));
        let wall = luma(linear_at(&out, 200, 100));
        assert!(a > wall * 2.0 && b > wall * 2.0, "{tonemap:?}: window {a} {b}, wall {wall}");
        let mut window: Vec<f32> = (0..16).map(|i| luma(linear_at(&out, 98 + i * 4, 30))).collect();
        window.sort_by(f32::total_cmp);
        // (Seven stops above the room: what is left of its pattern is small.)
        assert!(window[15] - window[0] > 0.008, "{tonemap:?}: the window is one flat white: {window:?}");
    }
}

#[test]
fn everything_off_is_the_picture_as_before() {
    let Some((_turn, gpu)) = gpu() else { return };
    let input = hdr_input(gpu, grey_room(light_rgb(3000.0), 0.7));
    for tonemap in [Tonemap::None, Tonemap::Neutral, Tonemap::Aces, Tonemap::Agx] {
        let plain = Settings { tonemap, ..off() };
        let reference = process(gpu, &input, &plain);
        // The defaults with the whole grade bypassed: the same bytes.
        let mut bypass = PostFx::new(&gpu.device, OUTPUT);
        bypass.set_grade_mode(GradeMode::Bypass);
        let defaults = Settings { tonemap, glow: false, ..Settings::default() };
        assert_eq!(frame(gpu, &mut bypass, &input, None, &defaults), reference, "{tonemap:?}");
        // Without metering (single measurements): the same bytes.
        let mut manual = PostFx::new(&gpu.device, OUTPUT);
        manual.set_grade_mode(GradeMode::Manual);
        assert_eq!(frame(gpu, &mut manual, &input, None, &defaults), reference, "{tonemap:?}");
        // The defaults do change this (orange, bright) picture.
        assert_ne!(process(gpu, &input, &defaults), reference, "{tonemap:?}");
    }
    // No tone curve, nothing else: the 8-bit sRGB encoding of the input.
    let out = process(gpu, &input, &off());
    let expect = grey_room(light_rgb(3000.0), 0.7)(120, 72);
    let got = linear_at(&out, 120, 72);
    for i in 0..3 {
        assert!((got[i] - expect[i].min(1.0)).abs() < 0.01, "{got:?} vs {expect:?}");
    }
}

/// The metering read back after a few frames (the copy is mapped one frame
/// and read the next).
fn readout_after_frames(gpu: &Headless, fx: &mut PostFx, input: &wgpu::Texture, settings: &Settings) -> (Vec<u8>, fx::grade::Readout) {
    fx.set_grade_readout(true);
    let mut last = Vec::new();
    for _ in 0..6 {
        last = frame(gpu, fx, input, None, settings);
    }
    (last, fx.grade_readout().expect("a readout after six frames"))
}

#[test]
fn the_ungraded_view_reads_what_the_camera_would_do_now_and_applies_nothing() {
    let Some((_turn, gpu)) = gpu() else { return };
    let auto = Settings { auto_exposure: true, auto_exposure_min: -3.0, auto_exposure_max: 6.0, tonemap: Tonemap::Neutral, ..off() };
    let plain = Settings { tonemap: Tonemap::Neutral, ..off() };
    for level in [0.03, 0.6] {
        let input = hdr_input(gpu, grey_room([1.0; 3], level / 0.45));
        let mut graded = PostFx::new(&gpu.device, OUTPUT);
        graded.set_grade_mode(GradeMode::Instant);
        let (_, applied) = readout_after_frames(gpu, &mut graded, &input, &auto);
        let mut ungraded = PostFx::new(&gpu.device, OUTPUT);
        ungraded.set_grade_mode(GradeMode::Bypass);
        let (picture, read) = readout_after_frames(gpu, &mut ungraded, &input, &auto);
        // Nothing applied: the picture is the plain one.
        assert_eq!(picture, process(gpu, &input, &plain), "level {level}");
        // The number is the one the graded picture uses, measured now.
        assert!((read.auto_ev - applied.auto_ev).abs() < 0.05, "level {level}: ungraded reads {} vs applied {}", read.auto_ev, applied.auto_ev);
        // A dim scene is brightened, a bright one darkened.
        if level < 0.1 {
            assert!(read.auto_ev > 1.5, "dim scene reads {}", read.auto_ev);
        } else {
            assert!(read.auto_ev < 0.0, "bright scene reads {}", read.auto_ev);
        }
    }
}

#[test]
fn characters_are_not_metered() {
    let Some((_turn, gpu)) = gpu() else { return };
    // A dim grey room, and a big white character in the middle.
    let character = |x: u32, y: u32| (64..192).contains(&x) && y >= 24;
    let input = hdr_input(gpu, |x, y| if character(x, y) { [0.9, 0.85, 0.95] } else { grey_room([1.0; 3], 0.1)(x, y) });
    let empty = hdr_input(gpu, grey_room([1.0; 3], 0.1));
    let mask = gpu.texture("mask", W, H, wgpu::TextureFormat::Rgba8Unorm, wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST);
    let mut bytes = Vec::new();
    for y in 0..H {
        for x in 0..W {
            bytes.extend_from_slice(&[0, 0, 0, if character(x, y) { 255 } else { 0 }]);
        }
    }
    gpu.queue.write_texture(
        mask.as_image_copy(),
        &bytes,
        wgpu::TexelCopyBufferLayout { offset: 0, bytes_per_row: Some(W * 4), rows_per_image: Some(H) },
        wgpu::Extent3d { width: W, height: H, depth_or_array_layers: 1 },
    );
    let mask_view = mask.create_view(&Default::default());
    let auto = Settings { auto_exposure: true, auto_exposure_min: -3.0, auto_exposure_max: 6.0, auto_wb: true, auto_wb_strength: 1.0, ..off() };
    let with = frame(gpu, &mut PostFx::new(&gpu.device, OUTPUT), &input, Some(&mask_view), &auto);
    let without = process(gpu, &empty, &auto);
    // The wall beside the character is exposed (about) as in the empty
    // room: only the walls around the character are metered, a different
    // sample of the same room. Metered with the character it is far darker.
    let unmasked = process(gpu, &input, &auto);
    for (x, y) in [(8, 8), (240, 72), (30, 60)] {
        let (a, b) = (luma(linear_at(&with, x, y)), luma(linear_at(&without, x, y)));
        assert!((a - b).abs() < 0.2 * b, "({x}, {y}): {a} with the character, {b} without");
        let c = luma(linear_at(&unmasked, x, y));
        assert!(c < a * 0.7, "({x}, {y}): {c} when the character is metered, {a} when not");
    }
    // Characters take only their share of the white balance.
    let warm = hdr_input(gpu, |x, y| if character(x, y) { [0.15; 3] } else { grey_room(light_rgb(3000.0), 0.5)(x, y) });
    let wb = Settings { auto_wb: true, auto_wb_strength: 1.0, wb_characters: 1.0, wb_cast_only: false, ..off() };
    let whole = linear_at(&frame(gpu, &mut PostFx::new(&gpu.device, OUTPUT), &warm, Some(&mask_view), &wb), 128, 80);
    let half = linear_at(&frame(gpu, &mut PostFx::new(&gpu.device, OUTPUT), &warm, Some(&mask_view), &Settings { wb_characters: 0.5, ..wb.clone() }), 128, 80);
    let none = linear_at(&frame(gpu, &mut PostFx::new(&gpu.device, OUTPUT), &warm, Some(&mask_view), &Settings { wb_characters: 0.0, ..wb.clone() }), 128, 80);
    assert!((none[0] - none[2]).abs() < 0.01, "untouched: {none:?}");
    assert!(whole[2] > whole[0] * 1.5, "the grey character goes blue with the whole balance: {whole:?}");
    assert!(half[2] > half[0] * 1.15 && half[2] / half[0] < whole[2] / whole[0] * 0.8, "{half:?} {whole:?}");
    // A picture that is all character (nothing to meter) is left alone.
    let all = gpu.texture("mask", W, H, wgpu::TextureFormat::Rgba8Unorm, wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST);
    gpu.queue.write_texture(
        all.as_image_copy(),
        &vec![255u8; (W * H * 4) as usize],
        wgpu::TexelCopyBufferLayout { offset: 0, bytes_per_row: Some(W * 4), rows_per_image: Some(H) },
        wgpu::Extent3d { width: W, height: H, depth_or_array_layers: 1 },
    );
    let all_view = all.create_view(&Default::default());
    let alone = frame(gpu, &mut PostFx::new(&gpu.device, OUTPUT), &empty, Some(&all_view), &auto);
    let plain = process(gpu, &empty, &off());
    let worst = alone.iter().zip(&plain).map(|(a, b)| a.abs_diff(*b)).max().unwrap();
    assert!(worst <= 1, "changed by {worst} codes");
}

#[test]
fn a_live_window_follows_slowly_and_single_pictures_at_once() {
    let Some((_turn, gpu)) = gpu() else { return };
    let dim = hdr_input(gpu, grey_room([1.0; 3], 0.1));
    let bright = hdr_input(gpu, grey_room([1.0; 3], 1.5));
    let auto = Settings { auto_exposure: true, auto_exposure_min: -3.0, auto_exposure_max: 6.0, adapt_time: 5.0, ..off() };
    let (settled_dim, _, _) = stats(&process(gpu, &dim, &auto));
    let (settled_bright, _, _) = stats(&process(gpu, &bright, &auto));
    assert!((settled_dim - settled_bright).abs() < 0.03, "{settled_dim} {settled_bright}");
    // Live: the first frame is taken at once; a sudden bright scene is
    // still exposed (almost) as the dim one right after.
    let mut live = PostFx::new(&gpu.device, OUTPUT);
    live.set_grade_mode(GradeMode::Smooth);
    let (first, _, _) = stats(&frame(gpu, &mut live, &dim, None, &auto));
    assert!((first - settled_dim).abs() < 0.01, "{first} {settled_dim}");
    let (second, _, _) = stats(&frame(gpu, &mut live, &bright, None, &auto));
    assert!(second > settled_bright * 2.0, "the exposure jumped: {second} (settled {settled_bright})");
    // Single pictures: each on its own, whatever came before.
    let mut single = PostFx::new(&gpu.device, OUTPUT);
    frame(gpu, &mut single, &dim, None, &auto);
    let (after, _, _) = stats(&frame(gpu, &mut single, &bright, None, &auto));
    assert!((after - settled_bright).abs() < 0.01, "{after} {settled_bright}");
}

#[test]
fn contrast_saturation_and_vignette() {
    let Some((_turn, gpu)) = gpu() else { return };
    // Left: dark grey, middle: a muted and a vivid red, right: light grey.
    let input = hdr_input(gpu, |x, _| match x {
        0..64 => [0.05; 3],
        64..128 => [0.30, 0.22, 0.22],
        128..192 => [0.60, 0.05, 0.05],
        _ => [0.60; 3],
    });
    let base = process(gpu, &input, &off());
    let px = |out: &[u8], x: u32| linear_at(out, x, 72);
    let contrast = process(gpu, &input, &Settings { contrast: 1.3, ..off() });
    assert!(luma(px(&contrast, 32)) < luma(px(&base, 32)) * 0.85, "darks go down");
    assert!(luma(px(&contrast, 224)) > luma(px(&base, 224)) * 1.05, "lights go up");
    let flat = process(gpu, &input, &Settings { contrast: 0.7, ..off() });
    assert!(luma(px(&flat, 32)) > luma(px(&base, 32)) * 1.15);
    let grey = px(&process(gpu, &input, &Settings { saturation: 0.0, ..off() }), 160);
    assert!((grey[0] - grey[1]).abs() < 0.01 && (grey[1] - grey[2]).abs() < 0.01, "{grey:?}");
    // Vibrance moves the muted red more than the vivid one.
    let vibrant = process(gpu, &input, &Settings { vibrance: 0.6, ..off() });
    let spread = |c: [f32; 3]| (c[0] - c[1]) / c[0];
    let muted_gain = spread(px(&vibrant, 96)) / spread(px(&base, 96));
    let vivid_gain = spread(px(&vibrant, 160)) / spread(px(&base, 160));
    assert!(muted_gain > 1.2 && muted_gain > vivid_gain * 1.1, "{muted_gain} {vivid_gain}");
    // Vignette: corners darker, the centre untouched.
    let vignette = process(gpu, &input, &Settings { vignette: 0.6, ..off() });
    assert_eq!(linear_at(&vignette, 128, 72), linear_at(&base, 128, 72));
    assert!(luma(linear_at(&vignette, 2, 2)) < luma(linear_at(&base, 2, 2)) * 0.7);
    // Sharpening raises the step between the two greys of an edge, and
    // leaves flat areas alone.
    let sharp = process(gpu, &input, &Settings { sharpen: 1.0, ..off() });
    assert_eq!(px(&sharp, 32), px(&base, 32));
    assert!(luma(px(&sharp, 63)) <= luma(px(&base, 63)) && luma(px(&sharp, 64)) >= luma(px(&base, 64)));
}

#[test]
fn white_balance_stays_inside_its_region() {
    let Some((_turn, gpu)) = gpu() else { return };
    // Left 60 %: a warm-lit grey room 3 m away. Right 40 %: a daylight
    // street 40 m away (seen through a window), with a red shirt in it.
    let street = |x: u32| x >= 154;
    let shirt = |x: u32, y: u32| (200..216).contains(&x) && (60..90).contains(&y);
    let pixel = |x: u32, y: u32| {
        if shirt(x, y) {
            [0.5, 0.08, 0.06]
        } else if street(x) {
            [0.35, 0.42, 0.55]
        } else {
            grey_room(light_rgb(2800.0), 0.5)(x, y)
        }
    };
    let input = hdr_input(gpu, pixel);
    // View depth in the alpha channel, as yugodo's resolved picture has it.
    let distance = gpu.texture("depth", W, H, wgpu::TextureFormat::Rgba16Float, wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST);
    let mut bytes = Vec::new();
    for _ in 0..H {
        for x in 0..W {
            for v in [0.0, 0.0, 0.0, if street(x) { 40.0 } else { 3.0 }] {
                bytes.extend_from_slice(&f16::from_f32(v).to_bits().to_le_bytes());
            }
        }
    }
    gpu.queue.write_texture(
        distance.as_image_copy(),
        &bytes,
        wgpu::TexelCopyBufferLayout { offset: 0, bytes_per_row: Some(W * 8), rows_per_image: Some(H) },
        wgpu::Extent3d { width: W, height: H, depth_or_array_layers: 1 },
    );
    let distance_view = distance.create_view(&Default::default());
    let view = fx::grade::View {
        eye: [0.0, 1.5, 2.0],
        forward: [0.0, 0.0, -1.0],
        right: [1.0, 0.0, 0.0],
        up: [0.0, 1.0, 0.0],
        fov_y: 0.9,
        aspect: W as f32 / H as f32,
    };
    let run = |settings: &Settings, with_view: bool| {
        let output = gpu.texture("out", W, H, OUTPUT, wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::COPY_SRC);
        let mut fx = PostFx::new(&gpu.device, OUTPUT);
        fx.set_grade_view(with_view.then_some(view));
        fx.set_grade_depth(Some(&distance_view));
        let mut encoder = gpu.device.create_command_encoder(&Default::default());
        let color = input.create_view(&Default::default());
        let out_view = output.create_view(&Default::default());
        let inputs = Inputs { color: &color, mask_id: None, depth: None, ao: None, velocity: None, width: W, height: H };
        fx.encode(&gpu.device, &gpu.queue, &mut encoder, &inputs, &out_view, settings, None);
        gpu.queue.submit([encoder.finish()]);
        gpu.read_rgba8(&output).unwrap()
    };
    let byte = |out: &[u8], x: u32, y: u32| {
        let i = ((y * W + x) * 4) as usize;
        [out[i], out[i + 1], out[i + 2]]
    };
    let region = Settings {
        auto_wb: true,
        auto_wb_strength: 1.0,
        wb_region: true,
        wb_region_min: [-6.0, -0.5, -4.0],
        wb_region_max: [6.0, 4.0, 5.0],
        ..off()
    };
    let plain = run(&off(), true);
    let local = run(&region, true);
    // The street and the shirt keep their colours (within a code).
    for (x, y) in [(208, 75), (180, 20), (240, 130), (170, 72)] {
        let (a, b) = (byte(&plain, x, y), byte(&local, x, y));
        for i in 0..3 {
            assert!(a[i].abs_diff(b[i]) <= 1, "({x}, {y}) outside the region changed: {a:?} -> {b:?}");
        }
    }
    // The room is neutral: the light was estimated from the room alone
    // (the blue street, 40 % of the picture, did not pull it).
    for (x, y) in [(8, 8), (72, 40), (120, 100)] {
        let c = linear_at(&local, x, y);
        let grey = luma(c);
        for channel in c {
            assert!((channel - grey).abs() < 0.03 * grey.max(0.05), "({x}, {y}) is not neutral: {c:?}");
        }
    }
    // Without the region (switched off, or no camera) the street turns blue
    // and the room is less neutral, as the street is part of the estimate.
    let whole = Settings { wb_cast_only: false, ..region.clone() };
    for everywhere in [run(&Settings { wb_region: false, ..whole.clone() }, true), run(&whole, false)] {
        let (a, b) = (byte(&plain, 180, 20), byte(&everywhere, 180, 20));
        assert!(b[2] > a[2].saturating_add(10) || b[0] + 10 < a[0], "the street did not change: {a:?} -> {b:?}");
    }
    // The outdoor grade: only the street gets darker and greyer.
    let calm = run(&Settings { wb_region: true, wb_region_min: region.wb_region_min, wb_region_max: region.wb_region_max, outdoor_ev: -1.0, outdoor_saturation: 0.0, ..off() }, true);
    let (a, b) = (byte(&plain, 180, 20), byte(&calm, 180, 20));
    assert!(b[0].abs_diff(b[2]) <= 2 && b[1] + 30 < a[1], "the street: {a:?} -> {b:?}");
    assert_eq!(byte(&plain, 72, 40), byte(&calm, 72, 40), "the room changed");
}

#[test]
fn only_what_has_the_cast_is_balanced() {
    let Some((_turn, gpu)) = gpu() else { return };
    // A warm-lit grey room with a neutral grey patch (lit by daylight) and
    // a bluish one in it.
    let neutral = |x: u32, y: u32| (96..128).contains(&x) && (48..80).contains(&y);
    let blue = |x: u32, y: u32| (160..192).contains(&x) && (48..80).contains(&y);
    let input = hdr_input(gpu, |x, y| {
        if neutral(x, y) {
            [0.3; 3]
        } else if blue(x, y) {
            [0.2, 0.3, 0.45]
        } else {
            grey_room(light_rgb(3000.0), 0.5)(x, y)
        }
    });
    let plain = process(gpu, &input, &off());
    let whole = process(gpu, &input, &Settings { auto_wb: true, auto_wb_strength: 1.0, wb_characters: 1.0, wb_cast_only: false, ..off() });
    let cast = process(gpu, &input, &Settings { auto_wb: true, auto_wb_strength: 1.0, wb_characters: 1.0, wb_cast_only: true, ..off() });
    // The whole-frame balance turns the neutral patch blue; cast-only
    // leaves it and the blue one as they were (a code).
    let w = linear_at(&whole, 112, 64);
    assert!(w[2] > w[0] * 1.5, "{w:?}");
    for (x, y) in [(112, 64), (176, 64)] {
        let (i, j) = (((y * W + x) * 4) as usize, ((y * W + x) * 4 + 3) as usize);
        let worst = plain[i..j].iter().zip(&cast[i..j]).map(|(a, b)| a.abs_diff(*b)).max().unwrap();
        assert!(worst <= 1, "({x}, {y}) changed by {worst}");
    }
    // The room is as neutral as with the whole-frame balance.
    for (x, y) in [(8, 8), (72, 120), (240, 100)] {
        let c = linear_at(&cast, x, y);
        let grey = luma(c);
        for channel in c {
            assert!((channel - grey).abs() < 0.02 * grey.max(0.05), "({x}, {y}) is not neutral: {c:?}");
        }
    }
}

#[test]
fn a_live_picture_has_a_dead_band_and_ignores_what_is_outside_the_region() {
    let Some((_turn, gpu)) = gpu() else { return };
    let auto = Settings { auto_exposure: true, auto_exposure_min: -3.0, auto_exposure_max: 6.0, adapt_time: 0.5, adapt_band: 0.15, ..off() };
    let level = |k: f32| hdr_input(gpu, grey_room([1.0; 3], 0.2 * k));
    let (base, slightly, much) = (level(1.0), level(1.08), level(2.0));
    let mut live = PostFx::new(&gpu.device, OUTPUT);
    live.set_grade_mode(GradeMode::Smooth);
    let (first, _, _) = stats(&frame(gpu, &mut live, &base, None, &auto));
    // 0.11 EV brighter (a flicker): the exposure is held exactly, so the
    // picture is brighter by exactly what the scene is, for as long as it lasts.
    let mut held = Vec::new();
    for _ in 0..6 {
        std::thread::sleep(std::time::Duration::from_millis(30));
        held.push(stats(&frame(gpu, &mut live, &slightly, None, &auto)).0);
    }
    assert!(held.iter().all(|m| (m - held[0]).abs() < 1e-4), "the exposure moved inside the dead band: {held:?}");
    assert!(held[0] > first * 1.05, "{first} {held:?}");
    // A stop brighter: followed, a little each frame, towards the band's edge.
    let mut followed = Vec::new();
    for _ in 0..40 {
        std::thread::sleep(std::time::Duration::from_millis(30));
        followed.push(stats(&frame(gpu, &mut live, &much, None, &auto)).0);
    }
    assert!(followed[0] > first * 1.6, "no jump on the first frame: {} vs {first}", followed[0]);
    assert!(followed.windows(2).all(|w| w[1] <= w[0] + 1e-4), "not monotonic: {followed:?}");
    let last = *followed.last().unwrap();
    assert!(last < first * 1.2 && last > first * 0.98, "settled at {last} (the first picture: {first})");

    // Region metering: what changes outside the region (a bright bus
    // behind the window) changes neither the exposure nor the colour.
    let street = |x: u32| x >= 154;
    let scene = |bus: f32| hdr_input(gpu, move |x, y| if street(x) { [bus, bus, bus * 1.2] } else { grey_room(light_rgb(3000.0), 0.3)(x, y) });
    let depth = gpu.texture("depth", W, H, wgpu::TextureFormat::Rgba16Float, wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST);
    let mut bytes = Vec::new();
    for _ in 0..H {
        for x in 0..W {
            for v in [0.0, 0.0, 0.0, if street(x) { 40.0 } else { 3.0 }] {
                bytes.extend_from_slice(&f16::from_f32(v).to_bits().to_le_bytes());
            }
        }
    }
    gpu.queue.write_texture(
        depth.as_image_copy(),
        &bytes,
        wgpu::TexelCopyBufferLayout { offset: 0, bytes_per_row: Some(W * 8), rows_per_image: Some(H) },
        wgpu::Extent3d { width: W, height: H, depth_or_array_layers: 1 },
    );
    let depth_view = depth.create_view(&Default::default());
    let view = fx::grade::View { eye: [0.0, 1.5, 2.0], forward: [0.0, 0.0, -1.0], right: [1.0, 0.0, 0.0], up: [0.0, 1.0, 0.0], fov_y: 0.9, aspect: W as f32 / H as f32 };
    let metered = Settings { auto_wb: true, auto_wb_strength: 1.0, wb_region: true, wb_region_min: [-6.0, -0.5, -4.0], wb_region_max: [6.0, 4.0, 5.0], ..auto.clone() };
    let room_pixel = |bus: f32, region: bool| {
        let mut fx = PostFx::new(&gpu.device, OUTPUT);
        fx.set_grade_view(region.then_some(view));
        fx.set_grade_depth(Some(&depth_view));
        let out = frame(gpu, &mut fx, &scene(bus), None, &metered);
        let i = ((40 * W + 72) * 4) as usize;
        [out[i], out[i + 1], out[i + 2]]
    };
    assert_eq!(room_pixel(0.2, true), room_pixel(6.0, true), "the bus moved the room's exposure or colour");
    let (a, b) = (room_pixel(0.2, false), room_pixel(6.0, false));
    assert!(a[1].abs_diff(b[1]) > 10, "without the region the bus does move it: {a:?} {b:?}");
}

#[test]
fn an_outdoor_camera_meters_the_whole_frame_and_gets_no_outdoor_grade() {
    let Some((_turn, gpu)) = gpu() else { return };
    // Everything 40 m away (a street), nothing of the room in the picture;
    // a second picture with a dim room filling the left 60 %.
    let street_only = hdr_input(gpu, |x, y| [0.02 + 0.03 * hash(x / 8, y / 8); 3]);
    let depth = |room: bool| {
        let t = gpu.texture("depth", W, H, wgpu::TextureFormat::Rgba16Float, wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST);
        let mut bytes = Vec::new();
        for _ in 0..H {
            for x in 0..W {
                for v in [0.0, 0.0, 0.0, if room && x < 154 { 3.0 } else { 40.0 }] {
                    bytes.extend_from_slice(&f16::from_f32(v).to_bits().to_le_bytes());
                }
            }
        }
        gpu.queue.write_texture(
            t.as_image_copy(),
            &bytes,
            wgpu::TexelCopyBufferLayout { offset: 0, bytes_per_row: Some(W * 8), rows_per_image: Some(H) },
            wgpu::Extent3d { width: W, height: H, depth_or_array_layers: 1 },
        );
        t.create_view(&Default::default())
    };
    let (far, with_room) = (depth(false), depth(true));
    let view = |eye: [f32; 3]| fx::grade::View { eye, forward: [0.0, 0.0, -1.0], right: [1.0, 0.0, 0.0], up: [0.0, 1.0, 0.0], fov_y: 0.9, aspect: W as f32 / H as f32 };
    let settings = Settings {
        auto_exposure: true,
        auto_exposure_min: -3.0,
        auto_exposure_max: 6.0,
        auto_wb: true,
        wb_region: true,
        wb_region_min: [-6.0, -0.5, -4.0],
        wb_region_max: [6.0, 4.0, 5.0],
        outdoor_ev: -1.0,
        outdoor_saturation: 0.5,
        ..off()
    };
    let run = |input: &wgpu::Texture, eye: [f32; 3], depth: &wgpu::TextureView, settings: &Settings| {
        let mut fx = PostFx::new(&gpu.device, OUTPUT);
        fx.set_grade_view(Some(view(eye)));
        fx.set_grade_depth(Some(depth));
        stats(&frame(gpu, &mut fx, input, None, settings)).0
    };
    let plain = Settings { outdoor_ev: 0.0, outdoor_saturation: 1.0, wb_region: false, ..settings.clone() };
    // Camera on the street (30 m outside the box), nothing of the room in
    // view: exposed for the street (mid-grey), and no outdoor grade.
    let street = run(&street_only, [0.0, 1.5, -30.0], &far, &settings);
    let reference = run(&street_only, [0.0, 1.5, -30.0], &far, &plain);
    assert!((0.17..=0.26).contains(&street), "an outdoor view is exposed for the street: {street}");
    assert!((street - reference).abs() < 0.002, "the outdoor grade reached an outdoor camera: {street} vs {reference}");
    // The room in the picture (60 % of it): the street beside it is "the
    // view through the windows" and gets the outdoor grade; the room is
    // what is metered (a brighter street does not change the room).
    let room_input = |street: f32| hdr_input(gpu, move |x, y| if x >= 154 { [street; 3] } else { grey_room([1.0; 3], 0.1)(x, y) });
    let pixel = |street: f32, settings: &Settings, x: u32| {
        let mut fx = PostFx::new(&gpu.device, OUTPUT);
        fx.set_grade_view(Some(view([0.0, 1.5, 2.0])));
        fx.set_grade_depth(Some(&with_room));
        luma(linear_at(&frame(gpu, &mut fx, &room_input(street), None, settings), x, 72))
    };
    let neutral = Settings { outdoor_ev: 0.0, outdoor_saturation: 1.0, ..settings.clone() };
    let (calm, as_is) = (pixel(0.2, &settings, 200), pixel(0.2, &neutral, 200));
    assert!(calm < as_is * 0.62 && calm > as_is * 0.4, "the street through the window: {calm} vs {as_is}");
    assert!((pixel(0.2, &settings, 72) - pixel(3.0, &settings, 72)).abs() < 1e-4, "the street moved the room's exposure");
    // The whole frame would have been exposed darker for the bright street.
    assert!(pixel(3.0, &settings, 72) > pixel(3.0, &plain, 72) * 1.3);
}

/// Exposure like the eye (`eye_exposure`): a room at 0.05 with a window
/// seven stops brighter (both with fine texture). The window keeps its
/// texture under white, the room's shadows are not crushed, and there is
/// no halo: the room beside the window frame is as bright as the room
/// far from it, the glass at its edge as bright as in its middle. The old
/// single exposure clips the window.
#[test]
fn eye_exposure_keeps_a_seven_stop_window_and_the_room_without_halos() {
    let Some((_turn, gpu)) = gpu() else { return };
    let (x0, x1, y0, y1) = (112u32, 176u32, 24u32, 104u32);
    let window = move |x: u32, y: u32| (x0..x1).contains(&x) && (y0..y1).contains(&y);
    let input = hdr_input(gpu, move |x, y| {
        let grain = 0.85 + 0.3 * hash(x, y);
        if window(x, y) {
            // Sky and street through the glass: 2^7 brighter, a soft
            // gradient and stripes (texture to keep).
            let stripe = if (x / 6) % 2 == 0 { 1.0 } else { 0.7 };
            [0.05 * 128.0 * grain * stripe * (0.8 + 0.4 * (y - y0) as f32 / (y1 - y0) as f32); 3]
        } else {
            // The room: walls and darker furniture.
            let furniture = if y > 112 && x < 80 { 0.25 } else { 1.0 };
            [0.05 * grain * furniture; 3]
        }
    });
    let eye = Settings {
        auto_exposure: true,
        auto_exposure_min: -3.0,
        auto_exposure_max: 6.0,
        eye_exposure: true,
        local_highlights: Settings::default().local_highlights,
        local_shadows: Settings::default().local_shadows,
        highlight_protect: 1.0,
        shadow_lift: 1.0,
        tonemap: Tonemap::Neutral,
        ..off()
    };
    let camera = Settings { eye_exposure: false, ..eye.clone() };
    let encoded = |rgba: &[u8], x: u32, y: u32| {
        let i = ((y * W + x) * 4) as usize;
        (0.2126 * f32::from(rgba[i]) + 0.7152 * f32::from(rgba[i + 1]) + 0.0722 * f32::from(rgba[i + 2])) / 255.0
    };
    let window_stats = |rgba: &[u8]| {
        let mut v: Vec<f32> = (y0 + 2..y1 - 2).flat_map(|y| (x0 + 2..x1 - 2).map(move |x| (x, y))).map(|(x, y)| encoded(rgba, x, y)).collect();
        let mean = v.iter().sum::<f32>() / v.len() as f32;
        let std = (v.iter().map(|a| (a - mean) * (a - mean)).sum::<f32>() / v.len() as f32).sqrt();
        v.sort_by(f32::total_cmp);
        (v[v.len() * 99 / 100], std)
    };
    let room_crushed = |rgba: &[u8]| {
        let room: Vec<f32> = (0..H).flat_map(|y| (0..W).map(move |x| (x, y))).filter(|&(x, y)| !window(x, y)).map(|(x, y)| encoded(rgba, x, y)).collect();
        room.iter().filter(|&&v| v < 0.02).count() as f32 / room.len() as f32
    };
    // Mean linear luminance of the column `x` over the window's rows.
    let column = |rgba: &[u8], x: u32| (y0 + 4..y1 - 4).map(|y| luma(linear_at(rgba, x, y))).sum::<f32>() / (y1 - y0 - 8) as f32;
    let out = process(gpu, &input, &eye);
    let old = process(gpu, &input, &camera);
    let (p99, std) = window_stats(&out);
    let (old_p99, old_std) = window_stats(&old);
    let crushed = room_crushed(&out);
    eprintln!("eye: window P99 {p99:.3} std {std:.3}, room crushed {:.2} %; camera: window P99 {old_p99:.3} std {old_std:.3}, room crushed {:.2} %", crushed * 100.0, room_crushed(&old) * 100.0);
    assert!(p99 < 0.95, "window P99 {p99}");
    assert!(std > 0.02, "window texture lost: std {std}");
    assert!(crushed < 0.01, "room crushed {crushed}");
    assert!(old_p99 > p99, "the single exposure should be the one that clips: {old_p99} vs {p99}");
    // Halo: within 20 px of the frame the room (left of the window) and
    // the glass stay within 3 % of their level further away.
    let room_far = (x0 - 56..x0 - 32).map(|x| column(&out, x)).sum::<f32>() / 24.0;
    let glass_far = (x0 + 24..x0 + 40).map(|x| column(&out, x)).sum::<f32>() / 16.0;
    // Glass level varies with the stripes: compare stripe-aligned columns.
    let mut worst = 0.0f32;
    for d in 1..=20u32 {
        let r = column(&out, x0 - d) / room_far - 1.0;
        worst = worst.max(r.abs());
    }
    let mut worst_glass = 0.0f32;
    for d in 0..20u32 {
        let x = x0 + d;
        let far = column(&out, x + 24) ;
        worst_glass = worst_glass.max((column(&out, x) / far - 1.0).abs());
    }
    eprintln!("halo: room {:.1} %, glass {:.1} % (far room {room_far:.4}, glass {glass_far:.4})", worst * 100.0, worst_glass * 100.0);
    assert!(worst < 0.03, "halo on the room side: {worst}");
    assert!(worst_glass < 0.03, "halo on the glass side: {worst_glass}");
}
