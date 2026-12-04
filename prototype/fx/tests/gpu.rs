//! Checks on a real GPU. Skipped (with a note) on machines without one.
//!
//! All tests share one device and take turns: creating several DirectX 12
//! devices from parallel test threads crashed the process on the test machine.

use fx::util::Headless;
use std::sync::{Mutex, MutexGuard, OnceLock};
use fx::{GpuTimer, HDR_FORMAT, Inputs, PostFx, Settings, Tonemap};
use half::f16;

const OUTPUT: wgpu::TextureFormat = wgpu::TextureFormat::Rgba8UnormSrgb;

static GPU: OnceLock<Option<Headless>> = OnceLock::new();
static TURN: Mutex<()> = Mutex::new(());

/// The shared device, plus the guard that keeps other tests off it.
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

/// Upload a linear RGB image (alpha 1) as the HDR input.
fn hdr_input(gpu: &Headless, width: u32, height: u32, pixel: impl Fn(u32, u32) -> [f32; 3]) -> wgpu::Texture {
    let texture = gpu.texture(
        "hdr",
        width,
        height,
        HDR_FORMAT,
        wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST,
    );
    let mut data = Vec::with_capacity((width * height * 8) as usize);
    for y in 0..height {
        for x in 0..width {
            let [r, g, b] = pixel(x, y);
            for v in [r, g, b, 1.0] {
                data.extend_from_slice(&f16::from_f32(v).to_bits().to_le_bytes());
            }
        }
    }
    gpu.queue.write_texture(
        texture.as_image_copy(),
        &data,
        wgpu::TexelCopyBufferLayout {
            offset: 0,
            bytes_per_row: Some(width * 8),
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

/// Run the chain once and read the sRGB output back.
fn process(gpu: &Headless, input: &wgpu::Texture, settings: &Settings, timer: Option<&mut GpuTimer>) -> Vec<u8> {
    let (width, height) = (input.width(), input.height());
    let output = gpu.texture(
        "out",
        width,
        height,
        OUTPUT,
        wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::COPY_SRC,
    );
    let mut fx = PostFx::new(&gpu.device, OUTPUT);
    let mut encoder = gpu.device.create_command_encoder(&Default::default());
    let color = input.create_view(&Default::default());
    let out_view = output.create_view(&Default::default());
    let inputs = Inputs {
        color: &color,
        mask_id: None,
        depth: None,
        ao: None,
        velocity: None,
        width,
        height,
    };
    match timer {
        Some(timer) => {
            fx.encode(&gpu.device, &gpu.queue, &mut encoder, &inputs, &out_view, settings, Some(timer));
            timer.resolve(&mut encoder);
            gpu.queue.submit([encoder.finish()]);
            timer.after_submit();
            gpu.wait().unwrap();
            timer.collect();
        }
        None => {
            fx.encode(&gpu.device, &gpu.queue, &mut encoder, &inputs, &out_view, settings, None);
            gpu.queue.submit([encoder.finish()]);
        }
    }
    gpu.read_rgba8(&output).unwrap()
}

fn plain() -> Settings {
    let mut settings = Settings {
        tonemap: Tonemap::None,
        // The lamps' glow is on by default; these tests want none.
        glow: false,
        ..Settings::default()
    };
    // Nor the automatic exposure and white balance (tests/grade.rs).
    settings.auto_grade_off();
    settings
}

#[test]
fn glow_spreads_only_hdr_and_keeps_dim_pixels() {
    let Some((_turn, gpu)) = gpu() else { return };
    // A bright bulb and, far from it, a dim grey patch.
    let input = hdr_input(gpu, 128, 64, |x, y| {
        if (x, y) == (32, 32) {
            [40.0; 3]
        } else if x >= 96 {
            [0.5; 3]
        } else {
            [0.0; 3]
        }
    });
    let glow = Settings { glow: true, glow_intensity: 0.15, glow_threshold: 1.5, ..plain() };
    let on = process(gpu, &input, &glow, None);
    let off = process(gpu, &input, &plain(), None);
    assert!(red_at(&on, 128, 36, 32) > 0, "no glow 4 px from the bulb");
    // The dim patch (below the threshold) and the black far away stay.
    assert_eq!(red_at(&on, 128, 110, 32), red_at(&off, 128, 110, 32));
    assert_eq!(red_at(&on, 128, 70, 10), 0);
}

fn red_at(rgba: &[u8], width: u32, x: u32, y: u32) -> u8 {
    rgba[((y * width + x) * 4) as usize]
}

#[test]
fn no_tone_map_matches_an_8bit_srgb_target() {
    let Some((_turn, gpu)) = gpu() else { return };
    // 0.5 linear is 188 in sRGB; 0.2 is 124; values above 1 clamp to 255.
    let input = hdr_input(gpu, 16, 4, |x, _| match x / 4 {
        0 => [0.5; 3],
        1 => [0.2; 3],
        2 => [3.0; 3],
        _ => [0.0; 3],
    });
    let out = process(gpu, &input, &plain(), None);
    for (x, expected) in [(1, 188), (5, 124), (9, 255), (13, 0)] {
        let got = red_at(&out, 16, x, 1);
        assert!(got.abs_diff(expected) <= 1, "x={x}: {got} != {expected}");
        assert_eq!(out[((16 + x) * 4 + 3) as usize], 255, "alpha");
    }
}

#[test]
fn exposure_scales_by_powers_of_two() {
    let Some((_turn, gpu)) = gpu() else { return };
    let input = hdr_input(gpu, 8, 8, |_, _| [0.25; 3]);
    let settings = Settings { exposure_ev: 1.0, ..plain() };
    let out = process(gpu, &input, &settings, None);
    // 0.25 * 2 = 0.5 -> 188.
    assert!(red_at(&out, 8, 4, 4).abs_diff(188) <= 1);
}

#[test]
fn tone_maps_keep_order_and_compress_highlights() {
    let Some((_turn, gpu)) = gpu() else { return };
    let input = hdr_input(gpu, 32, 1, |x, _| [x as f32 * 0.25; 3]);
    for tonemap in [Tonemap::Neutral, Tonemap::Aces, Tonemap::Agx] {
        let out = process(gpu, &input, &Settings { tonemap, ..plain() }, None);
        let row: Vec<u8> = (0..32).map(|x| red_at(&out, 32, x, 0)).collect();
        assert!(row.windows(2).all(|w| w[0] <= w[1]), "{tonemap:?} not monotonic: {row:?}");
        // 2.0 (x = 8) must not clip to white the way a plain clamp does.
        assert!(row[8] < 255, "{tonemap:?} clips 2.0: {row:?}");
        assert!(row[31] > 200, "{tonemap:?} too dark at 7.75: {row:?}");
    }
}

#[test]
fn neutral_keeps_mid_tones_close() {
    let Some((_turn, gpu)) = gpu() else { return };
    // PBR Neutral subtracts a 0.04 toe offset, then leaves colours below
    // ~0.76 alone: 0.5 -> 0.46 (sRGB 181 instead of 188).
    let input = hdr_input(gpu, 4, 4, |_, _| [0.5; 3]);
    let out = process(gpu, &input, &Settings { tonemap: Tonemap::Neutral, ..plain() }, None);
    assert!(red_at(&out, 4, 1, 1).abs_diff(181) <= 1, "{}", red_at(&out, 4, 1, 1));
}

#[test]
fn bloom_spreads_a_bright_point_and_off_leaves_it_alone() {
    let Some((_turn, gpu)) = gpu() else { return };
    let input = hdr_input(gpu, 128, 128, |x, y| if (x, y) == (64, 64) { [200.0; 3] } else { [0.0; 3] });
    let off = process(gpu, &input, &plain(), None);
    assert_eq!(red_at(&off, 128, 72, 64), 0);
    let on = process(gpu, &input, &Settings { bloom: true, ..plain() }, None);
    assert!(red_at(&on, 128, 72, 64) > 0, "no glow 8 px away");
    assert!(red_at(&on, 128, 72, 64) >= red_at(&on, 128, 90, 64), "glow should fall off");
    assert_eq!(red_at(&on, 128, 64, 64), 255);
}

#[test]
fn bloom_threshold_ignores_dim_pixels() {
    let Some((_turn, gpu)) = gpu() else { return };
    let input = hdr_input(gpu, 64, 64, |x, y| if (x, y) == (32, 32) { [0.4; 3] } else { [0.0; 3] });
    let on = process(gpu, &input, &Settings { bloom: true, bloom_intensity: 1.0, ..plain() }, None);
    assert_eq!(red_at(&on, 64, 36, 32), 0, "a 0.4 pixel is below the 1.0 threshold");
}

#[test]
fn fxaa_softens_a_stair_step_and_keeps_flat_areas() {
    let Some((_turn, gpu)) = gpu() else { return };
    // Hard shallow diagonal: white below the line y = x / 4.
    let input = hdr_input(gpu, 64, 32, |x, y| if y * 4 > x { [1.0; 3] } else { [0.0; 3] });
    let off = process(gpu, &input, &plain(), None);
    let on = process(gpu, &input, &Settings { fxaa: true, ..plain() }, None);
    let in_between = |img: &[u8]| (0..64 * 32).filter(|i| (5..250).contains(&img[i * 4])).count();
    assert_eq!(in_between(&off), 0);
    assert!(in_between(&on) > 20, "FXAA left the edge hard: {}", in_between(&on));
    // Far from the edge nothing changes.
    assert_eq!(red_at(&on, 64, 60, 2), 0);
    assert_eq!(red_at(&on, 64, 2, 30), 255);
}

#[test]
fn timer_reports_each_pass_or_na() {
    let Some((_turn, gpu)) = gpu() else { return };
    let input = hdr_input(gpu, 256, 256, |x, _| [x as f32 / 64.0; 3]);
    let mut timer = GpuTimer::new(&gpu.device, &gpu.queue, 8);
    let settings = Settings { bloom: true, fxaa: true, ..plain() };
    process(gpu, &input, &settings, Some(&mut timer));
    let names: Vec<&str> = timer.latest().iter().map(|t| t.name).collect();
    assert_eq!(names, ["bloom down", "bloom up", "composite", "fxaa"]);
    for timing in timer.latest() {
        match timing.ms {
            Some(ms) => assert!(timer.supported() && (0.0..100.0).contains(&ms), "{timing:?}"),
            None => assert!(!timer.supported(), "{timing:?}"),
        }
        assert!(!timing.display().is_empty());
    }
}

#[test]
fn timer_without_the_feature_says_na() {
    let Some((_turn, gpu)) = gpu() else { return };
    // A second device without TIMESTAMP_QUERY.
    let (device, queue) = pollster::block_on(gpu.adapter.request_device(&wgpu::DeviceDescriptor::default())).unwrap();
    let mut timer = GpuTimer::new(&device, &queue, 4);
    assert!(!timer.supported());
    let scope = timer.begin("composite");
    assert!(scope.is_none() && timer.writes(scope, true, true).is_none());
    let mut encoder = device.create_command_encoder(&Default::default());
    timer.resolve(&mut encoder);
    queue.submit([encoder.finish()]);
    timer.after_submit();
    timer.collect();
    assert_eq!(timer.latest().len(), 1);
    assert_eq!(timer.latest()[0].display(), "n/a");
}
