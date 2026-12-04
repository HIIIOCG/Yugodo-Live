//! GPU checks of light units, environment and conventions. Skipped (with a
//! note) without a GPU. All tests share one device and take turns.

use std::sync::{Mutex, MutexGuard, OnceLock};

use fx::util::Headless;
use glam::{Mat4, Vec3};
use pbr::mesh::{Material, MeshDraw, MeshStream, TextureSrc, ImageSrc, ImageFormat, TexRef, SamplerDesc, Vertex};
use pbr::{EnvironmentSettings, FrameSettings, LightKind, PbrRenderer, PbrScene, PunctualLight, SkyParams, Targets, View, DEPTH_FORMAT, HDR_FORMAT, pre_exposure};

static GPU: OnceLock<Option<Headless>> = OnceLock::new();
static TURN: Mutex<()> = Mutex::new(());

fn gpu() -> Option<(MutexGuard<'static, ()>, &'static Headless)> {
    let turn = TURN.lock().unwrap_or_else(|p| p.into_inner());
    let gpu = GPU.get_or_init(|| match Headless::new() {
        Ok(g) => Some(g),
        Err(e) => {
            eprintln!("skipping GPU tests: {e}");
            None
        }
    });
    gpu.as_ref().map(|g| (turn, g))
}

const SIZE: u32 = 64;

fn no_sky() -> EnvironmentSettings {
    EnvironmentSettings { sky: SkyParams::default(), sky_illuminance: 0.0, sun_illuminance: 0.0 }
}

/// A square in the XY plane facing +Z (uv: u right, v down), 4 m wide.
fn wall(material: Material, tangents: Option<[f32; 4]>) -> PbrScene {
    let v = |x: f32, y: f32, u: f32, w: f32| Vertex {
        position: [x, y, 0.0],
        normal: [0.0, 0.0, 1.0],
        uv: [u, w],
        joints: [0; 4],
        weights: [1.0, 0.0, 0.0, 0.0],
    };
    PbrScene {
        streams: vec![MeshStream {
            vertices: vec![v(-2.0, 2.0, 0.0, 0.0), v(2.0, 2.0, 1.0, 0.0), v(2.0, -2.0, 1.0, 1.0), v(-2.0, -2.0, 0.0, 1.0)],
            uv1: None,
            colors: None,
            tangents: tangents.map(|t| vec![t; 4]),
        }],
        draws: vec![MeshDraw { stream: 0, indices: vec![0, 3, 2, 0, 2, 1], material: 0, palette: 0, sort_center: Vec3::ZERO }],
        materials: vec![material, Material::fallback()],
        textures: Vec::new(),
        images: Vec::new(),
        palette: vec![Mat4::IDENTITY],
        lights: Vec::new(),
        bounds_min: Vec3::splat(-2.0),
        bounds_max: Vec3::splat(2.0),
    }
}

fn white_lambert() -> Material {
    let mut m = Material::fallback();
    m.base_color = [1.0, 1.0, 1.0, 1.0];
    m.metallic = 0.0;
    m.roughness = 1.0;
    m
}

fn f16_to_f32(bits: u16) -> f32 {
    let sign = if bits & 0x8000 != 0 { -1.0 } else { 1.0 };
    let e = i32::from((bits >> 10) & 0x1f);
    let m = f32::from(bits & 0x3ff);
    sign * match e {
        0 => m * 2f32.powi(-24),
        31 => f32::INFINITY,
        _ => (1.0 + m / 1024.0) * 2f32.powi(e - 15),
    }
}

