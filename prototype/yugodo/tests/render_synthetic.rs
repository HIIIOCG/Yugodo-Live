//! Pixel-exact renderer checks on a synthetic VRM 1.0 file built in memory.
//!
//! The file is a grid of unit quads, one material feature per quad, so that
//! each rule can be checked by reading back a pixel at a known position:
//! texture orientation, sRGB round trip, KHR_texture_transform, MASK cut-out,
//! BLEND arithmetic, back-face culling, double-sided rendering, the MToon
//! lit / shade choice, how that choice follows the light, and the
//! render-queue order of blended layers.
//!
//! Skipped (with a message) on a machine without a usable GPU.

use glam::Vec3;
use serde_json::{Value, json};
use yugodo::camera::{self, Subject, View};
use yugodo::light::Lighting;
use yugodo::model;
use yugodo::render::{self, Frame, Gpu};

const SIZE: u32 = 512;

/// Accumulates the binary chunk and the bufferViews / accessors describing it.
#[derive(Default)]
struct Builder {
    bin: Vec<u8>,
    views: Vec<Value>,
    accessors: Vec<Value>,
}

impl Builder {
    fn view(&mut self, bytes: &[u8]) -> usize {
        while !self.bin.len().is_multiple_of(4) {
            self.bin.push(0);
        }
        self.views
            .push(json!({"buffer": 0, "byteOffset": self.bin.len(), "byteLength": bytes.len()}));
        self.bin.extend_from_slice(bytes);
        self.views.len() - 1
    }

    fn floats(&mut self, data: &[f32], ty: &str, components: usize) -> usize {
        let view = self.view(bytemuck::cast_slice(data));
        self.accessors.push(json!({
            "bufferView": view, "componentType": 5126, "count": data.len() / components, "type": ty
        }));
        self.accessors.len() - 1
    }

    fn indices(&mut self, data: &[u16]) -> usize {
        let view = self.view(bytemuck::cast_slice(data));
        self.accessors.push(json!({
            "bufferView": view, "componentType": 5123, "count": data.len(), "type": "SCALAR"
        }));
        self.accessors.len() - 1
    }

    /// A 1x1 quad in the XY plane centred on (x, y). `front` quads are wound
    /// counter-clockwise as seen from +Z (where the camera is).
    fn quad(&mut self, x: f32, y: f32, front: bool, normal: [f32; 3], material: usize) -> Value {
        let (l, r, b, t) = (x - 0.5, x + 0.5, y - 0.5, y + 0.5);
        // Bottom-left, bottom-right, top-right, top-left.
        let position = self.floats(&[l, b, 0.0, r, b, 0.0, r, t, 0.0, l, t, 0.0], "VEC3", 3);
        let normals: Vec<f32> = normal.iter().copied().cycle().take(12).collect();
        let normal = self.floats(&normals, "VEC3", 3);
        // glTF: UV (0, 0) is the top-left corner of the image.
        let uv = self.floats(&[0.0, 1.0, 1.0, 1.0, 1.0, 0.0, 0.0, 0.0], "VEC2", 2);
        let indices = if front {
            [0u16, 1, 2, 0, 2, 3]
        } else {
            [0u16, 2, 1, 0, 3, 2]
        };
        let indices = self.indices(&indices);
        json!({
            "attributes": {"POSITION": position, "NORMAL": normal, "TEXCOORD_0": uv},
            "indices": indices,
            "material": material
        })
    }
}

fn png(width: u32, height: u32, pixels: &[[u8; 4]]) -> Vec<u8> {
    use image::ImageEncoder;
    let raw: Vec<u8> = pixels.iter().flatten().copied().collect();
    let mut out = Vec::new();
    image::codecs::png::PngEncoder::new(&mut out)
        .write_image(&raw, width, height, image::ExtendedColorType::Rgba8)
        .expect("encode test texture");
    out
}

fn glb(json: &Value, bin: &[u8]) -> Vec<u8> {
    let mut json = json.to_string().into_bytes();
    while !json.len().is_multiple_of(4) {
        json.push(b' ');
    }
    let mut bin = bin.to_vec();
    while !bin.len().is_multiple_of(4) {
        bin.push(0);
    }
    let total = 12 + 8 + json.len() + 8 + bin.len();
    let mut out = Vec::with_capacity(total);
    out.extend_from_slice(b"glTF");
    out.extend_from_slice(&2u32.to_le_bytes());
    out.extend_from_slice(&(total as u32).to_le_bytes());
    out.extend_from_slice(&(json.len() as u32).to_le_bytes());
    out.extend_from_slice(b"JSON");
    out.extend_from_slice(&json);
    out.extend_from_slice(&(bin.len() as u32).to_le_bytes());
    out.extend_from_slice(b"BIN\0");
    out.extend_from_slice(&bin);
    out
}

