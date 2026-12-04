//! Every lazily made compute pipeline of the window path builds and runs on
//! the window's backend (Direct3D 12 with DXC on Windows, where naga's HLSL
//! output is what fails; the other tests run on wgpu's default, Vulkan):
//! a small room of feature props with a window, a lamp and a glass pane,
//! drawn with the window's picture settings (`render::window_fx`: SSAO,
//! screen-space / ray-traced GI and its filter, reflections, ray tracing,
//! glow, sky) in each GI mode, forward and deferred, two frames each.
//! Skipped without a GPU.

use glam::Vec3;
use yugodo::camera::{Subject, View};
use yugodo::feature::{self, Part};
use yugodo::light::Lighting;
use yugodo::render::{Gpu, GpuModel};

fn part(json: &str) -> Part {
    serde_json::from_str(json).unwrap()
}

#[test]
fn window_pipelines_build_on_the_window_backend() {
    if cfg!(windows) && std::env::var_os("WGPU_BACKEND").is_none() {
        // SAFETY: set before any thread of this test binary reads it (this
        // is the only test here).
        unsafe { std::env::set_var("WGPU_BACKEND", "dx12") };
    }
    let mut gpu = match Gpu::new() {
        Ok(gpu) => gpu,
        Err(error) if !error.starts_with("no usable GPU adapter") => panic!("GPU setup failed: {error}"),
        Err(error) => {
            eprintln!("SKIP: no usable GPU ({error})");
            return;
        }
    };
    let parts = [
        // Floor, back wall with a window opening, ceiling, a side wall.
        r##"{"shape":"box","size":[6,0.1,6],"pos":[0,-0.05,0],"color":"#B08A60","material":"wood"}"##,
        r##"{"shape":"box","size":[2,3,0.1],"pos":[-2,1.5,-3],"color":"#E8E6E1"}"##,
        r##"{"shape":"box","size":[2,3,0.1],"pos":[2,1.5,-3],"color":"#E8E6E1"}"##,
        r##"{"shape":"box","size":[2,0.8,0.1],"pos":[0,0.4,-3],"color":"#E8E6E1"}"##,
        r##"{"shape":"box","size":[2,0.6,0.1],"pos":[0,2.7,-3],"color":"#E8E6E1"}"##,
        r##"{"shape":"box","size":[2,1.6,0.02],"pos":[0,1.6,-3],"color":"#DDEEFF","material":"glass_clear","cast_shadow":false}"##,
        r##"{"shape":"box","size":[6,0.1,6],"pos":[0,3.05,0],"color":"#F0F0F0","material":"plaster"}"##,
        r##"{"shape":"box","size":[0.1,3,6],"pos":[-3,1.5,0],"color":"#E8E6E1","shading":"toon"}"##,
        // A street outside, a chrome ball, a lamp.
        r##"{"shape":"box","size":[20,0.1,10],"pos":[0,-0.1,-9],"color":"#707070","material":"concrete"}"##,
        r##"{"shape":"sphere","size":[0.5,0.5,0.5],"pos":[1,0.25,0],"color":"#FFFFFF","material":"chrome"}"##,
        r##"{"shape":"sphere","size":[0.2,0.2,0.2],"pos":[0,2.6,0],"color":"#FFF0D0","emissive":"#FFE0B0","emissive_strength":4,"cast_shadow":false,"light":{"type":"point","color":"#FFE0B0","intensity":3,"range":5,"shadows":true}}"##,
    ];
    let prop: feature::Prop = serde_json::from_value(serde_json::json!({
        "id": "room",
        "parts": parts.iter().map(|p| serde_json::to_value(part(p)).unwrap()).collect::<Vec<_>>(),
    }))
    .unwrap();
    let params = feature::Params::default();
    let mut models = Vec::new();
    let mut lamps = Vec::new();
    for (group, bytes) in feature::prop_groups(&prop) {
        let mut source = feature::group_model(&bytes, &group).unwrap();
        yugodo::merge::merge_static_draws(&mut source);
        let gm = gpu.upload_scene(&source).unwrap();
        if feature::group_pbr(&prop, &group) {
            gpu.shade_prop_pbr(&gm);
        }
        let m = feature::group_matrix(&prop, &group, &params, None, |_| None);
        gpu.place_at(&gm, m);
        lamps.extend(feature::group_lamp_list(&prop, &group, &params, m));
        models.push(gm);
    }
    gpu.set_lamps(lamps);
    let refs: Vec<&GpuModel> = models.iter().collect();
    let subject = Subject { min: Vec3::new(-3.0, 0.0, -3.0), max: Vec3::new(3.0, 3.0, 3.0), head: None, eyes: None };
    let light = Lighting::from_direction([0.3, 0.6, -0.7]).unwrap();
    let view = View { pitch_degrees: 5.0, distance: 0.6, ..View::default() };
    gpu.set_screen_gi_warmup(0);
    for renderer in [0.0, 1.0] {
        for gi_mode in 0..fx::settings::GiMode::ALL.len() {
            let mut post = yugodo::render::window_fx();
            post.set("renderer", renderer);
            post.set("gi_mode", gi_mode as f64);
            for frame in 0..2 {
                gpu.render_scene(&refs, &subject, &view, &light, 320, 200, [40, 40, 40], 4, &post)
                    .unwrap_or_else(|e| panic!("renderer {renderer}, gi_mode {gi_mode}, frame {frame}: {e}"));
            }
            // And the debug views that read the GI channels.
            for name in ["indirect", "ao"] {
                gpu.debug_view = yugodo::debug_view::index(name).unwrap_or(0);
                gpu.render_scene(&refs, &subject, &view, &light, 320, 200, [40, 40, 40], 4, &post)
                    .unwrap_or_else(|e| panic!("renderer {renderer}, gi_mode {gi_mode}, view {name}: {e}"));
                gpu.debug_view = 0;
            }
        }
        // The grade (fx::grade): metering, the composite with every part
        // of it on, and the bloom pass that reads the metered exposure.
        let mut post = yugodo::render::window_fx();
        post.set("renderer", renderer);
        post.set("gi_mode", 0.0);
        let draw = |gpu: &mut Gpu, post: &fx::Settings, what: &str| {
            let mut frame = None;
            for _ in 0..2 {
                frame = Some(
                    gpu.render_scene(&refs, &subject, &view, &light, 320, 200, [40, 40, 40], 4, post)
                        .unwrap_or_else(|e| panic!("renderer {renderer}, {what}: {e}")),
                );
            }
            frame.unwrap().rgb
        };
        // Single pictures do not meter unless asked: the plain picture.
        let plain = draw(&mut gpu, &post, "not metered");
        gpu.auto_grade = true;
        let graded = draw(&mut gpu, &post, "auto grade");
        // The ungraded view bypasses the whole grade. Checked on a picture
        // that does not change from frame to frame by itself (no bounced
        // light, ray tracing or reflections accumulating: with those two
        // pictures of the same thing already differ by several codes), with
        // every part of the grade switched on: the same picture as with the
        // grade off, as far as two pictures of it are the same at all.
        let mut still = yugodo::render::plain_fx();
        still.set("renderer", renderer);
        let worst = |a: &[u8], b: &[u8]| a.iter().zip(b).map(|(a, b)| a.abs_diff(*b)).max().unwrap();
        gpu.auto_grade = false;
        let first = draw(&mut gpu, &still, "still picture");
        let mut still_graded = still.clone();
        for (key, value) in [("auto_wb", 1.0), ("auto_exposure", 1.0), ("highlight_protect", 1.0), ("shadow_lift", 1.0), ("wb_temperature", 4000.0), ("contrast", 1.3), ("saturation", 0.5), ("vignette", 0.5)] {
            assert!(still_graded.set(key, value), "{key}");
        }
        gpu.auto_grade = true;
        let changed = draw(&mut gpu, &still_graded, "still picture, graded");
        assert!(worst(&first, &changed) > 20, "renderer {renderer}: the grade changes nothing");
        gpu.debug_view = yugodo::debug_view::UNGRADED;
        let ungraded = draw(&mut gpu, &still_graded, "ungraded view");
        gpu.debug_view = 0;
        // Forward draws the same frame bit for bit every time: the ungraded
        // view is exactly the picture without the grade. (That the bypass
        // itself is bit-exact is fx's own test, on one fixed input.) The
        // deferred picture is never the same twice (TAA jitter, ray-traced
        // accumulation), so no pixel comparison there: on average over the
        // picture the ungraded view is where the picture without the grade
        // is, far from what the grade makes of it.
        let mean = |a: &[u8], b: &[u8]| a.iter().zip(b).map(|(a, b)| f64::from(a.abs_diff(*b))).sum::<f64>() / a.len() as f64;
        let (kept, graded_by) = (mean(&first, &ungraded), mean(&first, &changed));
        eprintln!("renderer {renderer}: ungraded differs by {} codes at most, {kept:.2} on average (the grade: {graded_by:.2})", worst(&first, &ungraded));
        if renderer < 0.5 {
            assert_eq!(worst(&first, &ungraded), 0, "forward: the ungraded view is not the picture without the grade");
        } else {
            assert!(kept * 5.0 < graded_by, "deferred: the ungraded view is {kept:.2} codes from the picture without the grade, the grade itself {graded_by:.2}");
        }
        let stats = |rgb: &[u8]| {
            let (mut luma, mut warm, mut clipped) = (0.0, 0.0, 0);
            for p in rgb.chunks_exact(3) {
                let y = (0.2126 * f64::from(p[0]) + 0.7152 * f64::from(p[1]) + 0.0722 * f64::from(p[2])) / 255.0;
                luma += y;
                warm += f64::from(p[0]) - f64::from(p[2]);
                clipped += u32::from(y > 0.985);
            }
            let n = (rgb.len() / 3) as f64;
            (luma / n, warm / n, f64::from(clipped) / n)
        };
        let (plain_luma, plain_warm, _) = stats(&plain);
        let (luma, warm, clipped) = stats(&graded);
        eprintln!("renderer {renderer}: luma {plain_luma:.3} -> {luma:.3}, R-B {plain_warm:.1} -> {warm:.1}, clipped {:.2} %", clipped * 100.0);
        assert!((0.25..=0.6).contains(&luma), "renderer {renderer}: mean luma {luma} after the automatic exposure (was {plain_luma})");
        assert!(warm.abs() < plain_warm.abs().max(4.0), "renderer {renderer}: the colour cast grew: {plain_warm} -> {warm}");
        assert!(clipped < 0.02, "renderer {renderer}: {clipped} of the picture clips");
        // Every other part of the grade, and bloom on the metered exposure.
        for (key, value) in [
            ("wb_temperature", 5200.0),
            ("wb_tint", 0.1),
            ("wb_characters", 0.3),
            ("highlight_protect", 1.0),
            ("outdoor_ev", -0.5),
            ("exposure_compensation", 0.3),
            ("contrast", 1.15),
            ("saturation", 1.1),
            ("vibrance", 0.3),
            ("vignette", 0.3),
            ("sharpen", 0.5),
            ("bloom", 1.0),
            ("fxaa", 1.0),
        ] {
            assert!(post.set(key, value), "{key}");
        }
        let all = draw(&mut gpu, &post, "every grade setting");
        assert_ne!(all, graded);
        gpu.auto_grade = false;
    }
}
