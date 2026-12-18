//! Local catalog thumbnails shared by both bubble surfaces. Prefer the
//! author-provided image, otherwise draw the asset's own rest geometry.
use glam::{Vec2, Vec3};
use image::{ImageReader, Rgba, RgbaImage};
use std::io::{Cursor, Read, Seek, SeekFrom};
use std::path::Path;

const SIZE: u32 = 96;

fn decode(bytes: &[u8]) -> Option<RgbaImage> {
    let mut reader = ImageReader::new(Cursor::new(bytes)).with_guessed_format().ok()?;
    let mut limits = image::Limits::default();
    limits.max_image_width = Some(4096);
    limits.max_image_height = Some(4096);
    limits.max_alloc = Some(64 * 1024 * 1024);
    reader.limits(limits);
    let image = reader.decode().ok()?;
    Some(if image.width() <= SIZE && image.height() <= SIZE { image.to_rgba8() } else { image.thumbnail(SIZE, SIZE).to_rgba8() })
}

// Read only the JSON and the thumbnail buffer view of a binary VRM.
fn vrm_portrait(path: &Path) -> Option<RgbaImage> {
    let mut file = std::fs::File::open(path).ok()?;
    let mut header = [0u8; 20];
    file.read_exact(&mut header).ok()?;
    let length = crate::glb::json_length(&header).ok()?;
    if length > 8 << 20 {
        return None;
    }
    let mut json = vec![0; length];
    file.read_exact(&mut json).ok()?;
    let doc: serde_json::Value = serde_json::from_slice(&json).ok()?;
    let image_id = doc
        .pointer("/extensions/VRMC_vrm/meta/thumbnailImage")
        .and_then(|n| n.as_u64())
        .or_else(|| {
            let texture = doc.pointer("/extensions/VRM/meta/texture")?.as_u64()? as usize;
            doc["textures"].get(texture)?.get("source")?.as_u64()
        })? as usize;
    let image = doc["images"].get(image_id)?;
    let view = doc["bufferViews"].get(image["bufferView"].as_u64()? as usize)?;
    if view["buffer"].as_u64()? != 0 {
        return None;
    }
    let offset = view.get("byteOffset").and_then(|n| n.as_u64()).unwrap_or(0);
    let count = view["byteLength"].as_u64()?;
    if count == 0 || count > 8 << 20 {
        return None;
    }
    let mut bin = [0u8; 8];
    file.read_exact(&mut bin).ok()?;
    let bin_len = u32::from_le_bytes(bin[..4].try_into().ok()?) as u64;
    if &bin[4..] != b"BIN\0" || offset.checked_add(count)? > bin_len {
        return None;
    }
    file.seek(SeekFrom::Current(i64::try_from(offset).ok()?)).ok()?;
    let mut bytes = vec![0; count as usize];
    file.read_exact(&mut bytes).ok()?;
    decode(&bytes)
}

