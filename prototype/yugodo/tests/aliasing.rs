//! Stair-stepping (aliasing) of ray-traced sun shadow edges seen at an
//! angle, the way the window-grid sunlight lies on the live room's floor.
//!
//! A grid of thin bars 2 m above a floor casts the sun's shadow; the camera
//! looks down at it turned 17° so the shadow edges run slanted across the
//! pixels. Each renderer draws 32 frames (TAA settles), then the 50 % line
//! of one bar's shadow edge is found along many rows (luma read bilinearly,
//! so the measure itself does not step with the pixels) and compared with
//! its own 9-row moving average: the rms of what is left is the
//! stair-stepping, in output pixels. The "Direct" render debug channel is
//! measured too (its values accumulate over frames like the picture's).
//! Pictures go to `target/out/aliasing-*.png`.
//!
//! `cargo test --test aliasing -- --nocapture`

use std::path::{Path, PathBuf};

use glam::{Mat4, Vec3, Vec4};
use yugodo::camera::{self, Subject, View};
use yugodo::feature::{self, Feature};
use yugodo::light::Lighting;
use yugodo::render::{Frame, Gpu, GpuModel};

const SIZE: (u32, u32) = (960, 640);

fn here() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).to_path_buf()
}

fn luma(frame: &Frame, x: usize, y: usize) -> f32 {
    let i = (y * frame.width as usize + x) * 3;
    0.2126 * frame.rgb[i] as f32 + 0.7152 * frame.rgb[i + 1] as f32 + 0.0722 * frame.rgb[i + 2] as f32
}

/// Luma at a fractional pixel position (pixel centres at i + 0.5).
fn bilinear(frame: &Frame, x: f32, y: f32) -> f32 {
    let (w, h) = (frame.width as usize, frame.height as usize);
    let (fx, fy) = (x - 0.5, y - 0.5);
    let (x0, y0) = (fx.floor().clamp(0.0, (w - 2) as f32), fy.floor().clamp(0.0, (h - 2) as f32));
    let (tx, ty) = ((fx - x0).clamp(0.0, 1.0), (fy - y0).clamp(0.0, 1.0));
    let (x0, y0) = (x0 as usize, y0 as usize);
    let top = luma(frame, x0, y0) * (1.0 - tx) + luma(frame, x0 + 1, y0) * tx;
    let bottom = luma(frame, x0, y0 + 1) * (1.0 - tx) + luma(frame, x0 + 1, y0 + 1) * tx;
    top * (1.0 - ty) + bottom * ty
}

/// Stair-stepping of an edge traced row by row (`points`: row's y, the
/// edge's x, in pixels): the rms of x minus its 9-row moving average, so the
/// slow bend of a penumbra that widens along the edge does not count, only
/// the steps a few pixels long. The 12 rows at each end (near the cross
/// bars' shadows) are left out.
fn stair_rms(points: &[(f32, f32)]) -> f32 {
    let inner = &points[12.min(points.len())..points.len().saturating_sub(12)];
    const K: usize = 9;
    if inner.len() <= K {
        return f32::NAN;
    }
    let high: Vec<f32> = inner
        .windows(K)
        .map(|w| w[K / 2].1 - w.iter().map(|p| p.1).sum::<f32>() / K as f32)
        .collect();
    let mean = high.iter().sum::<f32>() / high.len() as f32;
    (high.iter().map(|h| (h - mean).powi(2)).sum::<f32>() / high.len() as f32).sqrt()
}

