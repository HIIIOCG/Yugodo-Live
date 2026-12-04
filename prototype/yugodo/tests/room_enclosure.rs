//! `camera: false` parts (`feature::Part::camera`): a stage-set room (no
//! front wall, the ceiling only over the back half) with the sun in FRONT
//! of it, so the sun pours in through the open front. A second prop closes
//! the room with a front wall and the rest of the ceiling, both
//! `camera: false`: the camera still looks in through the hidden wall, the
//! sun no longer reaches the floor. Pictures go to
//! `target/out/room-enclosure-*.png`. Skipped without a GPU.

use std::path::{Path, PathBuf};

use glam::Vec3;
use yugodo::camera::{Subject, View};
use yugodo::feature::{self, Feature};
use yugodo::light::Lighting;
use yugodo::render::{Frame, Gpu, GpuModel};

fn here() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).to_path_buf()
}

/// Floor x -2..2, z -1.5..2.5; back wall (z -1.55) with a window; side
/// walls; the ceiling only over z -1.5..0.5; the front (z 2.5) open.
const ROOM: &str = r##"{
  "id": "stage-room", "title": "Stage room", "icon": "R",
  "props": [{
    "id": "room",
    "parts": [
      {"shape": "box", "size": [4, 0.02, 4], "pos": [0, -0.01, 0.5], "color": "#b8b8b8"},
      {"shape": "box", "size": [4, 0.05, 2], "pos": [0, 2.425, -0.5], "color": "#d0d0d0"},
      {"shape": "box", "size": [4, 0.8, 0.1], "pos": [0, 0.4, -1.55], "color": "#c8c8c8"},
      {"shape": "box", "size": [4, 0.6, 0.1], "pos": [0, 2.1, -1.55], "color": "#c8c8c8"},
      {"shape": "box", "size": [1.4, 1.0, 0.1], "pos": [-1.3, 1.3, -1.55], "color": "#c8c8c8"},
      {"shape": "box", "size": [1.4, 1.0, 0.1], "pos": [1.3, 1.3, -1.55], "color": "#c8c8c8"},
      {"shape": "box", "size": [0.1, 2.4, 4], "pos": [-2.0, 1.2, 0.5], "color": "#c8c8c8"},
      {"shape": "box", "size": [0.1, 2.4, 4], "pos": [2.0, 1.2, 0.5], "color": "#c8c8c8"},
      {"shape": "box", "size": [0.6, 0.6, 0.6], "pos": [0.9, 0.3, 0.2], "color": "#e0e0e0"}
    ]
  }]
}"##;

/// The front wall and the rest of the ceiling, green so a picture that
/// shows them is unmistakable. `CAMERA` is replaced by true / false.
const ENCLOSURE: &str = r##"{
  "id": "room-enclosure", "title": "Enclosure", "icon": "E",
  "props": [{
    "id": "box",
    "parts": [
      {"shape": "box", "size": [4.2, 2.45, 0.1], "pos": [0, 1.225, 2.55], "color": "#10c010", "camera": CAMERA},
      {"shape": "box", "size": [4.2, 0.05, 2.1], "pos": [0, 2.425, 1.55], "color": "#10c010", "camera": CAMERA}
    ]
  }]
}"##;

fn luma(frame: &Frame, x: u32, y: u32) -> f32 {
    let i = ((y * frame.width + x) * 3) as usize;
    0.2126 * frame.rgb[i] as f32 + 0.7152 * frame.rgb[i + 1] as f32 + 0.0722 * frame.rgb[i + 2] as f32
}

/// Mean luminance and mean "greenness" (g - max(r, b)) of a region
/// (fractions of the picture).
fn region(frame: &Frame, r: [f32; 4]) -> (f32, f32) {
    let (w, h) = (frame.width as f32, frame.height as f32);
    let (x0, y0, x1, y1) = ((r[0] * w) as u32, (r[1] * h) as u32, (r[2] * w) as u32, (r[3] * h) as u32);
    let (mut sum, mut green, mut n) = (0.0, 0.0, 0.0);
    for y in y0..y1 {
        for x in x0..x1 {
            let i = ((y * frame.width + x) * 3) as usize;
            let (r, g, b) = (frame.rgb[i] as f32, frame.rgb[i + 1] as f32, frame.rgb[i + 2] as f32);
            sum += luma(frame, x, y);
            green += g - r.max(b);
            n += 1.0;
        }
    }
    (sum / n, green / n)
}

fn save(frame: &Frame, name: &str) {
    let out = here().join("target/out");
    std::fs::create_dir_all(&out).unwrap();
    std::fs::write(out.join(format!("room-enclosure-{name}.png")), yugodo::render::encode_png(frame).unwrap()).unwrap();
}

fn upload(gpu: &mut Gpu, text: &str) -> Vec<GpuModel> {
    let f: Feature = serde_json::from_str(text).unwrap();
    f.validate().unwrap();
    let mut models = Vec::new();
    for prop in &f.props {
        for (group, bytes) in feature::prop_groups(prop) {
            let mut source = feature::group_model(&bytes, &group).unwrap();
            // As the window does: parts sharing a material become one draw
            // (the `camera: false` ones stay their own).
            yugodo::merge::merge_static_draws(&mut source);
            let gm = gpu.upload_scene(&source).unwrap();
            gm.set_shadowless(feature::shadowless_draws(&source));
            gm.set_offstage(feature::offstage_draws(&source));
            if feature::group_pbr(prop, &group) {
                gpu.shade_prop_pbr(&gm);
            }
            models.push(gm);
        }
    }
    models
}