/// The caller supplies the catalog root for the kind. Only single catalog
/// names can resolve; canonicalization also rejects links outside that root.
pub fn image(root: &Path, name: &str) -> Option<RgbaImage> {
    let vrm = name.to_ascii_lowercase().ends_with(".vrm");
    if vrm {
        crate::server::validate_name(name).ok()?;
    } else {
        crate::scenery::validate_scene_name(name).ok()?;
    }
    let root = root.canonicalize().ok()?;
    let path = root.join(name).canonicalize().ok()?;
    if !path.starts_with(&root) || !path.is_file() {
        return None;
    }
    if let Some(thumbnail) = path.with_extension("png").canonicalize().ok().or_else(|| {
        (!vrm && path.parent()? != root)
            .then(|| path.with_file_name("preview.png").canonicalize().ok())
            .flatten()
    }) && thumbnail.starts_with(&root)
        && thumbnail.metadata().ok()?.len() <= 8 << 20
        && let Some(pixels) = std::fs::read(thumbnail).ok().and_then(|bytes| decode(&bytes))
    {
        return Some(pixels);
    }
    if vrm {
        if let Some(portrait) = vrm_portrait(&path) {
            return Some(portrait);
        }
        let m = crate::model::load_file(&path).ok()?;
        let mut raster = Raster::new(m.bounds_min, m.bounds_max, true)?;
        for draw in &m.draws {
            let stream = &m.streams[draw.stream];
            let pos = |index: u32| {
                let v = &stream.vertices[index as usize];
                let local = Vec3::from(v.position);
                let mut world = Vec3::ZERO;
                for (&joint, &weight) in v.joints.iter().zip(v.weights.iter()) {
                    if weight > 0.0
                        && let Some(mat) = m.palette.get(draw.joint_offset as usize + joint as usize)
                    {
                        world += mat.transform_point3(local) * weight;
                    }
                }
                world
            };
            raster.mesh(&draw.indices, pos, m.materials[draw.material].base_color);
        }
        Some(raster.pixels)
    } else {
        let scene = scene::load_file(&path).ok()?;
        let mut raster = Raster::new(scene.bounds_min, scene.bounds_max, false)?;
        for draw in &scene.draws {
            let vertices = &scene.streams[draw.stream].vertices;
            let world = scene.palette[draw.joint_offset as usize];
            raster.mesh(
                &draw.indices,
                |i| world.transform_point3(Vec3::from(vertices[i as usize].position)),
                scene.materials[draw.material].base_color,
            );
        }
        Some(raster.pixels)
    }
}

struct Raster {
    pixels: RgbaImage,
    depth: Vec<f32>,
    center: Vec3,
    right: Vec3,
    up: Vec3,
    eye: Vec3,
    scale: f32,
}

impl Raster {
    fn new(min: Vec3, max: Vec3, character: bool) -> Option<Self> {
        let eye = if character {
            Vec3::new(0.1, 0.08, 1.0)
        } else {
            Vec3::new(1.0, 0.8, 1.4)
        }
        .normalize();
        let right = Vec3::Y.cross(eye).normalize();
        let up = eye.cross(right);
        let extent = max - min;
        let span = extent.dot(right.abs()).max(extent.dot(up.abs()));
        if !span.is_finite() || span <= 0.0 {
            return None;
        }
        Some(Self {
            pixels: RgbaImage::from_pixel(SIZE, SIZE, Rgba([32, 34, 38, 255])),
            depth: vec![f32::NEG_INFINITY; (SIZE * SIZE) as usize],
            center: (min + max) * 0.5,
            right,
            up,
            eye,
            scale: (SIZE - 8) as f32 / span,
        })
    }

