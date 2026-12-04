//! Sheer curtain cloth (`material: "sheer"`): a room with a window in the
//! back wall, the sun behind it, and a sheer hanging inside over the left
//! half of the window (the right half is clear).
//!
//! - The sun's patch on the floor behind the sheer is weaker (about the
//!   cloth's transmission times its colour) and its edge is several times
//!   wider than the clear patch's (the cloth spreads the light), in the
//!   forward and the deferred renderer alike.
//! - The cloth's room side glows where the sun is on its back, and is
//!   brighter than the same cloth with `transmission` 0.
//! - Baked light (`gi_bake`): the room near the window is brighter with the
//!   sheer than with a blackout cloth, and darker than with no curtain.
//!
//! Pictures go to `target/out/sheer-*.png`. Skipped without a GPU or
//! without ray query.

use std::path::{Path, PathBuf};

use glam::{Mat4, Vec3, Vec4};
use yugodo::camera::{self, Subject, View};
use yugodo::feature::{self, Feature};
use yugodo::gi_bake::{GiGroup, GiInputs};
use yugodo::light::Lighting;
use yugodo::render::{Frame, Gpu, GpuModel};

fn here() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).to_path_buf()
}

/// The cloth's colour (sRGB) and what passes of the light on it.
const CLOTH: &str = "#F2EEE6";
const TRANSMISSION: f32 = 0.55;

/// Back wall at z = -1.5 (10 cm thick) with an opening x -1..1, y 0.8..1.8
/// behind clear glass. `curtain`: the part hanging at z = -1.35 over
/// x -1.3..0, y 0.3..2.2 (empty: no curtain).
/// A wall stands 6 m outside (something to see through the cloth).
fn room(curtain: &str) -> Feature {
    room_with(curtain, true)
}

/// [`room`]; `outside`: with the wall outside (pictures) or without (bakes:
/// the fine probe grid covers props near the origin only).
fn room_with(curtain: &str, outside: bool) -> Feature {
    let json = format!(
        r##"{{
  "id": "sheer-room", "title": "sheer test", "icon": "測",
  "props": [{{
    "id": "room",
    "parts": [
      {{"shape": "box", "size": [5, 0.02, 5], "pos": [0, -0.01, 0.5], "color": "#b8b8b8"}},
      {{"shape": "box", "size": [5, 0.05, 5], "pos": [0, 2.425, 0.5], "color": "#d0d0d0", "camera": false}},
      {{"shape": "box", "size": [5, 0.8, 0.1], "pos": [0, 0.4, -1.55], "color": "#c8c8c8"}},
      {{"shape": "box", "size": [5, 0.6, 0.1], "pos": [0, 2.1, -1.55], "color": "#c8c8c8"}},
      {{"shape": "box", "size": [1.5, 1.0, 0.1], "pos": [-1.75, 1.3, -1.55], "color": "#c8c8c8"}},
      {{"shape": "box", "size": [1.5, 1.0, 0.1], "pos": [1.75, 1.3, -1.55], "color": "#c8c8c8"}},
      {{"shape": "box", "size": [0.1, 2.4, 5], "pos": [-2.5, 1.2, 0.5], "color": "#c8c8c8"}},
      {{"shape": "box", "size": [0.1, 2.4, 5], "pos": [2.5, 1.2, 0.5], "color": "#c8c8c8"}},
      {{"shape": "box", "size": [5, 2.4, 0.1], "pos": [0, 1.2, 3.05], "color": "#c8c8c8", "camera": false}},
      {{"shape": "box", "size": [14, 3.0, 0.1], "pos": [0, 1.5, -8.0], "color": "#8fa3b8"}},
      {{"shape": "box", "size": [2.0, 1.0, 0.01], "pos": [0, 1.3, -1.6], "color": "#ddeeff", "material": "glass_clear"}}
      {curtain}
    ]
  }}]
}}"##
    );
    let mut f: Feature = serde_json::from_str(&json).unwrap();
    f.validate().unwrap();
    if !outside {
        f.props[0].parts.retain(|p| p.pos[2] > -7.0);
    }
    f
}

