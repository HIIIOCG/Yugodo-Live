//! A character's own ambient occlusion per vertex, traced once at upload
//! (prototype/research/ao-principles.md, "會變形的東西").
//!
//! Characters are skinned every frame and are not in the ray-traced scene,
//! and the screen-space term on them shows the half-resolution depth's flat
//! triangles and the hair cards. What does not change with the pose is most
//! of their self-occlusion: under the hair and the chin, inside the ears and
//! the sleeves, under the skirt, between the fingers. Traced in the rest
//! pose against the model's own triangles (alpha cut-outs honoured, blended
//! parts without depth write left out), with the same definition as the
//! reference (tests/ao_reference.rs): cosine-weighted rays, an occluder at
//! distance t counting fully up to 0.385 R and not at all from R.
//! Measured against the reference: characters' error 0.17 -> 0.09.

use glam::{Mat3, Mat4, Vec2, Vec3};

use crate::model::Model;
use crate::vrm::AlphaMode;

/// Reach of the occlusion, metres (as the props', `ssao_radius`).
pub const RADIUS: f32 = 0.6;
/// Rays per vertex.
pub const RAYS: u32 = 32;

fn hash(mut x: u32) -> u32 {
    x ^= x >> 16;
    x = x.wrapping_mul(0x7feb_352d);
    x ^= x >> 15;
    x = x.wrapping_mul(0x846c_a68b);
    x ^ (x >> 16)
}

/// A vertex's rest-pose matrix: its joints' palette matrices, blended.
fn skin(model: &Model, joint_offset: u32, joints: [u16; 4], weights: [f32; 4]) -> Mat4 {
    let mut m = Mat4::ZERO;
    let mut total = 0.0;
    for k in 0..4 {
        if weights[k] > 0.0 {
            if let Some(p) = model.palette.get(joint_offset as usize + joints[k] as usize) {
                m += *p * weights[k];
                total += weights[k];
            }
        }
    }
    if total > 1e-6 { m * (1.0 / total) } else { model.palette.get(joint_offset as usize).copied().unwrap_or(Mat4::IDENTITY) }
}