/// Render one frame (no MSAA) and return the HDR RGB at the image centre.
fn render_center(gpu: &Headless, env: EnvironmentSettings, scene: &PbrScene, view: &View, settings: &FrameSettings) -> Vec3 {
    let renderer = PbrRenderer::new(&gpu.device, &gpu.queue, 1, env);
    let gpu_scene = renderer.upload(&gpu.device, &gpu.queue, scene);
    let make = |format, usage| {
        gpu.device.create_texture(&wgpu::TextureDescriptor {
            label: None,
            size: wgpu::Extent3d { width: SIZE, height: SIZE, depth_or_array_layers: 1 },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format,
            usage,
            view_formats: &[],
        })
    };
    let color = make(HDR_FORMAT, wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::COPY_SRC);
    let depth = make(DEPTH_FORMAT, wgpu::TextureUsages::RENDER_ATTACHMENT);
    let (cv, dv) = (color.create_view(&Default::default()), depth.create_view(&Default::default()));
    let mut encoder = gpu.device.create_command_encoder(&Default::default());
    renderer.encode(&gpu.queue, &mut encoder, &Targets { color: &cv, resolve: None, depth: &dv }, &gpu_scene, view, settings, None);
    gpu.queue.submit([encoder.finish()]);
    let bytes = gpu.read_texture(&color).unwrap();
    let i = ((SIZE / 2 * SIZE + SIZE / 2) * 8) as usize;
    let c = |k: usize| f16_to_f32(u16::from_le_bytes([bytes[i + 2 * k], bytes[i + 2 * k + 1]]));
    Vec3::new(c(0), c(1), c(2))
}

fn front_view() -> View {
    View::look_at(Vec3::new(0.0, 0.0, 3.0), Vec3::ZERO, 0.5, 1.0, 0.1, 50.0)
}

fn settings(exposure: f32) -> FrameSettings {
    FrameSettings { pre_exposure: exposure, background: false, sun_disc: false, specular_occlusion: true, debug: 0, cutaway: None, lightmap: true }
}

fn close(a: f32, b: f32, tolerance: f32) -> bool {
    (a - b).abs() <= tolerance * b.abs().max(1e-3)
}

#[test]
fn white_lambert_under_the_reference_light_is_one() {
    let Some((_t, gpu)) = gpu() else { return };
    let mut scene = wall(white_lambert(), None);
    // 2 lux straight onto the wall.
    scene.lights.push(PunctualLight { kind: LightKind::Directional, position: Vec3::ZERO, direction: Vec3::NEG_Z, color: Vec3::ONE, intensity: 2.0, range: None });
    let c = render_center(gpu, no_sky(), &scene, &front_view(), &settings(pre_exposure(2.0)));
    // Lambert E/pi times pi/E; the (1 - F) Fresnel term of a dielectric at
    // normal incidence takes ~4 % from diffuse and returns a little specular.
    assert!(close(c.x, 1.0, 0.06) && close(c.y, c.x, 0.001), "{c:?}");
}

#[test]
fn point_light_follows_the_inverse_square_law() {
    let Some((_t, gpu)) = gpu() else { return };
    let mut near = wall(white_lambert(), None);
    let light = |d: f32| PunctualLight { kind: LightKind::Point, position: Vec3::new(0.0, 0.0, d), direction: Vec3::NEG_Z, color: Vec3::ONE, intensity: 8.0, range: None };
    near.lights.push(light(1.0));
    let mut far = wall(white_lambert(), None);
    far.lights.push(light(2.0));
    let a = render_center(gpu, no_sky(), &near, &front_view(), &settings(pre_exposure(8.0)));
    let b = render_center(gpu, no_sky(), &far, &front_view(), &settings(pre_exposure(8.0)));
    // 8 cd at 1 m gives 8 lux (= reference, ~1.0); at 2 m a quarter.
    assert!(close(a.x, 1.0, 0.06), "{a:?}");
    assert!(close(b.x / a.x, 0.25, 0.02), "{a:?} {b:?}");
}

#[test]
fn spot_light_cone_cuts_off() {
    let Some((_t, gpu)) = gpu() else { return };
    let spot = |direction: Vec3| {
        let mut s = wall(white_lambert(), None);
        s.lights.push(PunctualLight {
            kind: LightKind::Spot { inner_cone: 0.2, outer_cone: 0.3 },
            position: Vec3::new(0.0, 0.0, 1.0),
            direction,
            color: Vec3::ONE,
            intensity: 1.0,
            range: Some(10.0),
        });
        s
    };
    let on = render_center(gpu, no_sky(), &spot(Vec3::NEG_Z), &front_view(), &settings(pre_exposure(1.0)));
    let off = render_center(gpu, no_sky(), &spot(Vec3::new(1.0, 0.0, -1.0).normalize()), &front_view(), &settings(pre_exposure(1.0)));
    assert!(on.x > 0.8, "{on:?}");
    assert_eq!(off, Vec3::ZERO);
}

