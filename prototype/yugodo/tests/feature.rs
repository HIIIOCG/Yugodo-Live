//! Feature packs (`src/feature.rs`), with the reference pack
//! `features/gaming-chair.json`: the character sits (knees forward, at seat
//! height), the seat group turns with the body, and a picture of it is
//! written to `target/out/feature-gaming-chair-*.png`. Skipped when a model
//! file or the GPU is missing.

use std::path::{Path, PathBuf};

use glam::{Mat4, Vec3};
use yugodo::animate::{CharacterAnim, bundled_idle_clip};
use yugodo::camera::View;
use yugodo::feature::{self, Feature};
use yugodo::light::Lighting;
use yugodo::model;
use yugodo::render::{DEFAULT_BACKGROUND, Gpu, GpuModel};

fn here() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).to_path_buf()
}

fn chair() -> Feature {
    let text = std::fs::read_to_string(here().join("features/gaming-chair.json")).unwrap();
    let f: Feature = serde_json::from_str(&text).unwrap();
    f.validate().unwrap();
    f
}

#[test]
fn the_gaming_chair_pack_is_valid_and_builds() {
    let f = chair();
    let groups = feature::prop_groups(&f.props[0]);
    assert_eq!(groups.iter().map(|g| g.0.as_str()).collect::<Vec<_>>(), ["", "swivel"]);
    for (name, bytes) in groups {
        let scene = scene::load_bytes(&bytes, &name, None, scene::LoadOptions::default()).unwrap();
        assert!(scene.report.triangles > 50);
    }
    let mut settings = yugodo::settings::Settings::default();
    settings.upsert_feature(f.clone()).unwrap();
    assert_eq!(settings.ai_cards[0].id, "gaming-chair");
    // Saved and read back like a workspace.
    let text = serde_json::to_string(&settings).unwrap();
    let back: yugodo::settings::Settings = serde_json::from_str(&text).unwrap();
    assert_eq!(back.features, vec![f]);
}

#[test]
fn the_character_sits_and_the_seat_turns_with_the_body() {
    let mut gpu = match Gpu::new() {
        Ok(gpu) => gpu,
        Err(error) if !error.starts_with("no usable GPU adapter") => panic!("GPU setup failed: {error}"),
        Err(error) => {
            eprintln!("SKIP: no usable GPU ({error})");
            return;
        }
    };
    let clip_path = bundled_idle_clip(&here().join("models"));
    let clip = clip_path.map(|p| vrma::Clip::load(&std::fs::read(p).unwrap()).unwrap());
    let f = chair();
    let prop = &f.props[0];
    let groups: Vec<(String, GpuModel)> = feature::prop_groups(prop)
        .into_iter()
        .map(|(g, bytes)| {
            let m = feature::group_model(&bytes, &g).unwrap();
            (g, gpu.upload_scene(&m).unwrap())
        })
        .collect();
    std::fs::create_dir_all(here().join("target/out")).unwrap();

    for name in ["vroid-hairsample-female/HairSample_Female.vrm", "shapell-vrm1/shapell.vrm"] {
        let path = here().join("models").join(name);
        if !path.is_file() {
            eprintln!("SKIP: {name} missing");
            continue;
        }
        let model = model::load_file(&path).unwrap();
        let gm = gpu.upload(&model).unwrap();
        let mut anim = CharacterAnim::new(&model.data).unwrap();
        for turn in [0.0f32, 40.0] {
            let mut params = f.values(None);
            params.insert("turn".into(), turn);
            anim.pose_override = f.pose_for(0, &params);
            let place = Mat4::IDENTITY;
            for frame in 0..10 {
                let sample = clip.as_ref().map(|c| c.sample(frame as f32 / 60.0, vrma::Wrap::Loop));
                anim.update(
                    sample.as_ref().map(|s| &s.bones),
                    sample.as_ref().and_then(|s| s.hips_position),
                    clip.as_ref().map(|c| c.rest_hips_position()[1]),
                    None,
                    1.0 / 60.0,
                    &gpu,
                    &gm,
                    place,
                    &yugodo::ground::FlatGround::default(),
                );
            }
            let at = |b| anim.bone_position(b, &gm, place).unwrap();
            let hips = at(rig::HumanoidBone::Hips);
            let knee = at(rig::HumanoidBone::LeftLowerLeg);
            let foot = at(rig::HumanoidBone::LeftFoot);
            let body = anim.body_turn().unwrap().to_degrees();
            eprintln!("{name} turn {turn}: hips {hips:?} knee {knee:?} foot {foot:?} body {body:.1}");
            // Sitting: hips at seat height, thigh level and pointing the way the
            // body faces, shin down to near the floor.
            // (The height is the pack's own knob: it was refitted since this was written.)
            let seat = params.get("hips_height").copied().unwrap_or(0.6);
            assert!((hips.y - seat).abs() < 0.03, "{name}: hips at {hips:?}, the pack says {seat}");
            let facing = Vec3::new(turn.to_radians().sin(), 0.0, turn.to_radians().cos());
            let thigh = knee - hips;
            assert!(thigh.dot(facing) > 0.25, "{name}: knee not forward: {thigh:?}");
            assert!(thigh.y.abs() < 0.12, "{name}: thigh not level: {thigh:?}");
            assert!(foot.y < knee.y - 0.25, "{name}: shin not down");
            // The body turned (the idle clip twists the upper body ~10°, which moves to the hips too).
            assert!((body - turn).abs() < 15.0, "{name}: body turned {body} for {turn}");

            let turn_of = |_: &feature::Follow| anim.body_turn();
            for (group, g) in &groups {
                let m = feature::group_matrix(prop, group, &params, Some(place), turn_of);
                gpu.place_at(g, m);
                let yaw = feature::yaw_of(m.to_scale_rotation_translation().1).to_degrees();
                if group == "swivel" {
                    assert!((yaw - body).abs() < 0.5, "{name}: seat {yaw} body {body}");
                } else {
                    assert!(yaw.abs() < 0.01, "{name}: base turned {yaw}");
                }
            }
            let subject = anim.framing(&gm, place);
            let view = View { yaw_degrees: 35.0, pitch_degrees: 8.0, ..View::default() };
            let models: Vec<&GpuModel> = groups.iter().map(|(_, g)| g).chain([&gm]).collect();
            let frame = gpu
                .render_scene(&models, &subject, &view, &Lighting::default(), 512, 640, DEFAULT_BACKGROUND, 4, &fx::Settings::default())
                .unwrap();
            let stem = name.split('/').next().unwrap();
            let out = here().join(format!("target/out/feature-gaming-chair-{stem}-{turn}.png"));
            std::fs::write(&out, yugodo::render::encode_png(&frame).unwrap()).unwrap();
        }
    }
}
