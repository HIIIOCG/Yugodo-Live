//! Test scenes written as small glTF files in memory.

#![allow(dead_code)]

use glam::Vec3;

pub struct Mesh {
    pub positions: Vec<[f32; 3]>,
    pub normals: Vec<[f32; 3]>,
    pub indices: Vec<u32>,
    pub color: [f32; 4],
    pub emissive: [f32; 3],
    pub uv1: Option<Vec<[f32; 2]>>,
}

/// A closed box with outward faces.
pub fn cuboid(lo: Vec3, hi: Vec3, color: [f32; 4]) -> Mesh {
    let mut m = Mesh { positions: vec![], normals: vec![], indices: vec![], color, emissive: [0.0; 3], uv1: None };
    let c = (lo + hi) * 0.5;
    let h = (hi - lo) * 0.5;
    for (n, u, v) in [
        (Vec3::X, Vec3::Z, Vec3::Y),
        (Vec3::NEG_X, Vec3::Y, Vec3::Z),
        (Vec3::Y, Vec3::X, Vec3::Z),
        (Vec3::NEG_Y, Vec3::Z, Vec3::X),
        (Vec3::Z, Vec3::Y, Vec3::X),
        (Vec3::NEG_Z, Vec3::X, Vec3::Y),
    ] {
        // Corners ordered counter-clockwise seen from outside.
        let (u, v) = if u.cross(v).dot(n) > 0.0 { (u, v) } else { (v, u) };
        let base = m.positions.len() as u32;
        for (a, b) in [(-1.0, -1.0), (1.0, -1.0), (1.0, 1.0), (-1.0, 1.0)] {
            m.positions.push((c + n * (n * h).abs() + u * (u * h).abs() * a + v * (v * h).abs() * b).to_array());
            m.normals.push(n.to_array());
        }
        m.indices.extend([base, base + 1, base + 2, base, base + 2, base + 3]);
    }
    m
}

/// A square of side `size` at `centre` facing `normal` (+Y or -Y etc.).
pub fn quad(centre: Vec3, size: f32, normal: Vec3, color: [f32; 4]) -> Mesh {
    let (u, v) = if normal.y.abs() > 0.5 { (Vec3::X, Vec3::Z) } else { (Vec3::Y, normal.cross(Vec3::Y)) };
    let (u, v) = if u.cross(v).dot(normal) > 0.0 { (u, v) } else { (v, u) };
    let h = size * 0.5;
    Mesh {
        positions: [(-1.0, -1.0), (1.0, -1.0), (1.0, 1.0), (-1.0, 1.0)].iter().map(|(a, b)| (centre + u * (a * h) + v * (b * h)).to_array()).collect(),
        normals: vec![normal.to_array(); 4],
        indices: vec![0, 1, 2, 0, 2, 3],
        color,
        emissive: [0.0; 3],
        uv1: Some(vec![[0.0, 0.0], [1.0, 0.0], [1.0, 1.0], [0.0, 1.0]]),
    }
}

fn base64(bytes: &[u8]) -> String {
    const T: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::new();
    for c in bytes.chunks(3) {
        let b = [c[0], *c.get(1).unwrap_or(&0), *c.get(2).unwrap_or(&0)];
        let n = (b[0] as u32) << 16 | (b[1] as u32) << 8 | b[2] as u32;
        for k in 0..4 {
            if k <= c.len() {
                out.push(T[(n >> (18 - 6 * k) & 63) as usize] as char);
            } else {
                out.push('=');
            }
        }
    }
    out
}