#[test]
fn sky_light_matches_the_requested_illuminance() {
    let Some((_t, gpu)) = gpu() else { return };
    // Wall turned to face up (+Y): rotate the palette matrix.
    let mut scene = wall(white_lambert(), None);
    scene.palette[0] = Mat4::from_rotation_x(-std::f32::consts::FRAC_PI_2);
    let env = EnvironmentSettings { sky: SkyParams::default(), sky_illuminance: 0.5, sun_illuminance: 0.0 };
    let view = View::look_at(Vec3::new(0.0, 3.0, 0.01), Vec3::ZERO, 0.5, 1.0, 0.1, 50.0);
    let c = render_center(gpu, env, &scene, &view, &settings(pre_exposure(0.5)));
    // Luminance of the SH irradiance on an upward surface = 0.5 -> ~1.0.
    let lum = c.dot(Vec3::new(0.2126, 0.7152, 0.0722));
    assert!(close(lum, 1.0, 0.1), "{c:?} {lum}");
}

#[test]
fn background_cube_matches_the_cpu_sky() {
    let Some((_t, gpu)) = gpu() else { return };
    let empty = PbrScene { streams: Vec::new(), draws: Vec::new(), materials: vec![Material::fallback()], textures: Vec::new(), images: Vec::new(), palette: Vec::new(), lights: Vec::new(), bounds_min: Vec3::ZERO, bounds_max: Vec3::ZERO };
    let sky = SkyParams::default();
    let env = EnvironmentSettings { sky, sky_illuminance: 1.0, sun_illuminance: 0.0 };
    let data = pbr::env::EnvironmentData::build(&env);
    let mut frame = settings(1.0);
    frame.background = true;
    for direction in [Vec3::new(1.0, 0.3, 0.0), Vec3::new(0.0, 0.5, -1.0), Vec3::new(-0.7, 0.2, 0.7), Vec3::new(0.2, 1.0, 0.1)] {
        let d = direction.normalize();
        let up = if d.y > 0.9 { Vec3::Z } else { Vec3::Y };
        let view = View { view: glam::camera::rh::view::look_at_mat4(Vec3::ZERO, d, up), projection: glam::camera::rh::proj::directx::perspective(0.05, 1.0, 0.1, 10.0), position: Vec3::ZERO };
        let c = render_center(gpu, env, &empty, &view, &frame);
        let expected = sky.radiance(d) * data.sky_scale;
        assert!((c - expected).length() <= expected.length() * 0.05, "{d:?}: {c:?} vs {expected:?}");
    }
}

/// A 1x1 PNG of one colour.
fn png(rgba: [u8; 4]) -> Vec<u8> {
    let mut out = Vec::new();
    image::RgbaImage::from_pixel(1, 1, image::Rgba(rgba))
        .write_to(&mut std::io::Cursor::new(&mut out), image::ImageFormat::Png)
        .unwrap();
    out
}