    fn mesh(&mut self, indices: &[u32], position: impl Fn(u32) -> Vec3, tint: [f32; 4]) {
        for tri in indices.chunks_exact(3) {
            let project = |index| {
                let point = position(index) - self.center;
                Vec3::new(
                    SIZE as f32 * 0.5 + point.dot(self.right) * self.scale,
                    SIZE as f32 * 0.5 - point.dot(self.up) * self.scale,
                    point.dot(self.eye) * self.scale,
                )
            };
            let (a, b, c) = (project(tri[0]), project(tri[1]), project(tri[2]));
            let normal = (b - a).cross(c - a);
            if !normal.is_finite() || normal.z.abs() < 0.001 {
                continue;
            }
            let shade = 0.38 + 0.62 * normal.normalize().dot(Vec3::new(-0.35, -0.65, 0.67)).abs();
            let channel = |linear: f32| (255.0 * (linear.max(0.0) * shade).sqrt()).clamp(0.0, 255.0) as u8;
            let color = Rgba([channel(tint[0]), channel(tint[1]), channel(tint[2]), 255]);
            let lo = a.min(b).min(c).floor().max(Vec3::ZERO);
            let hi = a.max(b).max(c).ceil().min(Vec3::splat((SIZE - 1) as f32));
            for y in lo.y as i32..=hi.y as i32 {
                for x in lo.x as i32..=hi.x as i32 {
                    let d = Vec2::new(x as f32 + 0.5, y as f32 + 0.5) - a.truncate();
                    let u = d.perp_dot((c - a).truncate()) / normal.z;
                    let v = (b - a).truncate().perp_dot(d) / normal.z;
                    if u < 0.0 || v < 0.0 || u + v > 1.0 {
                        continue;
                    }
                    let z = a.z + u * (b.z - a.z) + v * (c.z - a.z);
                    let at = (y as u32 * SIZE + x as u32) as usize;
                    if z > self.depth[at] {
                        self.depth[at] = z;
                        self.pixels.put_pixel(x as u32, y as u32, color);
                    }
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn hair_sample_picker_matches_its_authored_portrait() {
        let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("models");
        let name = "vroid-hairsample-female/HairSample_Female.vrm";
        let path = root.join(name);
        if !path.exists() { eprintln!("skipped: the HairSample fixture is not installed"); return; }
        let loaded = crate::model::load_file(&path).unwrap();
        let authored = loaded.images.iter().find(|img| img.name == "Thumbnail").unwrap().range.clone().unwrap();
        let source = image::load_from_memory(&loaded.data[authored]).unwrap();
        let expected = source.thumbnail(SIZE,SIZE).to_rgba8();
        let actual = image(&root,name).unwrap();
        assert_eq!(actual.dimensions(), expected.dimensions());
        assert!(actual.as_raw() == expected.as_raw(), "the picker must show the artist's actual image");
    }

    #[test]
    fn picker_reads_embedded_portraits_and_draws_unillustrated_scenes() {
        let folder = std::env::temp_dir().join(format!("yugodo-bubble-preview-{}", std::process::id()));
        std::fs::create_dir_all(&folder).unwrap();
        let red = RgbaImage::from_pixel(8, 8, Rgba([200, 40, 30, 255]));
        let mut png = Cursor::new(Vec::new());
        red.write_to(&mut png, image::ImageFormat::Png).unwrap();
        let bytes = png.into_inner();
        let portrait = json!({
            "asset":{"version":"2.0"}, "extensions":{"VRMC_vrm":{"meta":{"thumbnailImage":0}}},
            "images":[{"bufferView":0}],"bufferViews":[{"buffer":0,"byteLength":bytes.len()}]
        });
        let vrm = folder.join("portrait.vrm");
        std::fs::write(&vrm, crate::glb::build(portrait.to_string().as_bytes(), Some(&bytes))).unwrap();
        let actual = image(&folder, "portrait.vrm").unwrap();
        assert!(actual.pixels().all(|p| *p == Rgba([200, 40, 30, 255])));
        let scene = json!({
            "asset":{"version":"2.0"}, "buffers":[{"byteLength":36}],
            "bufferViews":[{"buffer":0,"byteLength":36}],
            "accessors":[{"bufferView":0,"componentType":5126,"type":"VEC3","count":3}],
            "meshes":[{"primitives":[{"attributes":{"POSITION":0}}]}],
            "nodes":[{"mesh":0}], "scene":0, "scenes":[{"nodes":[0]}]
        });
        let points: Vec<u8> = [-1f32, 0., 0., 1., 0., 0., 0., 1., 0.]
            .into_iter()
            .flat_map(f32::to_le_bytes)
            .collect();
        let file = folder.join("triangle.glb");
        std::fs::write(&file, crate::glb::build(scene.to_string().as_bytes(), Some(&points))).unwrap();
        let actual = image(&folder, "triangle.glb").unwrap();
        assert_eq!(actual.dimensions(), (SIZE, SIZE));
        assert!(actual.pixels().any(|pixel| pixel != actual.get_pixel(0, 0)));
        assert!(image(&folder, "../triangle.glb").is_none());
        std::fs::remove_file(file).unwrap();
        std::fs::remove_file(vrm).unwrap();
        std::fs::remove_dir(folder).unwrap();
    }
}