/// A .gltf (JSON with an embedded buffer) holding one node per mesh.
pub fn gltf(meshes: &[Mesh]) -> Vec<u8> {
    let mut bin: Vec<u8> = Vec::new();
    let mut views = Vec::new();
    let mut accessors = Vec::new();
    let mut push = |bytes: &[u8], count: usize, ty: &str, ctype: u32, minmax: Option<(Vec3, Vec3)>, target: u32| {
        while !bin.len().is_multiple_of(4) {
            bin.push(0);
        }
        views.push(format!("{{\"buffer\":0,\"byteOffset\":{},\"byteLength\":{},\"target\":{target}}}", bin.len(), bytes.len()));
        bin.extend_from_slice(bytes);
        let mm = minmax.map(|(a, b)| format!(",\"min\":[{},{},{}],\"max\":[{},{},{}]", a.x, a.y, a.z, b.x, b.y, b.z)).unwrap_or_default();
        accessors.push(format!("{{\"bufferView\":{},\"componentType\":{ctype},\"count\":{count},\"type\":\"{ty}\"{mm}}}", views.len() - 1));
        accessors.len() - 1
    };
    let mut prims = Vec::new();
    for m in meshes {
        let (mut lo, mut hi) = (Vec3::splat(f32::INFINITY), Vec3::splat(f32::NEG_INFINITY));
        for p in &m.positions {
            lo = lo.min(Vec3::from(*p));
            hi = hi.max(Vec3::from(*p));
        }
        let p = push(bytemuck::cast_slice(&m.positions), m.positions.len(), "VEC3", 5126, Some((lo, hi)), 34962);
        let n = push(bytemuck::cast_slice(&m.normals), m.normals.len(), "VEC3", 5126, None, 34962);
        let uv1 = m.uv1.as_ref().map(|uv| push(bytemuck::cast_slice(uv), uv.len(), "VEC2", 5126, None, 34962));
        let i = push(bytemuck::cast_slice(&m.indices), m.indices.len(), "SCALAR", 5125, None, 34963);
        prims.push((p, n, uv1, i));
    }
    let meshes_json: Vec<String> = prims
        .iter()
        .enumerate()
        .map(|(k, (p, n, uv1, i))| {
            let uv = uv1.map(|u| format!(",\"TEXCOORD_1\":{u}")).unwrap_or_default();
            format!("{{\"primitives\":[{{\"attributes\":{{\"POSITION\":{p},\"NORMAL\":{n}{uv}}},\"indices\":{i},\"material\":{k}}}]}}")
        })
        .collect();
    let materials: Vec<String> = meshes
        .iter()
        .map(|m| {
            format!(
                "{{\"pbrMetallicRoughness\":{{\"baseColorFactor\":[{},{},{},{}],\"metallicFactor\":0,\"roughnessFactor\":1}},\"emissiveFactor\":[{},{},{}],\"doubleSided\":true}}",
                m.color[0], m.color[1], m.color[2], m.color[3], m.emissive[0], m.emissive[1], m.emissive[2]
            )
        })
        .collect();
    let nodes: Vec<String> = (0..meshes.len()).map(|k| format!("{{\"mesh\":{k}}}")).collect();
    let node_ids: Vec<String> = (0..meshes.len()).map(|k| k.to_string()).collect();
    format!(
        "{{\"asset\":{{\"version\":\"2.0\"}},\"scene\":0,\"scenes\":[{{\"nodes\":[{}]}}],\"nodes\":[{}],\"meshes\":[{}],\"materials\":[{}],\"buffers\":[{{\"byteLength\":{},\"uri\":\"data:application/octet-stream;base64,{}\"}}],\"bufferViews\":[{}],\"accessors\":[{}]}}",
        node_ids.join(","),
        nodes.join(","),
        meshes_json.join(","),
        materials.join(","),
        bin.len(),
        base64(&bin),
        views.join(","),
        accessors.join(",")
    )
    .into_bytes()
}

/// Ground (20 m, with a file TEXCOORD_1), a 4 x 4 m roof 2 m up, and a
/// 1 m cube standing on the ground.
pub fn shelter() -> Vec<u8> {
    let grey = [0.5, 0.5, 0.5, 1.0];
    gltf(&[
        quad(Vec3::ZERO, 20.0, Vec3::Y, grey),
        cuboid(Vec3::new(-2.0, 2.0, -2.0), Vec3::new(2.0, 2.2, 2.0), grey),
        cuboid(Vec3::new(4.0, 0.0, 4.0), Vec3::new(5.0, 1.0, 5.0), [0.8, 0.2, 0.2, 1.0]),
    ])
}

pub fn load(bytes: &[u8]) -> scene::Scene {
    scene::load_bytes(bytes, "test.gltf", None, scene::LoadOptions::default()).expect("test scene loads")
}

/// Small, fast settings with a high sun.
pub fn quick() -> bake::BakeSettings {
    let sun = bake::SunLight { direction: -Vec3::new(0.3, 1.0, 0.2).normalize(), ..Default::default() };
    let mut s = bake::BakeSettings::default().with_sun(sun, 0.3);
    s.texels_per_meter = 8.0;
    s.samples = 64;
    s.bounces = 2;
    s.probe_spacing = 1.0;
    s.probe_rays = 256;
    s
}

/// A device with ray query, or `None` (tests then skip their GPU part).
pub fn gpu() -> Option<rt::gpu::Gpu> {
    let g = bake::open_ray_query_device();
    if g.is_none() {
        eprintln!("SKIP GPU part: no adapter with ray query");
    }
    g
}

pub fn luminance(c: Vec3) -> f32 {
    c.dot(Vec3::new(0.2126, 0.7152, 0.0722))
}