#[test]
fn normal_maps_tilt_towards_texture_up_and_right() {
    let Some((_t, gpu)) = gpu() else { return };
    // Light from above (or from the right) and in front; a normal tilted
    // towards it gets more light. Texture +Y is up, +X is right (u).
    let shade = |rgb: Option<[u8; 3]>, light_from: Vec3, tangents: Option<[f32; 4]>| {
        let mut material = white_lambert();
        let mut scene;
        if let Some(c) = rgb {
            material.normal_tex = Some(TexRef { texture: 0, tex_coord: 0, offset: [0.0, 0.0], scale: [1.0, 1.0], rotation: 0.0 });
            scene = wall(material, tangents);
            scene.textures.push(TextureSrc { image: Some(0), sampler: SamplerDesc::default(), extension_source: None });
            scene.images.push(ImageSrc { name: "n".into(), mime_type: None, format: ImageFormat::Png, size: Some((1, 1)), bytes: png([c[0], c[1], c[2], 255]) });
        } else {
            scene = wall(material, tangents);
        }
        scene.lights.push(PunctualLight {
            kind: LightKind::Directional,
            position: Vec3::ZERO,
            direction: -(light_from + Vec3::Z).normalize(),
            color: Vec3::ONE,
            intensity: 1.0,
            range: None,
        });
        render_center(gpu, no_sky(), &scene, &front_view(), &settings(1.0)).x
    };
    for tangents in [None, Some([1.0, 0.0, 0.0, 1.0])] {
        for (axis, toward, away, light) in [
            ("+Y", [128, 230, 180], [128, 30, 180], Vec3::Y),
            ("+X", [230, 128, 180], [30, 128, 180], Vec3::X),
        ] {
            let flat = shade(None, light, tangents);
            let a = shade(Some(toward), light, tangents);
            let b = shade(Some(away), light, tangents);
            assert!(a > flat * 1.1 && b < flat * 0.9, "{axis}, tangents {tangents:?}: toward {a} flat {flat} away {b}");
        }
    }
}

#[test]
fn cutaway_removes_only_what_hides_the_box() {
    let Some((_t, gpu)) = gpu() else { return };
    let mut scene = wall(white_lambert(), None);
    scene.lights.push(PunctualLight { kind: LightKind::Directional, position: Vec3::ZERO, direction: Vec3::NEG_Z, color: Vec3::ONE, intensity: 1.0, range: None });
    let with = |cutaway| FrameSettings { cutaway, ..settings(pre_exposure(1.0)) };
    // A box behind the wall (seen from z = 3): the wall in front of it goes.
    let behind = Some((Vec3::new(-0.3, -0.3, -1.0), Vec3::new(0.3, 0.3, -0.5)));
    assert_eq!(render_center(gpu, no_sky(), &scene, &front_view(), &with(behind)), Vec3::ZERO);
    // A box between the camera and the wall: the wall stays.
    let in_front = Some((Vec3::new(-0.3, -0.3, 1.0), Vec3::new(0.3, 0.3, 1.5)));
    assert!(render_center(gpu, no_sky(), &scene, &front_view(), &with(in_front)).x > 0.8);
    // A box the wall passes through (like the floor under the feet): stays.
    let through = Some((Vec3::new(-0.3, -0.3, -0.2), Vec3::new(0.3, 0.3, 0.2)));
    assert!(render_center(gpu, no_sky(), &scene, &front_view(), &with(through)).x > 0.8);
    // A box behind the wall but off to the side: the centre stays.
    let aside = Some((Vec3::new(1.5, -0.3, -1.0), Vec3::new(1.9, 0.3, -0.5)));
    assert!(render_center(gpu, no_sky(), &scene, &front_view(), &with(aside)).x > 0.8);
}