const RED: [u8; 3] = [255, 0, 0];
const GREEN: [u8; 3] = [0, 255, 0];
const BLUE: [u8; 3] = [0, 0, 255];
const GREY: [u8; 3] = [128, 128, 128];
const WHITE: [u8; 3] = [255, 255, 255];

/// Centres of the nine quads: three columns, three rows.
const COLUMNS: [f32; 3] = [-1.2, 0.0, 1.2];
const ROWS: [f32; 3] = [3.0, 1.8, 0.6];

fn build_scene() -> Vec<u8> {
    let mut b = Builder::default();

    // Texture 0: 2x2, a different colour in every corner.
    let corners = png(
        2,
        2,
        &[
            [255, 0, 0, 255],
            [0, 255, 0, 255],
            [0, 0, 255, 255],
            [128, 128, 128, 255],
        ],
    );
    // Texture 1: 2x1, left texel fully transparent (magenta), right texel opaque white.
    let half = png(2, 1, &[[255, 0, 255, 0], [255, 255, 255, 255]]);
    let corners_view = b.view(&corners);
    let half_view = b.view(&half);

    let unlit = json!({"KHR_materials_unlit": {}});
    let flat_toon = |rgb: [f32; 3], offset: i32| {
        json!({"VRMC_materials_mtoon": {
            "specVersion": "1.0", "shadeColorFactor": rgb, "renderQueueOffsetNumber": offset
        }})
    };
    let materials = json!([
        // 0: plain texture.
        {"pbrMetallicRoughness": {"baseColorTexture": {"index": 0}}, "extensions": unlit},
        // 1: the right half of the texture, through KHR_texture_transform.
        {"pbrMetallicRoughness": {"baseColorTexture": {"index": 0, "extensions": {
            "KHR_texture_transform": {"offset": [0.5, 0.0], "scale": [0.5, 1.0]}}}},
         "extensions": unlit},
        // 2: cut-out.
        {"pbrMetallicRoughness": {"baseColorTexture": {"index": 1}}, "alphaMode": "MASK",
         "alphaCutoff": 0.5, "extensions": unlit},
        // 3: half-transparent white.
        {"pbrMetallicRoughness": {"baseColorFactor": [1.0, 1.0, 1.0, 0.5]}, "alphaMode": "BLEND",
         "extensions": unlit},
        // 4: single-sided red, 5: double-sided green (both on quads facing away).
        {"pbrMetallicRoughness": {"baseColorFactor": [1.0, 0.0, 0.0, 1.0]}, "extensions": unlit},
        {"pbrMetallicRoughness": {"baseColorFactor": [0.0, 1.0, 0.0, 1.0]}, "doubleSided": true,
         "extensions": unlit},
        // 6: MToon, white when lit and red in shade.
        {"pbrMetallicRoughness": {"baseColorFactor": [1.0, 1.0, 1.0, 1.0]},
         "extensions": {"VRMC_materials_mtoon": {"specVersion": "1.0", "shadeColorFactor": [1.0, 0.0, 0.0]}}},
        // 7 and 8: two opaque-looking blended layers on the same spot. Green
        // comes first in the file but has the later render queue.
        {"pbrMetallicRoughness": {"baseColorFactor": [0.0, 1.0, 0.0, 1.0]}, "alphaMode": "BLEND",
         "extensions": flat_toon([0.0, 1.0, 0.0], 0)},
        {"pbrMetallicRoughness": {"baseColorFactor": [1.0, 0.0, 0.0, 1.0]}, "alphaMode": "BLEND",
         "extensions": flat_toon([1.0, 0.0, 0.0], -1)},
    ]);

    let towards_camera = [0.0, 0.0, 1.0];
    let primitives = vec![
        b.quad(COLUMNS[0], ROWS[0], true, towards_camera, 0),
        b.quad(COLUMNS[1], ROWS[0], true, towards_camera, 1),
        b.quad(COLUMNS[2], ROWS[0], true, towards_camera, 2),
        b.quad(COLUMNS[0], ROWS[1], true, towards_camera, 3),
        b.quad(COLUMNS[1], ROWS[1], false, [0.0, 0.0, -1.0], 4),
        b.quad(COLUMNS[2], ROWS[1], false, [0.0, 0.0, -1.0], 5),
        b.quad(COLUMNS[0], ROWS[2], true, towards_camera, 6),
        // Same quad shape, but its normals point straight down, away from the light.
        b.quad(COLUMNS[1], ROWS[2], true, [0.0, -1.0, 0.0], 6),
        b.quad(COLUMNS[2], ROWS[2], true, towards_camera, 7),
        b.quad(COLUMNS[2], ROWS[2], true, towards_camera, 8),
    ];
    // One mesh per primitive, each on its own (unskinned) node.
    let meshes: Vec<Value> = primitives
        .iter()
        .map(|p| json!({"primitives": [p]}))
        .collect();
    let nodes: Vec<Value> = (0..meshes.len()).map(|i| json!({"mesh": i})).collect();
    let scene_nodes: Vec<usize> = (0..nodes.len()).collect();

    let json = json!({
        "asset": {"version": "2.0"},
        "scene": 0,
        "scenes": [{"nodes": scene_nodes}],
        "nodes": nodes,
        "meshes": meshes,
        "materials": materials,
        // NEAREST everywhere: every sampled value is exactly one texel.
        "samplers": [{"magFilter": 9728, "minFilter": 9728, "wrapS": 33071, "wrapT": 33071}],
        "textures": [{"source": 0, "sampler": 0}, {"source": 1, "sampler": 0}],
        "images": [
            {"bufferView": corners_view, "mimeType": "image/png"},
            {"bufferView": half_view, "mimeType": "image/png"}
        ],
        "buffers": [{"byteLength": b.bin.len()}],
        "bufferViews": b.views,
        "accessors": b.accessors,
        "extensionsUsed": ["VRMC_vrm", "VRMC_materials_mtoon", "KHR_materials_unlit", "KHR_texture_transform"],
        "extensions": {"VRMC_vrm": {"specVersion": "1.0", "meta": {"name": "synthetic"}}}
    });
    glb(&json, &b.bin)
}