#[test]
fn camera_false_is_serialized_and_tags_the_draws() {
    let on: Feature = serde_json::from_str(&ENCLOSURE.replace("CAMERA", "false")).unwrap();
    on.validate().unwrap();
    assert!(!on.props[0].parts[0].camera);
    // Kept when the feature is written back (settings, GET /api/window/settings).
    let text = serde_json::to_string(&on).unwrap();
    assert!(text.contains("\"camera\":false"), "{text}");
    let room: Feature = serde_json::from_str(ROOM).unwrap();
    assert!(room.props[0].parts.iter().all(|p| p.camera), "default is true");
    assert!(!serde_json::to_string(&room).unwrap().contains("\"camera\""), "the default is not written");
    for (feature, expected) in [(&on, true), (&room, false)] {
        for (group, bytes) in feature::prop_groups(&feature.props[0]) {
            let mut model = feature::group_model(&bytes, &group).unwrap();
            yugodo::merge::merge_static_draws(&mut model);
            let offstage = feature::offstage_draws(&model);
            assert!(!offstage.is_empty());
            assert!(offstage.iter().all(|o| *o == expected), "{offstage:?}");
            // Still shadow casters.
            assert!(feature::shadowless_draws(&model).iter().all(|s| !*s));
        }
    }
}

/// `features/room-enclosure.json` (the live room's front wall and ceiling
/// extension) is a valid feature whose every part is `camera: false`.
#[test]
fn room_enclosure_feature_file_is_valid() {
    let text = std::fs::read_to_string(here().join("features/room-enclosure.json")).unwrap();
    let f: Feature = serde_json::from_str(&text).unwrap();
    f.validate().unwrap();
    assert_eq!(f.id, "room-enclosure");
    assert!(f.props.iter().all(|p| p.parts.iter().all(|part| !part.camera && part.cast_shadow)));
}

#[test]
fn hidden_enclosure_blocks_the_sun_and_the_camera_sees_in() {
    let mut gpu = match Gpu::new() {
        Ok(gpu) => gpu,
        Err(error) if !error.starts_with("no usable GPU adapter") => panic!("GPU setup failed: {error}"),
        Err(error) => {
            eprintln!("SKIP: no usable GPU ({error})");
            return;
        }
    };
    eprintln!("ray query: {}", gpu.ray_query);
    let room = upload(&mut gpu, ROOM);
    let hidden = upload(&mut gpu, &ENCLOSURE.replace("CAMERA", "false"));
    let shown = upload(&mut gpu, &ENCLOSURE.replace("CAMERA", "true"));
    // The sun in front of the room and high: over the open front it lights
    // the floor's front half (the ceiling shades the back half).
    let towards = Vec3::new(0.15, 0.75, 0.65).normalize();
    let light = Lighting::from_direction(towards.to_array()).unwrap();
    let subject = Subject { min: Vec3::new(-1.0, 0.0, -1.0), max: Vec3::new(1.0, 1.0, 1.0), head: None, eyes: None };
    let view = View { pitch_degrees: 20.0, distance: 1.1, ..View::default() };
    let (w, h) = (800u32, 600u32);
    gpu.set_screen_gi_warmup(16);
    let post = yugodo::render::window_fx();
    let mut render = |extra: &[GpuModel], name: &str| {
        let refs: Vec<&GpuModel> = room.iter().chain(extra.iter()).collect();
        let frame = gpu.render_scene(&refs, &subject, &view, &light, w, h, [30, 30, 30], 4, &post).unwrap();
        save(&frame, name);
        frame
    };
    let open = render(&[], "open");
    let closed = render(&hidden, "closed-hidden");
    let walled = render(&shown, "closed-shown");
    // The floor in front of the cube: sunlit when open.
    let floor = [0.30, 0.78, 0.70, 0.95];
    let centre = [0.35, 0.35, 0.65, 0.65];
    let (open_floor, open_green) = region(&open, floor);
    let (closed_floor, closed_green) = region(&closed, floor);
    let (_, walled_green) = region(&walled, centre);
    let (open_centre, _) = region(&open, centre);
    let (closed_centre, closed_centre_green) = region(&closed, centre);
    eprintln!("floor: open {open_floor:.1}, closed (hidden wall) {closed_floor:.1}; centre: open {open_centre:.1}, closed {closed_centre:.1}");
    eprintln!("green: open floor {open_green:.1}, closed floor {closed_green:.1}, closed centre {closed_centre_green:.1}, wall shown centre {walled_green:.1}");
    // A wall the camera draws covers the room (the check that the test
    // looks through where the wall is).
    assert!(walled_green > 40.0, "the shown wall fills the picture: {walled_green}");
    // The hidden one does not: the camera still sees in.
    assert!(closed_centre_green < 15.0 && closed_green < 15.0, "the hidden wall is not drawn: {closed_centre_green} {closed_green}");
    // ... and the sun from the front no longer lights the floor.
    assert!(closed_floor < open_floor * 0.6, "the hidden wall and ceiling shade the floor: {closed_floor} vs {open_floor}");
}
