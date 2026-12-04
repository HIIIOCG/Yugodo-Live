//! The four CC0 scenes in prototype/yugodo/scenes/. Expected numbers were
//! measured separately (Python inspector, see scenes/SOURCES.md). A missing
//! file skips its test.

use scene::{AlphaMode, LightKind, LightSource, LoadOptions, Scene, load_file, load_file_with};
use std::path::PathBuf;

fn path(rel: &str) -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../yugodo/scenes").join(rel)
}

fn load(rel: &str) -> Option<Scene> {
    let p = path(rel);
    if !p.exists() {
        eprintln!("skipped: {} not found", p.display());
        return None;
    }
    let s = load_file(&p).unwrap_or_else(|e| panic!("{rel}: {e}"));
    eprintln!("{rel}: {:?}\n  gaps: {:?}\n  warnings: {:?}", s.report, s.report.viewer_gaps(), s.warnings);
    Some(s)
}

fn close(a: f32, b: f32, tol: f32) -> bool {
    (a - b).abs() <= tol
}

#[test]
fn shapespark_room() {
    let Some(s) = load("shapespark-example-room/shapespark-example-room.glb") else { return };
    let r = &s.report;
    assert_eq!(r.container, "glb");
    assert_eq!(r.triangles, 1_164_921);
    // 138 primitives in 64 meshes; one 2-primitive mesh is used by two nodes.
    assert_eq!(r.draws, 140);
    assert_eq!(s.palette.len(), 65);
    assert_eq!(r.materials, 74);
    assert_eq!(s.materials.len(), 75, "plus the default material");
    assert_eq!(r.blend_materials, 9);
    assert_eq!(r.double_sided_materials, 74);
    assert_eq!(r.images, 31);
    assert_eq!(r.image_formats.get("jpeg"), Some(&26));
    assert_eq!(r.image_formats.get("png"), Some(&5));
    assert!(r.mime_mismatches.is_empty());
    assert!(r.non_power_of_two_images > 0);
    assert!(r.uses_u32_indices);
    assert!(r.uses_base_color_tex && r.uses_emissive);
    assert!(!r.uses_normal_maps && !r.uses_texcoord1, "TEXCOORD_1 exists but no material reads it");
    assert_eq!(r.unsupported_extensions, ["KHR_materials_clearcoat"]);
    assert!(s.materials.iter().any(|m| m.extensions.contains(&"KHR_materials_clearcoat".to_string())));
    // Metric scale, floor at y = 0.
    let size = s.bounds_max - s.bounds_min;
    assert!(close(size.x, 12.165, 0.01) && close(size.y, 4.74, 0.01) && close(size.z, 14.815, 0.01), "{size:?}");
    assert!(s.bounds_min.y < 0.0 && s.bounds_min.y > -1.0);
    assert!(s.cameras.is_empty() && s.lights.is_empty());
    // Every image decodes by its sniffed format and every draw has a palette matrix.
    assert!(s.draws.iter().all(|d| (d.joint_offset as usize) < s.palette.len()));
    assert!(s.images.iter().all(|i| i.size.is_some()));
}

#[test]
fn concert_stage_gltf_with_data_uri() {
    let Some(s) = load("ipoly3d-concert-stage/concert.gltf") else { return };
    let r = &s.report;
    assert_eq!(r.container, "gltf");
    assert_eq!(r.data_uri_buffers, 1);
    assert_eq!(r.triangles, 77_396);
    assert_eq!(r.materials, 15);
    assert_eq!(r.double_sided_materials, 15);
    assert_eq!(r.images, 0);
    assert!(r.uses_emissive, "the stage edge light strip");
    assert!(r.unsupported_extensions.is_empty());
    let size = s.bounds_max - s.bounds_min;
    assert!(close(size.x, 184.807, 0.01) && close(size.y, 15.271, 0.01) && close(size.z, 35.073, 0.01), "{size:?}");
    // The four layouts sit side by side; the pictured one is around x = -4..30.
    let stage = s.nodes.iter().position(|n| n.name == "stage.005").expect("stage.005");
    let t = s.nodes[stage].world.w_axis;
    assert!(t.x > -5.0 && t.x < 30.0, "{t:?}");
}