/// Per stream, the visibility (0 shut .. 1 open) of each vertex, or None
/// for streams no draw uses.
pub fn model_vertex_ao(model: &Model) -> Vec<Option<Vec<f32>>> {
    // Rest-pose positions and normals per stream (by the first draw using it).
    let mut placed: Vec<Option<(Vec<Vec3>, Vec<Vec3>)>> = vec![None; model.streams.len()];
    for draw in &model.draws {
        if placed[draw.stream].is_some() {
            continue;
        }
        let v = &model.streams[draw.stream].vertices;
        let (pos, nrm): (Vec<Vec3>, Vec<Vec3>) = v
            .iter()
            .map(|v| {
                let m = skin(model, draw.joint_offset, v.joints, v.weights);
                (m.transform_point3(Vec3::from_array(v.position)), (Mat3::from_mat4(m) * Vec3::from_array(v.normal)).normalize_or_zero())
            })
            .unzip();
        placed[draw.stream] = Some((pos, nrm));
    }
    // Every triangle that stops light, with its cut-out test.
    let mut tris: Vec<[f32; 3]> = Vec::new();
    let mut cut: Vec<(f32, f32, usize, [Vec2; 3])> = Vec::new();
    let mut alpha: Vec<(u32, u32, Vec<u8>)> = Vec::new();
    let mut decoded: std::collections::HashMap<usize, usize> = Default::default();
    for draw in &model.draws {
        let m = &model.materials[draw.material];
        if m.alpha_mode == AlphaMode::Blend && !m.z_write {
            continue;
        }
        let cutoff = match m.alpha_mode {
            AlphaMode::Opaque => -1.0,
            AlphaMode::Mask => m.alpha_cutoff,
            AlphaMode::Blend => 0.5,
        };
        let mut tex = usize::MAX;
        if cutoff >= 0.0
            && let Some(t) = m.base_tex
            && let Some(image) = model.textures.get(t.texture).and_then(|t| t.image)
        {
            tex = *decoded.entry(image).or_insert_with(|| {
                let bytes = model.images[image].range.clone().map(|r| &model.data[r]).unwrap_or(&[]);
                match image::load_from_memory(bytes) {
                    Ok(img) => {
                        let img = img.thumbnail(512, 512).to_rgba8();
                        let (w, h) = img.dimensions();
                        alpha.push((w, h, img.pixels().map(|p| p[3]).collect()));
                        alpha.len() - 1
                    }
                    Err(_) => usize::MAX,
                }
            });
        }
        let Some((pos, _)) = &placed[draw.stream] else { continue };
        let verts = &model.streams[draw.stream].vertices;
        for t in draw.indices.chunks_exact(3) {
            for &i in t {
                tris.push(pos[i as usize].to_array());
            }
            cut.push((m.base_color[3], cutoff, tex, [0, 1, 2].map(|k| Vec2::from_array(verts[t[k] as usize].uv))));
        }
    }
    if tris.is_empty() {
        return vec![None; model.streams.len()];
    }
    let bvh = bake::bvh::Bvh::build(&tris);
    let see_through = |tri: usize, u: f32, v: f32| {
        let (factor, cutoff, tex, uv) = &cut[tri];
        if *cutoff < 0.0 {
            return false;
        }
        let mut a = *factor;
        if let Some((w, h, px)) = alpha.get(*tex) {
            let uv = uv[0] * (1.0 - u - v) + uv[1] * u + uv[2] * v;
            let x = (((uv.x - uv.x.floor()) * *w as f32) as u32).min(w - 1);
            let y = (((uv.y - uv.y.floor()) * *h as f32) as u32).min(h - 1);
            a *= px[(y * w + x) as usize] as f32 / 255.0;
        }
        a < *cutoff
    };
    let visibility = |p: Vec3, n: Vec3, seed: u32| -> f32 {
        if n == Vec3::ZERO {
            return 1.0;
        }
        let origin = p + n * 2e-3;
        let up = if n.y.abs() < 0.9 { Vec3::Y } else { Vec3::X };
        let tx = up.cross(n).normalize();
        let ty = n.cross(tx);
        let mut occluded = 0.0;
        for r in 0..RAYS {
            let u1 = ((r as f32) + (hash(seed ^ r) as f32 / u32::MAX as f32)) / RAYS as f32;
            let phi = r as f32 * 2.399_963 + (hash(seed) as f32 / u32::MAX as f32) * std::f32::consts::TAU;
            let radial = u1.sqrt();
            let d = (tx * (radial * phi.cos()) + ty * (radial * phi.sin()) + n * (1.0 - u1).max(0.0).sqrt()).normalize();
            let mut start = 0.0;
            for _ in 0..16 {
                let Some(hit) = bvh.closest(origin + d * start, d, RADIUS - start) else { break };
                let t = start + hit.t;
                if see_through(hit.triangle as usize, hit.u, hit.v) {
                    start = t + 1e-4;
                    continue;
                }
                occluded += ((RADIUS - t) / (0.615 * RADIUS)).clamp(0.0, 1.0);
                break;
            }
        }
        1.0 - occluded / RAYS as f32
    };
    let threads = std::thread::available_parallelism().map(|n| n.get()).unwrap_or(8);
    placed
        .iter()
        .map(|p| {
            let (pos, nrm) = p.as_ref()?;
            let chunk = pos.len().div_ceil(threads).max(1);
            let out: Vec<f32> = std::thread::scope(|s| {
                let handles: Vec<_> = (0..pos.len())
                    .step_by(chunk)
                    .map(|start| {
                        let visibility = &visibility;
                        s.spawn(move || (start..(start + chunk).min(pos.len())).map(|i| visibility(pos[i], nrm[i], hash(i as u32 * 9781 + 7))).collect::<Vec<f32>>())
                    })
                    .collect();
                handles.into_iter().flat_map(|h| h.join().unwrap()).collect()
            });
            Some(out)
        })
        .collect()
}