fn srgb_to_linear(value: u8) -> f64 {
    let c = value as f64 / 255.0;
    if c <= 0.04045 {
        c / 12.92
    } else {
        ((c + 0.055) / 1.055).powf(2.4)
    }
}

fn linear_to_srgb(value: f64) -> u8 {
    let c = if value <= 0.003_130_8 {
        value * 12.92
    } else {
        1.055 * value.powf(1.0 / 2.4) - 0.055
    };
    (c * 255.0).round().clamp(0.0, 255.0) as u8
}

struct Shot {
    frame: Frame,
    camera: camera::Camera,
}

impl Shot {
    /// Colour of the pixel that world point (x, y, 0) projects to.
    fn at(&self, x: f32, y: f32) -> [u8; 3] {
        let ndc = self.camera.view_proj.project_point3(Vec3::new(x, y, 0.0));
        let px = ((ndc.x * 0.5 + 0.5) * self.frame.width as f32) as usize;
        let py = ((0.5 - ndc.y * 0.5) * self.frame.height as f32) as usize;
        let at = (py * self.frame.width as usize + px) * 3;
        [
            self.frame.rgb[at],
            self.frame.rgb[at + 1],
            self.frame.rgb[at + 2],
        ]
    }

    #[track_caller]
    fn expect(&self, what: &str, x: f32, y: f32, expected: [u8; 3]) {
        let actual = self.at(x, y);
        let close = actual.iter().zip(expected).all(|(a, e)| a.abs_diff(e) <= 2);
        assert!(close, "{what}: expected {expected:?}, rendered {actual:?}");
    }
}