#[test]
fn hubs_lake_hides_helpers_and_reads_components() {
    let Some(s) = load("hubs-surrounded-lake/Surrounded_Lake_by_Hubs_Team_id_UNzm1IH.glb") else { return };
    let r = &s.report;
    assert_eq!(r.triangles, 30_654, "terrain 30,576 + water 78");
    assert_eq!(r.hidden_nodes, 2);
    assert_eq!(r.hidden_triangles, 61_377, "navMesh 69 + trimesh 61,308");
    assert_eq!(r.mime_mismatches, ["Terrain_BaseColor"], "declared JPEG, really PNG");
    assert_eq!(r.image_formats.get("png"), Some(&5));
    assert!(r.uses_texcoord1 && r.uses_normal_maps && r.uses_occlusion);
    assert_eq!(r.blend_materials, 3, "water + two helper materials");
    assert_eq!(r.blend_draws, 1, "only the water is drawn");
    assert!(r.unsupported_extensions.is_empty());
    assert!(r.ignored_hubs_components.contains("skybox") && r.ignored_hubs_components.contains("shadow"));
    assert_eq!(s.markers.iter().filter(|m| m.kind == "spawn-point").count(), 4);
    assert_eq!(s.cameras.len(), 1);
    assert_eq!(s.lights.len(), 1);
    let l = &s.lights[0];
    assert_eq!((l.kind, l.source, l.intensity), (LightKind::Directional, LightSource::Hubs, 4.0));
    // #ffb22e in linear light.
    assert!(close(l.color[0], 1.0, 1e-4) && close(l.color[1], 0.4452, 1e-3) && close(l.color[2], 0.0273, 1e-3), "{:?}", l.color);
    assert!(s.nodes.iter().any(|n| n.name == "navMesh" && !n.visible));
    // The water material blends; the terrain does not.
    assert!(s.materials.iter().any(|m| m.alpha_mode == AlphaMode::Blend && m.normal_tex.is_some()));

    // Without Hubs visibility the helpers are drawn too.
    let all = load_file_with(&path("hubs-surrounded-lake/Surrounded_Lake_by_Hubs_Team_id_UNzm1IH.glb"), LoadOptions { hubs_visibility: false }).unwrap();
    assert_eq!(all.report.triangles, 92_031);
    assert_eq!(all.report.hidden_nodes, 0);
}

#[test]
fn hubs_wide_open_space_is_a_ground_plane() {
    let Some(s) = load("hubs-wide-open-space/Wide_Open_Space_by_Hubs_Team_id_JLAAZf9.glb") else { return };
    let r = &s.report;
    assert_eq!(r.triangles, 2);
    assert_eq!(r.blend_draws, 0, "the grid is opaque; the transparent materials belong to hidden helpers");
    assert_eq!(r.hidden_triangles, 34);
    assert_eq!(r.mime_mismatches, ["GridMaterial_BaseColor.png"]);
    let size = s.bounds_max - s.bounds_min;
    assert!(close(size.x, 50.0, 1e-3) && close(size.z, 50.0, 1e-3) && size.y < 1e-3, "{size:?}");
    assert!(close(s.bounds_min.y, -0.1, 1e-4), "ground at y = -0.1");
    assert_eq!(s.markers.len(), 4);
    assert_eq!(s.lights[0].color, [1.0, 1.0, 1.0]);
}

#[test]
fn a_vrm_model_also_loads_as_a_plain_scene() {
    // Not the purpose of the crate, but any GLB must load or fail cleanly.
    let p = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../yugodo/models/cool-banana/24_CoolBanana.vrm");
    if let Ok(s) = load_file(&p) {
        assert!(s.report.triangles > 0);
        assert!(s.report.unsupported_extensions.iter().any(|e| e == "VRM"));
    }
}

