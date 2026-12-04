//! Texture streaming's GPU feedback (crate::texture_stream): a plaster wall
//! seen straight on, drawn in the `texel_feedback` view, reads back as
//! plaster needing the map size the camera works out to (one repeat of
//! 1.5 m over the pixels it covers), twice as much at twice the size, and
//! the streamer then asks for that power of two.

use glam::{Mat4, Vec3};
use yugodo::camera::{Fixed, Preset, View};
use yugodo::feature::{self, Part};
use yugodo::light::Lighting;
use yugodo::render::Gpu;
use yugodo::texgen::Material;
use yugodo::texture_stream::{self, Feedback};

#[test]
fn feedback_reads_back_the_size_the_camera_needs() {
    let mut gpu = match Gpu::new() {
        Ok(gpu) => gpu,
        Err(error) if !error.starts_with("no usable GPU adapter") => panic!("GPU setup failed: {error}"),
        Err(error) => {
            eprintln!("SKIP: no usable GPU ({error})");
            return;
        }
    };
    let wall: Part = serde_json::from_str(r##"{"shape":"box","size":[8,6,0.1],"pos":[0,1.5,-0.05],"color":"#D8D2C8","material":"plaster"}"##).unwrap();
    let model = gpu.upload_scene(&feature::group_model(&feature::group_glb(&[&wall]), "wall").unwrap()).unwrap();
    gpu.shade_prop_pbr(&model);
    gpu.place_at(&model, Mat4::IDENTITY);
    let fov = 30.0f32;
    let distance = 3.0f32;
    let view = View {
        preset: Preset::Fixed(Fixed::new(Vec3::new(0.0, 1.5, distance), Vec3::new(0.0, 1.5, 0.0), fov).unwrap()),
        ..View::default()
    };
    let sun = Lighting::from_angles(40.0, 40.0);
    let post = yugodo::render::plain_fx();
    gpu.debug_view = yugodo::debug_view::TEXEL_FEEDBACK;
    let mut needs = Vec::new();
    let started = std::time::Instant::now();
    gpu.debug_view = 0;
    gpu.render_scene(&[&model], &model.subject, &view, &sun, 200, 200, [0, 0, 0], 1, &post).unwrap();
    eprintln!("first final frame: {:.1} s", started.elapsed().as_secs_f32());
    gpu.debug_view = yugodo::debug_view::TEXEL_FEEDBACK;
    for height in [200u32, 400] {
        let started = std::time::Instant::now();
        gpu.render_scene(&[&model], &model.subject, &view, &sun, height, height, [0, 0, 0], 1, &post).unwrap();
        eprintln!("feedback frame: {:.1} s", started.elapsed().as_secs_f32());
        let frame = gpu.render_scene(&[&model], &model.subject, &view, &sun, height, height, [0, 0, 0], 1, &post).unwrap();
        let f = Feedback::read(&frame, 0.0);
        let plaster = f.pixels_of(Material::Plaster);
        assert!(plaster as f32 > 0.9 * f.pixels as f32, "the wall fills the picture: {plaster} of {}", f.pixels);
        let need = f.need(Material::Plaster, 0.5).unwrap();
        // Pixels per metre on the wall, times metres per repeat (1.5): the
        // texels across one repeat the picture can show.
        let px_per_m = height as f32 / (2.0 * distance * (fov.to_radians() / 2.0).tan());
        let expect = px_per_m * Material::Plaster.tile_metres();
        eprintln!("{height} px: needs {need:.0} texels, expected {expect:.0}");
        assert!((need / expect - 1.0).abs() < 0.15, "{height} px: needs {need:.0}, expected {expect:.0}");
        needs.push(need);
    }
    assert!((needs[1] / needs[0] - 2.0).abs() < 0.1, "{needs:?}");
    // A 2000 px view of the same: the feedback at a quarter on each side.
    let frame = gpu.render_scene(&[&model], &model.subject, &view, &sun, 500, 500, [0, 0, 0], 1, &post).unwrap();
    let f = Feedback::read(&frame, 2.0);
    let d = texture_stream::plan(&f, &[(Material::Plaster, 2048)], u64::MAX);
    assert_eq!(d.len(), 1);
    let expect = 2000.0 / (2.0 * distance * (fov.to_radians() / 2.0).tan()) * 1.5;
    assert_eq!(d[0].size, (expect.ceil() as u32).next_power_of_two(), "{d:?}");
    gpu.debug_view = 0;
}