#[test]
fn an_occluder_casts_a_shadow_only_when_shadows_are_on() {
    use pbr::shadow::{box_depth, shadow_uniform, ShadowSettings, StaticKey, DYNAMIC_SIZE};
    let Some((_t, gpu)) = gpu() else { return };
    // The wall, plus a 0.6 m square 1 m in front of it.
    let mut scene = wall(white_lambert(), None);
    let base = scene.streams[0].vertices.len() as u32;
    let v = |x: f32, y: f32| Vertex { position: [x, y, 1.0], normal: [0.0, 0.0, 1.0], uv: [0.0, 0.0], joints: [0; 4], weights: [1.0, 0.0, 0.0, 0.0] };
    scene.streams[0].vertices.extend([v(-0.3, 0.3), v(0.3, 0.3), v(0.3, -0.3), v(-0.3, -0.3)]);
    scene.draws.push(MeshDraw { stream: 0, indices: vec![base, base + 3, base + 2, base, base + 2, base + 1], material: 0, palette: 0, sort_center: Vec3::new(0.0, 0.0, 1.0) });
    // The sun from straight behind the camera.
    scene.lights.push(PunctualLight { kind: LightKind::Directional, position: Vec3::ZERO, direction: Vec3::NEG_Z, color: Vec3::ONE, intensity: 1.0, range: None });
    let mut renderer = PbrRenderer::new(&gpu.device, &gpu.queue, 1, no_sky());
    let gpu_scene = renderer.upload(&gpu.device, &gpu.queue, &scene);
    let towards = Vec3::Z;
    let key = StaticKey { towards_light: towards, center: Vec3::ZERO, radius: 3.0, scene: 1 };
    let depth = box_depth(towards, Vec3::ZERO, Vec3::splat(-2.0), Vec3::splat(2.0));
    let mut encoder = gpu.device.create_command_encoder(&Default::default());
    let (static_view, drew) = renderer.prepare_static_shadow(&gpu.queue, &mut encoder, Some(&gpu_scene), key, depth, None);
    assert!(drew);
    renderer.clear_dynamic_shadow(&mut encoder);
    gpu.queue.submit([encoder.finish()]);
    // Unchanged key: no redraw.
    let mut encoder = gpu.device.create_command_encoder(&Default::default());
    assert!(!renderer.prepare_static_shadow(&gpu.queue, &mut encoder, Some(&gpu_scene), key, depth, None).1);
    gpu.queue.submit([encoder.finish()]);
    let dynamic_view = pbr::shadow::light_view_proj(towards, Vec3::ZERO, 1.0, (-1.0, 1.0), DYNAMIC_SIZE);
    // Look at the wall from the side of the occluder's line of light: the
    // point (0, 0) on the wall is behind the occluder, (1.2, 0) is not.
    // The camera stands between the occluder and the wall.
    let view = |x: f32| View::look_at(Vec3::new(x, 0.0, 0.5), Vec3::new(x, 0.0, 0.0), 0.2, 1.0, 0.05, 50.0);
    for (on, center_lit) in [(true, false), (false, true)] {
        let settings = ShadowSettings { enabled: on, ..ShadowSettings::default() };
        let uniform = shadow_uniform(&settings, towards, static_view, dynamic_view);
        renderer.shadows_mut().write(&gpu.queue, uniform);
        let behind = render_with(gpu, &renderer, &gpu_scene, &view(0.0), &settings_frame(pre_exposure(1.0)));
        let beside = render_with(gpu, &renderer, &gpu_scene, &view(1.2), &settings_frame(pre_exposure(1.0)));
        assert!(beside.x > 0.8, "beside: {beside:?}");
        if center_lit {
            assert!(behind.x > 0.8, "no shadows: {behind:?}");
        } else {
            assert!(behind.x < 0.05, "in the shadow: {behind:?}");
        }
    }
}

fn settings_frame(exposure: f32) -> FrameSettings {
    FrameSettings { pre_exposure: exposure, background: false, sun_disc: false, specular_occlusion: true, debug: 0, cutaway: None, lightmap: true }
}

/// Like `render_center`, with a renderer and scene already set up.
fn render_with(gpu: &Headless, renderer: &PbrRenderer, scene: &pbr::GpuScene, view: &View, settings: &FrameSettings) -> Vec3 {
    let make = |format, usage| {
        gpu.device.create_texture(&wgpu::TextureDescriptor {
            label: None,
            size: wgpu::Extent3d { width: SIZE, height: SIZE, depth_or_array_layers: 1 },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format,
            usage,
            view_formats: &[],
        })
    };
    let color = make(HDR_FORMAT, wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::COPY_SRC);
    let depth = make(DEPTH_FORMAT, wgpu::TextureUsages::RENDER_ATTACHMENT);
    let (cv, dv) = (color.create_view(&Default::default()), depth.create_view(&Default::default()));
    let mut encoder = gpu.device.create_command_encoder(&Default::default());
    renderer.encode(&gpu.queue, &mut encoder, &Targets { color: &cv, resolve: None, depth: &dv }, scene, view, settings, None);
    gpu.queue.submit([encoder.finish()]);
    let bytes = gpu.read_texture(&color).unwrap();
    let i = ((SIZE / 2 * SIZE + SIZE / 2) * 8) as usize;
    let c = |k: usize| f16_to_f32(u16::from_le_bytes([bytes[i + 2 * k], bytes[i + 2 * k + 1]]));
    Vec3::new(c(0), c(1), c(2))
}

