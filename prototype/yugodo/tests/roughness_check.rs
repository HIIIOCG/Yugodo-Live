//! The roughness check (`yugodo::rough_check`): the presets pass it, it
//! catches what it is meant to catch, and (ignored, GPU) the live room's
//! rendered roughness against it.
//!
//! `cargo test --release --test roughness_check` (no GPU), and
//! `REALISM_SETTINGS=<settings dump> cargo test --release --test roughness_check -- --ignored --nocapture`
//! for the room: writes `target/out/rough-<RC_TAG>-{roughness,material_id,check}.png`
//! (`check`: the roughness view with specky regions red, flat ones blue).

use std::path::Path;

use glam::Vec3;
use yugodo::camera::{Preset, Subject, View};
use yugodo::feature::{self, Feature};
use yugodo::rough_check::{self, Level, Medians, Source, LIMITS};
use yugodo::texgen::Material;

/// Every preset meets today's targets (in range, no centimetre specks,
/// some slow variation). The targets are unverified estimates
/// (`rough_check::Source`), so a failure here means "the preset changed
/// away from them", not "it is unreal"; it guards the 2026-12-02 tuning.
#[test]
fn presets_meet_current_targets() {
    let mut bad = Vec::new();
    for m in Material::ALL.into_iter().filter(|m| !m.is_plain()) {
        assert!(rough_check::reference(m).is_some(), "{} has no reference range", m.id());
        let p = rough_check::profile(m, 256);
        let found = rough_check::check_preset(m, &p);
        eprintln!("{:15} median {:.2} ({:.2}-{:.2}) fine {:.3} grain {:.3} breakup {:.3}{}", m.id(), p.median, p.p2, p.p98, p.fine, p.grain, p.breakup,
            if found.is_empty() { "" } else { "  <- FAIL" });
        bad.extend(found);
    }
    assert!(bad.is_empty(), "\n{}", rough_check::report(&bad, 50));
}

#[test]
fn profile_splits_variation_by_world_size() {
    // Plaster repeats every 1.5 m: its slow coat variation is breakup,
    // fabric's weave (0.3 m / 64 threads = 5 mm) is fine.
    let plaster = rough_check::profile(Material::Plaster, 256);
    let fabric = rough_check::profile(Material::Fabric, 256);
    assert!(plaster.breakup > plaster.fine, "{plaster:?}");
    assert!(fabric.fine > fabric.grain && fabric.fine > fabric.breakup, "{fabric:?}");
}