#[test]
fn slanted_sun_shadow_edges_do_not_stair_step() {
    let mut gpu = match Gpu::new() {
        Ok(gpu) => gpu,
        Err(e) if e.starts_with("no usable GPU adapter") => {
            eprintln!("SKIP: {e}");
            return;
        }
        Err(e) => panic!("GPU setup failed: {e}"),
    };
    if !gpu.ray_query {
        eprintln!("SKIP: no ray query");
        return;
    }
    gpu.set_screen_gi_warmup(0);
    let mut parts = vec![r##"{"shape":"box","size":[8,0.02,8],"pos":[0,-0.01,0],"color":"#c0c0c0","roughness":0.9}"##.to_string()];
    for i in 0..4 {
        let x = -0.45 + i as f32 * 0.3;
        parts.push(format!(r##"{{"shape":"box","size":[0.04,0.04,1.2],"pos":[{x:.3},2.0,0],"color":"#404040","roughness":0.9}}"##));
        parts.push(format!(r##"{{"shape":"box","size":[1.2,0.04,0.04],"pos":[0,2.0,{x:.3}],"color":"#404040","roughness":0.9}}"##));
    }
    let json = format!(r##"{{"id":"grid","title":"grid","icon":"測","props":[{{"id":"p","parts":[{}]}}]}}"##, parts.join(","));
    let f: Feature = serde_json::from_str(&json).unwrap();
    f.validate().unwrap();
    let models: Vec<GpuModel> = feature::prop_groups(&f.props[0])
        .into_iter()
        .map(|(g, bytes)| gpu.upload_scene(&feature::group_model(&bytes, &g).unwrap()).unwrap())
        .collect();
    for m in &models {
        gpu.place_at(m, Mat4::IDENTITY);
        gpu.shade_prop_pbr(m);
    }
    let refs: Vec<&GpuModel> = models.iter().collect();
    let elevation = 38f32.to_radians();
    let light = Lighting::from_direction(Vec3::new(0.0, elevation.sin(), elevation.cos()).to_array()).unwrap();
    let centre = Vec3::new(0.0, 0.0, -2.0 / elevation.tan());
    let subject = Subject { min: centre - Vec3::new(0.5, 0.0, 0.5), max: centre + Vec3::new(0.5, 0.05, 0.5), head: None, eyes: None };
    let view = View { pitch_degrees: 60.0, yaw_degrees: 17.0, ..View::default() };
    let cam = camera::camera(&subject, &view, SIZE.0, SIZE.1).unwrap();
    let to_pixel = |p: Vec3| {
        let c = cam.view_proj * Vec4::new(p.x, p.y, p.z, 1.0);
        ((c.x / c.w * 0.5 + 0.5) * SIZE.0 as f32, (0.5 - c.y / c.w * 0.5) * SIZE.1 as f32)
    };
    let out = here().join("target/out");
    std::fs::create_dir_all(&out).unwrap();
    let mut report = Vec::new();
    let mut failures = Vec::new();
    let direct = yugodo::debug_view::index("direct").unwrap();
    let cases = [
        ("forward", false, 1.0f32, false, 0),
        ("deferred-0.85", true, 0.85, true, 0),
        ("deferred-1.0", true, 1.0, false, 0),
        // The "Direct" debug channel, as the window shows it.
        ("deferred-0.85-direct", true, 0.85, true, direct),
    ];
    for (name, deferred, scale, upscale, debug) in cases {
        gpu.debug_view = debug;
        let mut post = yugodo::render::window_fx();
        post.deferred = deferred;
        post.render_scale = scale;
        post.upscale = upscale;
        let mut frame = None;
        for _ in 0..32 {
            frame = Some(gpu.render_scene(&refs, &subject, &view, &light, SIZE.0, SIZE.1, [30, 30, 30], 4, &post).unwrap());
        }
        let frame = frame.unwrap();
        std::fs::write(out.join(format!("aliasing-{name}.png")), yugodo::render::encode_png(&frame).unwrap()).unwrap();
        // The bar along z at x = -0.15: its shadow's left edge (near x = -0.17),
        // found across x in world space on rows 1.5 mm apart along z,
        // between the cross bars' shadows (at centre.z - 0.15 and + 0.15).
        let mut points = Vec::new();
        for row in 0..120 {
            let z = centre.z - 0.09 + row as f32 * 0.0015;
            let xs: Vec<f32> = (0..=400).map(|i| -0.26 + i as f32 * 0.0003).collect();
            let v: Vec<f32> = xs.iter().map(|&x| {
                let (px, py) = to_pixel(Vec3::new(x, 0.0, z));
                bilinear(&frame, px, py)
            }).collect();
            let lit = v[..20].iter().sum::<f32>() / 20.0;
            let dark = v.iter().cloned().fold(f32::MAX, f32::min);
            if lit - dark < 40.0 {
                continue;
            }
            let half = dark + (lit - dark) * 0.5;
            let Some(i) = v.iter().position(|&y| y < half) else { continue };
            let x = xs[i];
            let (px, py) = to_pixel(Vec3::new(x, 0.0, z));
            points.push((py, px));
        }
        let stair = stair_rms(&points);
        let csv: String = points.iter().map(|(y, x)| format!("{y:.3},{x:.3}
")).collect();
        std::fs::write(out.join(format!("aliasing-{name}.csv")), csv).unwrap();
        report.push(format!("{name}: {} rows, stair-stepping rms {stair:.3} px", points.len()));
        // Forward's 4× MSAA smooths geometry, not shadows: reported only
        // (about 0.3 px). Deferred's TAA: about 0.1 px. The Direct channel
        // was 0.78 px before its values accumulated over frames, 0.22 after.
        let limit = match (deferred, debug) {
            (false, _) => f32::INFINITY,
            (true, 0) => 0.2,
            (true, _) => 0.35,
        };
        if points.len() < 60 {
            failures.push(format!("{name}: only {} rows found the edge", points.len()));
        } else if !(stair <= limit) {
            failures.push(format!("{name}: stair-stepping {stair:.3} px (limit {limit})"));
        }
    }
    for line in &report {
        eprintln!("{line}");
    }
    assert!(failures.is_empty(), "{failures:?}");
}