/// A Vulkan device with ray query (no DXC needed), when the GPU has it.
fn ray_query_device() -> Option<(wgpu::Device, wgpu::Queue)> {
    let mut descriptor = wgpu::InstanceDescriptor::new_without_display_handle_from_env();
    descriptor.backends = wgpu::Backends::VULKAN;
    let instance = wgpu::Instance::new(descriptor);
    let adapter = pollster::block_on(instance.request_adapter(&wgpu::RequestAdapterOptions::default())).ok()?;
    if !adapter.features().contains(wgpu::Features::EXPERIMENTAL_RAY_QUERY) {
        return None;
    }
    let mut limits = wgpu::Limits::default().using_minimum_supported_acceleration_structure_values();
    let have = adapter.limits();
    limits.max_blas_geometry_count = have.max_blas_geometry_count;
    limits.max_blas_primitive_count = have.max_blas_primitive_count;
    limits.max_tlas_instance_count = have.max_tlas_instance_count;
    pollster::block_on(adapter.request_device(&wgpu::DeviceDescriptor {
        label: Some("pbr ray query test"),
        required_features: wgpu::Features::EXPERIMENTAL_RAY_QUERY,
        required_limits: limits,
        // SAFETY: only wgpu's validated ray-query API is used.
        experimental_features: unsafe { wgpu::ExperimentalFeatures::enabled() },
        ..Default::default()
    }))
    .ok()
}