fn sheer(transmission: f32) -> String {
    format!(r##", {{"shape": "box", "size": [1.3, 1.9, 0.004], "pos": [-0.65, 1.25, -1.35], "color": "{CLOTH}", "material": "sheer", "transmission": {transmission}}}"##)
}

/// The same cloth over the whole window, flat against the wall (no light
/// gets around it).
fn sheer_across(transmission: f32) -> String {
    format!(r##", {{"shape": "box", "size": [2.6, 1.9, 0.004], "pos": [0, 1.25, -1.49], "color": "{CLOTH}", "material": "sheer", "transmission": {transmission}}}"##)
}

fn gpu() -> Option<Gpu> {
    let gpu = match Gpu::new() {
        Ok(gpu) => gpu,
        Err(error) if !error.starts_with("no usable GPU adapter") => panic!("GPU setup failed: {error}"),
        Err(error) => {
            eprintln!("SKIP: no usable GPU ({error})");
            return None;
        }
    };
    if !gpu.ray_query {
        eprintln!("SKIP: no ray query");
        return None;
    }
    Some(gpu)
}

fn upload(gpu: &mut Gpu, f: &Feature) -> Vec<GpuModel> {
    feature::prop_groups(&f.props[0])
        .into_iter()
        .map(|(g, bytes)| {
            let source = feature::group_model(&bytes, &g).unwrap();
            let gm = gpu.upload_scene(&source).unwrap();
            gm.set_shadowless(feature::shadowless_draws(&source));
            gm.set_offstage(feature::offstage_draws(&source));
            gpu.place_at(&gm, Mat4::IDENTITY);
            gpu.shade_prop_pbr(&gm);
            gm
        })
        .collect()
}

const SIZE: (u32, u32) = (960, 640);

fn towards_sun() -> Vec3 {
    Vec3::new(0.0, 0.64, -0.73).normalize()
}

fn save(frame: &Frame, name: &str) {
    std::fs::create_dir_all(here().join("target/out")).unwrap();
    std::fs::write(here().join(format!("target/out/sheer-{name}.png")), yugodo::render::encode_png(frame).unwrap()).unwrap();
}

fn luma(frame: &Frame, x: usize, y: usize) -> f32 {
    let i = (y * frame.width as usize + x) * 3;
    0.2126 * frame.rgb[i] as f32 + 0.7152 * frame.rgb[i + 1] as f32 + 0.0722 * frame.rgb[i + 2] as f32
}

/// The "shadows" debug view's pixel (0-255) as the share of the light that
/// arrives (the view writes the share itself, with no display curve).
fn share(v: f32) -> f32 {
    (v / 255.0).clamp(0.0, 1.0)
}

/// 10-90 % width (m) of the edge in `profile` (values at `xs`), between its
/// low and high plateaus (means of the first and last eighth).
fn edge_width(xs: &[f32], profile: &[f32]) -> (f32, f32, f32) {
    let k = (profile.len() / 8).max(1);
    let a = profile[..k].iter().sum::<f32>() / k as f32;
    let b = profile[profile.len() - k..].iter().sum::<f32>() / k as f32;
    let level = |frac: f32| a + (b - a) * frac;
    let up = b > a;
    let cross = |frac: f32| {
        let l = level(frac);
        (1..profile.len())
            .find(|&i| if up { profile[i] >= l } else { profile[i] <= l })
            .map(|i| {
                let (p0, p1) = (profile[i - 1], profile[i]);
                let t = if (p1 - p0).abs() > 1e-6 { (l - p0) / (p1 - p0) } else { 0.0 };
                xs[i - 1] + (xs[i] - xs[i - 1]) * t.clamp(0.0, 1.0)
            })
            .unwrap_or(xs[0])
    };
    ((cross(0.9) - cross(0.1)).abs(), a, b)
}

struct Shot {
    /// Share of the sun that arrives on the floor (the "shadows" debug
    /// view, linear) along x at the patch's middle: (x, value).
    xs: Vec<f32>,
    seen: Vec<f32>,
    /// The final picture.
    picture: Frame,
}

/// Renders the room (`models`) with the forward or the deferred renderer:
/// the final picture and the sun's share on the floor.
fn shoot(gpu: &mut Gpu, models: &[GpuModel], deferred: bool, name: &str) -> Shot {
    let refs: Vec<&GpuModel> = models.iter().collect();
    let subject = Subject { min: Vec3::new(-1.6, 0.0, -1.5), max: Vec3::new(1.6, 1.6, 0.8), head: None, eyes: None };
    let view = View { pitch_degrees: 32.0, ..View::default() };
    let light = Lighting::from_direction(towards_sun().to_array()).unwrap();
    let cam = camera::camera(&subject, &view, SIZE.0, SIZE.1).unwrap();
    let mut post = yugodo::render::window_fx();
    post.deferred = deferred;
    post.ssao = false;
    post.gi = false;
    post.rt_gi = false;
    let render = |gpu: &mut Gpu, view_index: u32| {
        gpu.debug_view = view_index;
        let mut frame = None;
        for _ in 0..32 {
            frame = Some(gpu.render_scene(&refs, &subject, &view, &light, SIZE.0, SIZE.1, [30, 30, 30], 4, &post).unwrap());
        }
        gpu.debug_view = 0;
        frame.unwrap()
    };
    let picture = render(gpu, 0);
    let shadows = render(gpu, yugodo::debug_view::index("shadows").unwrap());
    save(&picture, &format!("{name}-final"));
    save(&shadows, &format!("{name}-sun"));
    // The window's middle height (y 1.3) lands on the floor here.
    let l = towards_sun();
    let z = -1.5 + 1.3 * (-l.z / l.y);
    let xs: Vec<f32> = (0..=320).map(|i| -1.9 + i as f32 * 0.0125).collect();
    let seen = xs
        .iter()
        .map(|&x| {
            let mut sum = 0.0;
            let mut n = 0.0;
            for dz in [-0.08f32, -0.04, 0.0, 0.04, 0.08] {
                let c = cam.view_proj * Vec4::new(x, 0.0, z + dz, 1.0);
                let px = ((c.x / c.w * 0.5 + 0.5) * SIZE.0 as f32) as i32;
                let py = ((0.5 - c.y / c.w * 0.5) * SIZE.1 as f32) as i32;
                if px >= 0 && py >= 0 && px < SIZE.0 as i32 && py < SIZE.1 as i32 {
                    sum += share(luma(&shadows, px as usize, py as usize));
                    n += 1.0;
                }
            }
            sum / f32::max(n, 1.0)
        })
        .collect();
    Shot { xs, seen, picture }
}

/// Mean luma of the picture around a world point.
fn at(frame: &Frame, world: Vec3) -> f32 {
    let subject = Subject { min: Vec3::new(-1.6, 0.0, -1.5), max: Vec3::new(1.6, 1.6, 0.8), head: None, eyes: None };
    let view = View { pitch_degrees: 32.0, ..View::default() };
    let cam = camera::camera(&subject, &view, SIZE.0, SIZE.1).unwrap();
    let c = cam.view_proj * world.extend(1.0);
    let px = ((c.x / c.w * 0.5 + 0.5) * SIZE.0 as f32) as i32;
    let py = ((0.5 - c.y / c.w * 0.5) * SIZE.1 as f32) as i32;
    let mut sum = 0.0;
    for dy in -3..=3 {
        for dx in -3..=3 {
            sum += luma(frame, (px + dx).clamp(0, SIZE.0 as i32 - 1) as usize, (py + dy).clamp(0, SIZE.1 as i32 - 1) as usize);
        }
    }
    sum / 49.0
}

fn slice(shot: &Shot, from: f32, to: f32) -> (Vec<f32>, Vec<f32>) {
    let keep: Vec<usize> = (0..shot.xs.len()).filter(|&i| shot.xs[i] >= from && shot.xs[i] <= to).collect();
    (keep.iter().map(|&i| shot.xs[i]).collect(), keep.iter().map(|&i| shot.seen[i]).collect())
}

#[test]
fn sun_through_a_sheer_is_weaker_and_soft_and_the_cloth_glows() {
    let Some(mut gpu) = gpu() else { return };
    gpu.set_screen_gi_warmup(0);
    let with_sheer = upload(&mut gpu, &room(&sheer(TRANSMISSION)));
    let blackout = upload(&mut gpu, &room(&sheer(0.0)));
    // What passes: the transmission times the cloth colour's brightness.
    let tint = feature::parse_color(CLOTH).unwrap().map(|c| c.powf(2.2));
    let expected = TRANSMISSION * (0.2126 * tint[0] + 0.7152 * tint[1] + 0.0722 * tint[2]);
    let mut results = Vec::new();
    for deferred in [false, true] {
        let name = if deferred { "deferred" } else { "forward" };
        let shot = shoot(&mut gpu, &with_sheer, deferred, name);
        let status = gpu.rt_status();
        assert!(status.sun && status.sheers > 0, "the sheer is not traced: {status:?}");
        // The clear half's outer edge (x = +1) and the sheer half's (x = -1).
        let (cx, cp) = slice(&shot, 0.5, 1.5);
        let (sx, sp) = slice(&shot, -1.6, -0.45);
        let (clear_width, clear_peak, clear_dark) = edge_width(&cx, &cp);
        let (sheer_width, sheer_dark, sheer_peak) = edge_width(&sx, &sp);
        eprintln!(
            "{name}: clear patch {clear_peak:.3} (shadow {clear_dark:.3}), edge 10-90 % {:.1} cm | behind the sheer {sheer_peak:.3} (shadow {sheer_dark:.3}), edge {:.1} cm | expected {expected:.3}",
            clear_width * 100.0,
            sheer_width * 100.0
        );
        assert!(clear_peak > 0.9 && clear_dark < 0.05, "{name}: the clear patch is not a full sun patch: {clear_peak} / {clear_dark}");
        assert!((sheer_peak / clear_peak - expected).abs() < 0.08, "{name}: behind the sheer {sheer_peak:.3}, expected about {expected:.3} of {clear_peak:.3}");
        assert!(sheer_dark < 0.05, "{name}: beside the sheer's patch {sheer_dark}");
        assert!(sheer_width >= 3.0 * clear_width.max(0.02), "{name}: the sheer's edge is {:.1} cm, the clear one {:.1} cm", sheer_width * 100.0, clear_width * 100.0);
        // The cloth's room side: where the sun is on its back (in front of
        // the window) against where the wall shades its back, and against
        // the blackout cloth at the same place.
        let dark = shoot(&mut gpu, &blackout, deferred, &format!("{name}-blackout"));
        let lit_back = at(&shot.picture, Vec3::new(-0.5, 1.3, -1.348));
        let shaded_back = at(&shot.picture, Vec3::new(-1.15, 1.3, -1.348));
        let lit_blackout = at(&dark.picture, Vec3::new(-0.5, 1.3, -1.348));
        eprintln!("{name}: cloth with the sun on its back {lit_back:.1}, with the wall behind {shaded_back:.1}, blackout cloth {lit_blackout:.1}");
        assert!(lit_back > shaded_back + 15.0, "{name}: no glow: {lit_back} vs {shaded_back}");
        assert!(lit_back > lit_blackout + 15.0, "{name}: not brighter than a blackout cloth: {lit_back} vs {lit_blackout}");
        // The blackout cloth lets nothing through.
        let (_, bp) = slice(&dark, -0.8, -0.3);
        let through = bp.iter().sum::<f32>() / bp.len() as f32;
        assert!(through < 0.05, "{name}: light behind a blackout cloth: {through}");
        results.push((sheer_peak, sheer_width, clear_width));
    }
    let (forward, deferred) = (results[0], results[1]);
    assert!((forward.0 - deferred.0).abs() < 0.06, "forward {:.3} and deferred {:.3} disagree behind the sheer", forward.0, deferred.0);
    assert!(deferred.1 > 0.6 * forward.1 && deferred.1 < 1.6 * forward.1, "edge behind the sheer: forward {:.1} cm, deferred {:.1} cm", forward.1 * 100.0, deferred.1 * 100.0);
}

/// Baked light near the window: sheer between blackout and no curtain.
#[test]
fn baked_light_passes_a_sheer() {
    if gpu().is_none() {
        return;
    }
    let towards = towards_sun();
    let bake = |curtain: &str| -> f32 {
        let f = room_with(curtain, false);
        let prop = &f.props[0];
        let groups: Vec<(String, Vec<u8>)> = feature::prop_groups(prop);
        let inputs = GiInputs {
            groups: groups.iter().map(|(g, _)| GiGroup { name: format!("sheer-room/room/{g}"), built_from: curtain, prop, group: g, matrix: Mat4::IDENTITY }).collect(),
            lamps: Vec::new(),
            sun_towards: towards,
            sun_color: Vec3::ONE,
            ambient: 0.3,
        };
        let (_, _, grids) = yugodo::gi_bake::bake_now(&inputs, 0).expect("bake");
        eprintln!("grids: {:?}", grids.iter().map(|g| (g.spacing, g.len())).collect::<Vec<_>>());
        // Mean irradiance on upward and room-facing surfaces in a box in
        // front of the window (the sun's own beam is not in the volume:
        // this is the sky's light and everything bounced or scattered).
        let mut sum = 0.0;
        let mut n = 0.0;
        for ix in 0..6 {
            for iy in 0..5 {
                for iz in 0..5 {
                    let p = Vec3::new(-1.0 + ix as f32 * 0.4, 0.3 + iy as f32 * 0.4, -1.1 + iz as f32 * 0.3);
                    for normal in [Vec3::Y, Vec3::NEG_Z, Vec3::Z] {
                        let e = grids[0].sample(p).irradiance(normal);
                        sum += 0.2126 * e.x + 0.7152 * e.y + 0.0722 * e.z;
                        n += 1.0;
                    }
                }
            }
        }
        sum / n
    };
    let none = bake("");
    let sheer_light = bake(&sheer_across(TRANSMISSION));
    let blackout = bake(&sheer_across(0.0));
    eprintln!("baked irradiance near the window: no curtain {none:.4}, sheer {sheer_light:.4}, blackout cloth {blackout:.4}");
    assert!(sheer_light > blackout * 1.5 + 0.005, "the sheer lets no more light in than a blackout cloth: {sheer_light} vs {blackout}");
    assert!(sheer_light < none * 0.92, "the sheer does not dim the daylight: {sheer_light} vs {none}");
}