#[test]
fn material_rules_hold_pixel_for_pixel() {
    let mut gpu = match Gpu::new() {
        Ok(gpu) => gpu,
        Err(error) if !error.starts_with("no usable GPU adapter") => {
            panic!("GPU setup failed (not a missing GPU): {error}")
        }
        Err(error) => {
            eprintln!("SKIP: no usable GPU for the synthetic render test ({error})");
            return;
        }
    };
    // Material rules only: the main light's shadows (which the quads cast
    // on each other at grazing light) would change the expected colours.
    gpu.shadow_mode = yugodo::render::ShadowMode::Off;
    let model = model::load_bytes(build_scene(), "synthetic.vrm").expect("synthetic scene loads");
    // The scene is not a character, and the loader says so; nothing else is wrong with it.
    assert_eq!(model.info.warnings, vec!["humanoid has no hips bone"]);
    // Ten primitives, but the two MToon quads sharing material 6 stay separate
    // draws (different nodes), so nothing is merged here.
    assert_eq!(model.draws.len(), 10);
    let gpu_model = gpu.upload(&model).expect("upload");
    assert!(gpu_model.warnings.is_empty(), "{:?}", gpu_model.warnings);
    assert_eq!(gpu_model.stats.textures, 2);

    let background = render::DEFAULT_BACKGROUND;
    let view = View::default();
    let frame = gpu
        .render(&gpu_model, &view, SIZE, SIZE, background)
        .expect("render");
    let camera = camera::camera(&Subject::of(&model), &view, SIZE, SIZE).expect("camera");
    let shot = Shot { frame, camera };
    let q = 0.25; // from a quad's centre to the centre of one of its quarters

    // Sanity: between the quads there is only background.
    shot.expect("gap between quads", -0.6, 2.4, background);

    // Texture orientation and exact colours (the grey texel checks sRGB: 128 in, 128 out).
    let (x, y) = (COLUMNS[0], ROWS[0]);
    shot.expect("texture top-left", x - q, y + q, RED);
    shot.expect("texture top-right", x + q, y + q, GREEN);
    shot.expect("texture bottom-left", x - q, y - q, BLUE);
    shot.expect("texture bottom-right", x + q, y - q, GREY);

    // KHR_texture_transform (offset 0.5, scale 0.5 in U): only the right
    // column of the texture is visible, stretched across the quad.
    let (x, y) = (COLUMNS[1], ROWS[0]);
    shot.expect("transformed top-left", x - q, y + q, GREEN);
    shot.expect("transformed top-right", x + q, y + q, GREEN);
    shot.expect("transformed bottom-left", x - q, y - q, GREY);
    shot.expect("transformed bottom-right", x + q, y - q, GREY);

    // MASK: the transparent half is cut away, the opaque half is solid.
    let (x, y) = (COLUMNS[2], ROWS[0]);
    shot.expect("mask, alpha 0 half", x - q, y, background);
    shot.expect("mask, alpha 1 half", x + q, y, WHITE);

    // BLEND: 50 % white over the background, mixed in linear light.
    let mixed = background.map(|c| linear_to_srgb(0.5 + 0.5 * srgb_to_linear(c)));
    shot.expect("blend 50 %", COLUMNS[0], ROWS[1], mixed);

    // Quads facing away from the camera: culled unless double-sided.
    shot.expect("single-sided back face", COLUMNS[1], ROWS[1], background);
    shot.expect("double-sided back face", COLUMNS[2], ROWS[1], GREEN);

    // MToon: lit colour where the normal faces the light, shade colour where it does not.
    shot.expect("mtoon lit", COLUMNS[0], ROWS[2], WHITE);
    shot.expect("mtoon shade", COLUMNS[1], ROWS[2], RED);

    // Blended layers on the same spot: the render queue decides, not file order.
    shot.expect("render queue order", COLUMNS[2], ROWS[2], GREEN);

    // From behind (yaw 180) the back-facing quads face the camera instead.
    let view = View {
        yaw_degrees: 180.0,
        ..View::default()
    };
    let frame = gpu
        .render(&gpu_model, &view, SIZE, SIZE, background)
        .expect("render from behind");
    let camera = camera::camera(&Subject::of(&model), &view, SIZE, SIZE).expect("camera");
    let behind = Shot { frame, camera };
    behind.expect(
        "single-sided, seen from its front",
        COLUMNS[1],
        ROWS[1],
        RED,
    );
    behind.expect(
        "double-sided, seen from its front",
        COLUMNS[2],
        ROWS[1],
        GREEN,
    );
    behind.expect(
        "front quad seen from behind is culled",
        COLUMNS[0],
        ROWS[0] + q,
        background,
    );

    // Moving the light moves the lit / shade boundary. Same camera as the
    // first shot; only the light changes.
    let view = View::default();
    let camera = camera::camera(&Subject::of(&model), &view, SIZE, SIZE).expect("camera");
    let from_behind = Lighting::from_angles(180.0, 0.0);
    let frame = gpu
        .render_lit(&gpu_model, &view, &from_behind, SIZE, SIZE, background)
        .expect("render lit from behind");
    let shot = Shot { frame, camera };
    shot.expect("mtoon facing the camera, light behind", COLUMNS[0], ROWS[2], RED);
    // Unlit materials do not care where the light is.
    shot.expect("unlit, light behind", COLUMNS[2] + q, ROWS[0], WHITE);
    shot.expect("unlit texture, light behind", COLUMNS[0] - q, ROWS[0] + q, RED);

    let from_below = Lighting::from_angles(0.0, -89.0);
    let frame = gpu
        .render_lit(&gpu_model, &view, &from_below, SIZE, SIZE, background)
        .expect("render lit from below");
    let shot = Shot { frame, camera };
    shot.expect("mtoon facing down, light below", COLUMNS[1], ROWS[2], WHITE);

    // The default light is the one `render` uses.
    let plain = gpu
        .render(&gpu_model, &view, SIZE, SIZE, background)
        .expect("render");
    let lit = gpu
        .render_lit(&gpu_model, &view, &Lighting::default(), SIZE, SIZE, background)
        .expect("render lit");
    assert!(plain.rgb == lit.rgb, "render and render_lit with the default light differ");
}