fn feature_of(parts: &str) -> Feature {
    serde_json::from_str(&format!(r#"{{"id":"t","title":"t","props":[{{"id":"p","parts":[{parts}]}}]}}"#)).unwrap()
}

#[test]
fn feature_check_catches_unreal_and_unfinished_values() {
    let median = Medians::measure();
    let f = feature_of(
        r##"{"shape":"box","size":[2,1,0.02],"color":"#808080","roughness":0.6},
            {"shape":"box","size":[0.1,0.1,0.1],"roughness":0.01},
            {"shape":"box","size":[0.1,0.1,0.1],"roughness":1.0},
            {"shape":"box","size":[0.1,0.1,0.1],"metallic":0.5},
            {"shape":"box","size":[0.1,0.1,0.1],"metallic":1,"roughness":0.8},
            {"shape":"box","size":[1,1,1],"material":"metal_brushed","roughness":0.88},
            {"shape":"box","size":[1,1,1],"material":"plaster"},
            {"shape":"box","size":[1,1,1],"material":"fabric","roughness":0.85},
            {"shape":"box","size":[3,3,0.1],"emissive":"#FFFFFF","roughness":0.5},
            {"shape":"box","size":[0.1,0.1,0.1],"metallic":1,"roughness":0.02}"##,
    );
    let found = rough_check::check_feature(&f, &median);
    let codes: Vec<(&str, &str)> = found.iter().filter(|f| f.code != "unlabelled").map(|f| (f.code, f.at.rsplit(' ').next().unwrap())).collect();
    eprintln!("{}", rough_check::report(&found, 20));
    for want in [("flat", "0"), ("dielectric_mirror", "1"), ("over_matte", "2"), ("metal_between", "3"), ("rough_metal", "4"), ("ignored_roughness", "5")] {
        assert!(codes.contains(&want), "missing {want:?} in {codes:?}");
    }
    // A textured part at the default, one written close to its preset, a
    // glowing panel and a chrome-like plain metal are fine.
    for ok in ["6", "7", "8", "9"] {
        assert!(!codes.iter().any(|c| c.1 == ok), "part {ok} flagged: {codes:?}");
    }
    assert!(found.iter().filter(|f| f.code == "flat").all(|f| (f.area - 2.06).abs() < 0.05), "area = one side: {found:?}");
    // Three errors on (unverified) value rules, nine unlabelled parts.
    assert_eq!(found.iter().filter(|f| f.level == Level::Error && f.code != "unlabelled").count(), 3);
    assert_eq!(found.iter().filter(|f| f.code == "unlabelled").count(), 9);
    // Only the unlabelled ones fail: that rule is the user's decision; the
    // value rules' numbers are unverified, reported but not failures.
    assert_eq!(rough_check::gate_failures(&found), 9);
}

#[test]
fn objects_must_be_made_of_their_materials() {
    let median = Medians::measure();
    let f = feature_of(
        r##"{"shape":"box","size":[0.6,0.12,0.6],"material":"fabric","what":"cushion"},
            {"shape":"box","size":[0.6,0.12,0.6],"material":"metal_brushed","what":"cushion"},
            {"shape":"cylinder","size":[0.03,2,0.03],"material":"metal_painted","what":"curtain_rod"},
            {"shape":"box","size":[1,1,0.02],"material":"plaster","what":"spaceship_hull"}"##,
    );
    let found = rough_check::check_feature(&f, &median);
    eprintln!("{}", rough_check::report(&found, 20));
    let at = |code: &str| found.iter().filter(|f| f.code == code).map(|f| f.at.rsplit(' ').next().unwrap().to_owned()).collect::<Vec<_>>();
    assert_eq!(at("wrong_material"), ["1"]);
    assert_eq!(at("unknown_object"), ["3"]);
    assert!(at("unlabelled").is_empty());
    assert!(found.iter().find(|f| f.code == "wrong_material").unwrap().message.contains("fabric, leather"));
    // A prefab's slots all keep the part's `what` (one label for a whole
    // prefab is too coarse: its cushion slot is then "wrong").
    let chair = feature_of(r##"{"shape":"prefab","prefab":"office_chair","size":[0.66,1.1,0.66],"what":"chair_frame"}"##);
    let found = rough_check::check_feature(&chair, &median);
    assert!(found.iter().any(|f| f.code == "wrong_material" && f.message.contains("is not fabric")), "{found:?}");
    assert!(!found.iter().any(|f| f.code == "unlabelled"));
}

#[test]
fn what_round_trips_and_is_left_out_when_unset() {
    let part: feature::Part = serde_json::from_str(r#"{"shape":"box","size":[1,1,1],"what":"wall"}"#).unwrap();
    assert_eq!(part.what.as_deref(), Some("wall"));
    assert!(serde_json::to_string(&part).unwrap().contains("\"what\":\"wall\""));
    let bare: feature::Part = serde_json::from_str(r#"{"shape":"box","size":[1,1,1]}"#).unwrap();
    assert!(!serde_json::to_string(&bare).unwrap().contains("what"));
}

#[test]
fn only_verified_errors_fail_the_gate() {
    let f = |basis| rough_check::Finding { level: Level::Error, code: "x", at: String::new(), message: String::new(), area: 0.0, basis };
    assert_eq!(rough_check::gate_failures(&[f(Source::Unverified("estimate"))]), 0);
    assert_eq!(rough_check::gate_failures(&[f(Source::Measured("set / file / how")), f(Source::Decided("user"))]), 2);
    // Every table says where its numbers come from.
    assert!(rough_check::REFERENCE.iter().all(|r| !matches!(r.source, Source::Unverified(s) if s.is_empty())));
    assert!(rough_check::OBJECTS.iter().all(|o| !o.materials.is_empty()));
}

#[test]
fn prefab_slots_are_checked() {
    let median = Medians::measure();
    let f = feature_of(r##"{"shape":"prefab","prefab":"office_chair","size":[0.66,1.1,0.66],"slots":{"cushion":{"material":"plain","roughness":0.99}}}"##);
    let found = rough_check::check_feature(&f, &median);
    assert!(found.iter().any(|f| f.code == "over_matte" && f.at.contains("office_chair")), "{found:?}");
}

#[test]
fn frame_check_finds_specks_and_flat_regions() {
    // Three materials side by side: noisy, flat, gently varying.
    let (w, h) = (192u32, 64u32);
    let mut rough = vec![0.0f32; (w * h) as usize];
    let mut ids = vec![[0u8; 3]; (w * h) as usize];
    for y in 0..h {
        for x in 0..w {
            let i = (y * w + x) as usize;
            let hash = ((x.wrapping_mul(73856093) ^ y.wrapping_mul(19349663)) % 1000) as f32 / 1000.0;
            let (id, r) = match x / 64 {
                0 => ([1, 0, 0], 0.7 + 0.16 * (hash - 0.5)),
                1 => ([2, 0, 0], 0.85),
                _ => ([3, 0, 0], 0.4 + 0.05 * (x as f32 / 9.0).sin() + 0.002 * (hash - 0.5)),
            };
            rough[i] = r;
            ids[i] = id;
        }
    }
    let (regions, found) = rough_check::check_frame(w, h, &rough, &ids, &[]);
    assert_eq!(regions.len(), 3);
    eprintln!("{regions:#?}\n{}", rough_check::report(&found, 10));
    let codes: Vec<(&str, bool)> = found.iter().map(|f| (f.code, f.at.contains("#010000"))).collect();
    assert!(found.iter().any(|f| f.code == "screen_speck" && f.at.contains("#010000")), "{codes:?}");
    assert!(found.iter().any(|f| f.code == "screen_flat" && f.at.contains("#020000")), "{codes:?}");
    assert!(!found.iter().any(|f| f.at.contains("#030000")), "{codes:?}");
    let noisy = regions.iter().find(|g| g.id == [1, 0, 0]).unwrap();
    assert!(noisy.speck > LIMITS.screen_speck_max && (noisy.mean - 0.7).abs() < 0.01);
}

/// The live room (`REALISM_SETTINGS`): static check of every feature, then
/// the rendered roughness per material region.
#[test]
#[ignore]
fn live_room_roughness() {
    let Ok(path) = std::env::var("REALISM_SETTINGS") else {
        eprintln!("SKIP: REALISM_SETTINGS not set");
        return;
    };
    let tag = std::env::var("RC_TAG").unwrap_or_else(|_| "run".into());
    let text = std::fs::read_to_string(path).unwrap();
    let settings: yugodo::settings::Settings = serde_json::from_str(&text).unwrap();
    let median = Medians::measure();
    let mut found = Vec::new();
    for (f, _) in &settings.active_features() {
        found.extend(rough_check::check_feature(f, &median));
    }
    eprintln!("static: {} findings\n{}", found.len(), rough_check::report(&found, 4));

    let mut gpu = yugodo::render::Gpu::new().unwrap();
    let mut props = Vec::new();
    for (f, params) in &settings.active_features() {
        for prop in &f.props {
            if !matches!(prop.attach, feature::Attach::World) {
                continue;
            }
            for (group, bytes) in feature::prop_groups(prop) {
                let m = feature::group_matrix(prop, &group, params, None, |_| None);
                let mut source = feature::group_model(&bytes, &group).unwrap();
                yugodo::merge::merge_static_draws(&mut source);
                let gm = gpu.upload_scene(&source).unwrap();
                if feature::group_pbr(prop, &group) {
                    gpu.shade_prop_pbr(&gm);
                }
                gpu.place_at(&gm, m);
                props.push(gm);
            }
        }
    }
    let num = |k: &str, d: f32| std::env::var(k).ok().and_then(|v| v.parse().ok()).unwrap_or(d);
    let subject = Subject { min: Vec3::new(-0.35, 0.0, 0.45), max: Vec3::new(0.17, 1.5, 0.75), head: None, eyes: None };
    let view = View { preset: Preset::Body, yaw_degrees: num("RC_YAW", 350.0), pitch_degrees: num("RC_PITCH", 12.0), distance: num("RC_DIST", 0.6), pan: Vec3::ZERO };
    let light = yugodo::light::Lighting::default();
    let (w, h) = (1464u32, 1004u32);
    let post = yugodo::render::window_fx();
    let models: Vec<&yugodo::render::GpuModel> = props.iter().collect();
    let out = Path::new(env!("CARGO_MANIFEST_DIR")).join("target/out");
    std::fs::create_dir_all(&out).unwrap();
    let mut shot = |id: &str| {
        gpu.debug_view = yugodo::debug_view::index(id).unwrap();
        let frame = gpu.render_scene(&models, &subject, &view, &light, w, h, [43, 30, 38], 4, &post).unwrap();
        std::fs::write(out.join(format!("rough-{tag}-{id}.png")), yugodo::render::encode_png(&frame).unwrap()).unwrap();
        frame
    };
    let rough_frame = shot("roughness");
    let id_frame = shot("material_id");
    let rough: Vec<f32> = rough_frame.rgb.chunks_exact(3).map(|p| p[0] as f32 / 255.0).collect();
    let ids: Vec<[u8; 3]> = id_frame.rgb.chunks_exact(3).map(|p| [p[0], p[1], p[2]]).collect();
    // The backdrop is the clear colour in both views.
    let (regions, screen) = rough_check::check_frame(w, h, &rough, &ids, &[[43, 30, 38]]);
    for g in regions.iter().take(25) {
        eprintln!("  #{:02X}{:02X}{:02X} {:5.1} %  mean {:.2}  speck {:.3}  spread {:.3}  at {:?}", g.id[0], g.id[1], g.id[2], g.share * 100.0, g.mean, g.speck, g.spread, g.at);
    }
    eprintln!("screen: {} findings\n{}", screen.len(), rough_check::report(&screen, 20));
    // The roughness view, specky materials tinted red, flat ones blue.
    let mut check = yugodo::render::Frame { width: w, height: h, rgb: rough_frame.rgb.clone(), alpha: rough_frame.alpha.clone(), transparent: false };
    for (i, p) in check.rgb.chunks_exact_mut(3).enumerate() {
        let id = ids[i];
        let Some(g) = regions.iter().find(|g| g.id == id) else { continue };
        if g.speck > LIMITS.screen_speck_max {
            p[0] = p[0].saturating_add(90);
            p[1] /= 2;
            p[2] /= 2;
        } else if rough_check::is_flat(g) {
            p[0] /= 2;
            p[1] /= 2;
            p[2] = p[2].saturating_add(90);
        }
    }
    std::fs::write(out.join(format!("rough-{tag}-check.png")), yugodo::render::encode_png(&check).unwrap()).unwrap();
    gpu.debug_view = 0;
}