#[test]
fn ray_traced_shadows_match_the_occluder() {
    use pbr::shadow::{shadow_uniform, with_rays, ShadowSettings, DYNAMIC_SIZE, STATIC_SIZE};
    let Some((_t, _)) = gpu() else { return };
    let Some((device, queue)) = ray_query_device() else {
        eprintln!("skipping: no ray query on Vulkan");
        return;
    };
    // The wall and a 0.6 m square 1 m in front of it, a shelled box around
    // nothing: as in the shadow-map test.
    let mut scene = wall(white_lambert(), None);
    let base = scene.streams[0].vertices.len() as u32;
    let v = |x: f32, y: f32| Vertex { position: [x, y, 1.0], normal: [0.0, 0.0, 1.0], uv: [0.0, 0.0], joints: [0; 4], weights: [1.0, 0.0, 0.0, 0.0] };
    scene.streams[0].vertices.extend([v(-0.3, 0.3), v(0.3, 0.3), v(0.3, -0.3), v(-0.3, -0.3)]);
    scene.draws.push(MeshDraw { stream: 0, indices: vec![base, base + 3, base + 2, base, base + 2, base + 1], material: 0, palette: 0, sort_center: Vec3::new(0.0, 0.0, 1.0) });
    scene.lights.push(PunctualLight { kind: LightKind::Directional, position: Vec3::ZERO, direction: Vec3::NEG_Z, color: Vec3::ONE, intensity: 1.0, range: None });
    let mut renderer = PbrRenderer::new(&device, &queue, 1, no_sky());
    assert!(renderer.ray_query());
    let gpu_scene = renderer.upload(&device, &queue, &scene);
    assert!(gpu_scene.tlas().is_some());
    // Empty maps; the rays do the scene.
    let mut encoder = device.create_command_encoder(&Default::default());
    renderer.clear_static_shadow(&mut encoder);
    renderer.clear_dynamic_shadow(&mut encoder);
    queue.submit([encoder.finish()]);
    let towards = Vec3::Z;
    let maps = (
        pbr::shadow::light_view_proj(towards, Vec3::ZERO, 3.0, (-2.0, 2.0), STATIC_SIZE),
        pbr::shadow::light_view_proj(towards, Vec3::ZERO, 1.0, (-1.0, 1.0), DYNAMIC_SIZE),
    );
    let render = |renderer: &PbrRenderer, x: f32| {
        let make = |format, usage| {
            device.create_texture(&wgpu::TextureDescriptor {
                label: None,
                size: wgpu::Extent3d { width: SIZE, height: SIZE, depth_or_array_layers: 1 },
                mip_level_count: 1,
                sample_count: 1,
                dimension: wgpu::TextureDimension::D2,
                format,
                usage,
                view_formats: &[],
            })
        };
        let color = make(HDR_FORMAT, wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::COPY_SRC);
        let depth = make(DEPTH_FORMAT, wgpu::TextureUsages::RENDER_ATTACHMENT);
        let (cv, dv) = (color.create_view(&Default::default()), depth.create_view(&Default::default()));
        let view = View::look_at(Vec3::new(x, 0.0, 0.5), Vec3::new(x, 0.0, 0.0), 0.2, 1.0, 0.05, 50.0);
        let mut encoder = device.create_command_encoder(&Default::default());
        renderer.encode(&queue, &mut encoder, &Targets { color: &cv, resolve: None, depth: &dv }, &gpu_scene, &view, &settings_frame(pre_exposure(1.0)), None);
        // Read the centre texel back.
        let row = (SIZE * 8).div_ceil(256) * 256;
        let buffer = device.create_buffer(&wgpu::BufferDescriptor { label: None, size: (row * SIZE) as u64, usage: wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::MAP_READ, mapped_at_creation: false });
        encoder.copy_texture_to_buffer(
            color.as_image_copy(),
            wgpu::TexelCopyBufferInfo { buffer: &buffer, layout: wgpu::TexelCopyBufferLayout { offset: 0, bytes_per_row: Some(row), rows_per_image: Some(SIZE) } },
            wgpu::Extent3d { width: SIZE, height: SIZE, depth_or_array_layers: 1 },
        );
        queue.submit([encoder.finish()]);
        buffer.slice(..).map_async(wgpu::MapMode::Read, |_| {});
        device.poll(wgpu::PollType::wait_indefinitely()).unwrap();
        let bytes = buffer.slice(..).get_mapped_range().expect("mapped").to_vec();
        let i = ((SIZE / 2) * row + (SIZE / 2) * 8) as usize;
        f16_to_f32(u16::from_le_bytes([bytes[i], bytes[i + 1]]))
    };
    let settings = ShadowSettings::default();
    renderer.shadows_mut().write(&queue, with_rays(shadow_uniform(&settings, towards, maps.0, maps.1), 4, 0.5, false));
    assert!(render(&renderer, 0.0) < 0.05, "behind the occluder");
    assert!(render(&renderer, 1.2) > 0.8, "beside it");
    // No rays: the (empty) maps, nothing in shadow.
    renderer.shadows_mut().write(&queue, shadow_uniform(&settings, towards, maps.0, maps.1));
    assert!(render(&renderer, 0.0) > 0.8, "maps are empty");
}

#[test]
fn baked_lightmap_lights_the_diffuse() {
    let Some((_t, gpu)) = gpu() else { return };
    let renderer = PbrRenderer::new(&gpu.device, &gpu.queue, 1, no_sky());
    let mut scene = renderer.upload(&gpu.device, &gpu.queue, &wall(white_lambert(), None));
    // One texel: irradiance / pi = 0.25 (half floats 0x3400, alpha 1.0).
    let texel: Vec<u8> = [0x3400u16, 0x3400, 0x3400, 0x3C00].iter().flat_map(|v| v.to_le_bytes()).collect();
    renderer.set_lightmap(&gpu.device, &gpu.queue, &mut scene, Some((1, 1, &texel)));
    assert!(scene.has_lightmap());
    let lit = render_with(gpu, &renderer, &scene, &front_view(), &settings_frame(pre_exposure(1.0)));
    // Diffuse radiance = albedo x lightmap = 0.25, times pi / 1.
    assert!(close(lit.x, 0.25 * std::f32::consts::PI, 0.02), "{lit:?}");
    let off = render_with(gpu, &renderer, &scene, &front_view(), &FrameSettings { lightmap: false, ..settings_frame(pre_exposure(1.0)) });
    assert!(off.x < 0.01, "no lights, no sky, lightmap off: {off:?}");
    renderer.set_lightmap(&gpu.device, &gpu.queue, &mut scene, None);
    assert!(!scene.has_lightmap());
}