#[test]
fn truncated_files_do_not_panic() {
    let p = path("hubs-wide-open-space/Wide_Open_Space_by_Hubs_Team_id_JLAAZf9.glb");
    let Ok(data) = std::fs::read(&p) else { return };
    for cut in [0, 4, 12, 20, 100, 1000, data.len() / 2, data.len() - 1] {
        let _ = scene::load_bytes(&data[..cut], "cut.glb", None, LoadOptions::default());
    }
    // Flipping bytes in the binary part must not panic either.
    let mut bad = data.clone();
    for i in (data.len() / 2..data.len()).step_by(97) {
        bad[i] ^= 0xA5;
    }
    let _ = scene::load_bytes(&bad, "bad.glb", None, LoadOptions::default());
}

#[test]
fn normal_mapped_hubs_streams_get_tangents() {
    let Some(s) = load("hubs-surrounded-lake/Surrounded_Lake_by_Hubs_Team_id_UNzm1IH.glb") else { return };
    let r = &s.report;
    assert_eq!(r.attributes.get("TANGENT (generated)"), Some(&2), "terrain and water");
    assert_eq!(r.used_fields.get("normalTexture"), Some(&2));
    assert_eq!(r.used_fields.get("occlusionTexture"), Some(&1));
    assert_eq!(r.used_fields.get("texCoord1"), Some(&1), "the water's occlusion uses TEXCOORD_1");
    for d in &s.draws {
        let st = &s.streams[d.stream];
        let t = st.tangents.as_ref().expect("tangents");
        assert_eq!(t.len(), st.vertices.len());
        for (v, t) in st.vertices.iter().zip(t) {
            let n = glam::Vec3::from(v.normal);
            let tv = glam::Vec3::new(t[0], t[1], t[2]);
            assert!((tv.length() - 1.0).abs() < 1e-3 && n.dot(tv).abs() < 1e-3 && t[3].abs() == 1.0, "{t:?}");
        }
    }
    let water = s.materials.iter().find(|m| m.alpha_mode == scene::AlphaMode::Blend && m.occlusion_tex.is_some()).expect("water");
    assert_eq!(water.occlusion_tex.unwrap().tex_coord, 1);
}

#[test]
fn field_usage_per_scene() {
    if let Some(s) = load("shapespark-example-room/shapespark-example-room.glb") {
        let f = &s.report.used_fields;
        assert_eq!((f["materials"], f["baseColorTexture"], f["metallicFactor"], f["roughnessFactor"]), (74, 32, 68, 65));
        assert_eq!((f["emissiveFactor"], f["alphaMode.BLEND"], f["doubleSided"]), (1, 9, 74));
        assert!(!f.contains_key("normalTexture") && !f.contains_key("texCoord1"));
        assert!(s.streams.iter().all(|st| st.tangents.is_none()), "no normal maps, no tangents");
    }
    if let Some(s) = load("ipoly3d-concert-stage/concert.gltf") {
        let f = &s.report.used_fields;
        assert_eq!((f["materials"], f["emissiveFactor"], f["metallicFactor"]), (15, 3, 12));
        assert!(!f.contains_key("baseColorTexture"), "colours only, no textures");
    }
    if let Some(s) = load("hubs-wide-open-space/Wide_Open_Space_by_Hubs_Team_id_JLAAZf9.glb") {
        let f = &s.report.used_fields;
        assert_eq!((f["materials"], f["baseColorTexture"], f["metallicRoughnessTexture"], f["normalTexture"]), (1, 1, 1, 1));
    }
}

#[test]
fn loads_on_a_background_thread() {
    let p = path("shapespark-example-room/shapespark-example-room.glb");
    if !p.exists() {
        return;
    }
    // What the viewer will do: load off the window thread, hand the result over.
    let (tx, rx) = std::sync::mpsc::channel();
    std::thread::spawn(move || tx.send(load_file(&p)).unwrap());
    let s = rx.recv().unwrap().expect("loaded");
    assert_eq!(s.report.triangles, 1_164_921);
}
