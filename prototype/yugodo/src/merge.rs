//! Fewer draw calls for feature-pack props: the parts of one prop group that
//! share a material become one draw. Each part is its own glTF node, so its
//! draw used its own palette matrix; merged, the parts' vertices are moved
//! into the first part's node space and drawn with that one matrix. The
//! picture is the same (the group moves as a whole), but a room of 2600
//! parts costs about 1000 draws instead of 2600, in the window and in a
//! prop screen's picture alike (most of a frame's CPU time is per draw).

use crate::model::{DrawItem, Model, Vertex, VertexStream};
use crate::vrm::AlphaMode;
use glam::{Mat3, Mat4, Vec3};

/// Merge the unskinned, unmorphed, non-blended draws that share a material.
/// Returns how many draws went away. Blended draws keep their own sorting
/// and stay as they are.
pub fn merge_static_draws(model: &mut Model) -> usize {
    let mergeable = |d: &DrawItem| -> bool {
        let Some(material) = model.materials.get(d.material) else { return false };
        let Some(stream) = model.streams.get(d.stream) else { return false };
        material.alpha_mode != AlphaMode::Blend
            && stream.morph.is_none()
            && d.indices.iter().all(|&i| {
                stream.vertices.get(i as usize).is_some_and(|v| {
                    v.weights[0] == 1.0
                        && v.weights[1..].iter().all(|&w| w == 0.0)
                        && model.palette.get(d.joint_offset as usize + v.joints[0] as usize).is_some()
                })
            })
    };
    // Every part has its own glTF material ("part3"), so materials are
    // compared by what they are: everything but the name, and whether the
    // name says "no shadow" (see `feature::shadowless_draws`). The screen's
    // material is never merged (its draw is rebound to the live picture).
    let key = |m: &crate::vrm::MaterialDesc| -> Option<String> {
        if m.name == crate::render::SCREEN_MATERIAL {
            return None;
        }
        let shadowless = m.name.ends_with(crate::feature::NO_SHADOW);
        // `camera: false` parts are their own draws (see `feature::offstage_draws`).
        let offstage = crate::feature::offstage_name(&m.name);
        // A lamp's own glow stays apart (the ray-traced hits leave it out).
        let lamp_glow = crate::feature::lamp_glow_name(&m.name);
        Some(format!("{shadowless} {offstage} {lamp_glow} {:?}", crate::vrm::MaterialDesc { name: String::new(), ..m.clone() }))
    };
    // Material → its mergeable draws, in draw order.
    let mut groups: Vec<(String, Vec<usize>)> = Vec::new();
    for (i, d) in model.draws.iter().enumerate() {
        let Some(k) = model.materials.get(d.material).and_then(key) else { continue };
        if !mergeable(d) {
            continue;
        }
        match groups.iter_mut().find(|(m, _)| *m == k) {
            Some((_, members)) => members.push(i),
            None => groups.push((k, vec![i])),
        }
    }
    let mut replace: Vec<Option<DrawItem>> = (0..model.draws.len()).map(|_| None).collect();
    let mut drop = vec![false; model.draws.len()];
    let mut removed = 0;
    for (_, members) in groups.iter().filter(|(_, m)| m.len() > 1) {
        let first = &model.draws[members[0]];
        let base = model.palette[first.joint_offset as usize];
        let to_first = base.inverse();
        if !to_first.is_finite() {
            continue;
        }
        let mut vertices: Vec<Vertex> = Vec::new();
        let mut indices: Vec<u32> = Vec::new();
        for &di in members {
            let d = &model.draws[di];
            let source = &model.streams[d.stream].vertices;
            let mut remap = vec![u32::MAX; source.len()];
            for &i in &d.indices {
                let slot = &mut remap[i as usize];
                if *slot == u32::MAX {
                    let v = source[i as usize];
                    let m: Mat4 = to_first * model.palette[d.joint_offset as usize + v.joints[0] as usize];
                    let normal_matrix = Mat3::from_mat4(m).inverse().transpose();
                    let n = (normal_matrix * Vec3::from_array(v.normal)).normalize_or_zero();
                    *slot = vertices.len() as u32;
                    vertices.push(Vertex {
                        position: m.transform_point3(Vec3::from_array(v.position)).to_array(),
                        normal: n.to_array(),
                        uv: v.uv,
                        joints: [0; 4],
                        weights: [1.0, 0.0, 0.0, 0.0],
                    });
                }
                indices.push(*slot);
            }
        }
        let stream = model.streams.len();
        model.streams.push(VertexStream { vertices, morph: None });
        replace[members[0]] = Some(DrawItem {
            stream,
            indices,
            material: first.material,
            joint_offset: first.joint_offset,
            sort_center: first.sort_center,
            order: first.order,
            node: first.node,
        });
        for &di in &members[1..] {
            drop[di] = true;
            removed += 1;
        }
    }
    if removed == 0 {
        return 0;
    }
    let old = std::mem::take(&mut model.draws);
    model.draws = old
        .into_iter()
        .enumerate()
        .filter(|(i, _)| !drop[*i])
        .map(|(i, d)| replace[i].take().unwrap_or(d))
        .collect();
    // Streams only the merged draws used are left out of the upload.
    let used: std::collections::HashSet<usize> = model.draws.iter().map(|d| d.stream).collect();
    let mut renumber = vec![usize::MAX; model.streams.len()];
    let streams = std::mem::take(&mut model.streams);
    for (i, s) in streams.into_iter().enumerate() {
        if used.contains(&i) {
            renumber[i] = model.streams.len();
            model.streams.push(s);
        }
    }
    for d in &mut model.draws {
        d.stream = renumber[d.stream];
    }
    removed
}

/// Name prefix of a merged material ([`merge_still_groups`]); the renderer
/// marks its draws so the shaders read each part's factors from the vertex
/// (shader.wgsl `merged_draw`).
pub const MERGED_PREFIX: &str = "merged ";

/// `f32` to IEEE half-precision bits (round to nearest; out of range goes to
/// the largest half, tiny values to 0).
fn f16_bits(value: f32) -> u16 {
    let v = value.clamp(-65504.0, 65504.0);
    let bits = v.to_bits();
    let sign = ((bits >> 16) & 0x8000) as u16;
    let exponent = ((bits >> 23) & 0xff) as i32 - 127 + 15;
    let mantissa = bits & 0x7f_ffff;
    if exponent <= 0 {
        return sign;
    }
    if exponent >= 31 {
        return sign | 0x7bff;
    }
    let half = sign | ((exponent as u16) << 10) | ((mantissa >> 13) as u16);
    // Round to nearest.
    if mantissa & 0x1000 != 0 { half.wrapping_add(1) } else { half }
}

/// One prop group for [`merge_still_groups`]: its model (after
/// [`merge_static_draws`]), where it stands, and whether it is shaded PBR.
pub struct StillGroup<'a> {
    pub model: &'a Model,
    pub matrix: Mat4,
    pub pbr: bool,
    /// Draws hidden in the object list (one flag per draw): not merged.
    pub skip: Vec<bool>,
}

/// Merge the still prop groups of one feature into one model with a draw
/// per bucket: the opaque and cut-out PBR draws that share textures (by
/// content), alpha, culling and the name tags (no shadow, reflect) become
/// one draw, their vertices moved to the world, each vertex
/// carrying its part's colour, roughness, metallic and emission (the
/// merged material's own factors are not used; see shader.wgsl
/// `merged_draw`). Blended, screen, toon and `camera: false` draws stay
/// with their groups.
///
/// Returns the merged model and, per group, which of its draws it now
/// draws (`GpuModel::set_main_hidden`); `None` when nothing merges.
pub fn merge_still_groups(groups: &[StillGroup<'_>]) -> Option<(Model, Vec<Vec<bool>>)> {
    use std::collections::HashMap;
    use std::hash::{Hash, Hasher};
    // A texture by what it is: image name and bytes, sampler, transform.
    let texture_key = |model: &Model, t: &Option<crate::vrm::TexRef>| -> String {
        let Some(t) = t else { return "-".to_string() };
        let source = model.textures.get(t.texture);
        let image = source.and_then(|s| s.image).and_then(|i| model.images.get(i));
        let mut h = std::collections::hash_map::DefaultHasher::new();
        if let Some(image) = image {
            image.name.hash(&mut h);
            if let Some(range) = &image.range {
                model.data.get(range.clone()).unwrap_or(&[]).hash(&mut h);
            }
        }
        format!("{:x} {:?} {} {:?} {:?} {}", h.finish(), source.map(|s| s.sampler), t.tex_coord, t.offset, t.scale, t.rotation)
    };
    let bucket_key = |model: &Model, m: &crate::vrm::MaterialDesc| -> String {
        let shadowless = m.name.ends_with(crate::feature::NO_SHADOW);
        let offstage = crate::feature::offstage_name(&m.name);
        let lamp_glow = crate::feature::lamp_glow_name(&m.name);
        format!(
            "{shadowless} {offstage} {lamp_glow} {} | {} {} {} {} {} | {:?} {} {} {} {} {} {} {}",
            crate::feature::reflect_of(&m.name),
            texture_key(model, &m.base_tex),
            texture_key(model, &m.pbr.metallic_roughness_tex),
            texture_key(model, &m.pbr.normal_tex),
            texture_key(model, &m.pbr.occlusion_tex),
            texture_key(model, &m.pbr.emissive_tex),
            m.alpha_mode,
            m.alpha_cutoff,
            m.double_sided,
            m.z_write,
            m.render_queue,
            m.pbr.normal_scale,
            m.pbr.occlusion_strength,
            m.base_color[3],
        )
    };
    let eligible = |model: &Model, d: &DrawItem| -> bool {
        let Some(material) = model.materials.get(d.material) else { return false };
        let Some(stream) = model.streams.get(d.stream) else { return false };
        material.shader == crate::vrm::ShaderKind::Pbr
            && material.alpha_mode != AlphaMode::Blend
            && material.name != crate::render::SCREEN_MATERIAL
            // `camera: false` parts are not in camera views, the only place
            // merged models are drawn.
            && !crate::feature::offstage_name(&material.name)
            && stream.morph.is_none()
            && d.indices.iter().all(|&i| {
                stream.vertices.get(i as usize).is_some_and(|v| {
                    v.weights[0] == 1.0
                        && v.weights[1..].iter().all(|&w| w == 0.0)
                        && model.palette.get(d.joint_offset as usize + v.joints[0] as usize).is_some()
                })
            })
    };
    // Bucket → (group, draw) members, in group and draw order.
    let mut buckets: Vec<(String, Vec<(usize, usize)>)> = Vec::new();
    let mut index: HashMap<String, usize> = HashMap::new();
    let mut hidden: Vec<Vec<bool>> = groups.iter().map(|g| vec![false; g.model.draws.len()]).collect();
    for (g, group) in groups.iter().enumerate() {
        if !group.pbr || !group.matrix.is_finite() {
            continue;
        }
        for (i, d) in group.model.draws.iter().enumerate() {
            if group.skip.get(i).copied().unwrap_or(false) || !eligible(group.model, d) {
                continue;
            }
            let key = bucket_key(group.model, &group.model.materials[d.material]);
            let at = *index.entry(key.clone()).or_insert_with(|| {
                buckets.push((key, Vec::new()));
                buckets.len() - 1
            });
            buckets[at].1.push((g, i));
        }
    }
    if buckets.is_empty() {
        return None;
    }
    // The merged model, made from a one-part group so every field is set.
    let tiny: crate::feature::Part =
        serde_json::from_value(serde_json::json!({"shape": "box", "size": [0.01, 0.01, 0.01]})).ok()?;
    let mut out = crate::feature::group_model(&crate::feature::group_glb(&[&tiny]), "merged still props").ok()?;
    let node = out.draws.first().map_or(0, |d| d.node);
    out.data.clear();
    out.streams.clear();
    out.draws.clear();
    out.materials.clear();
    out.textures.clear();
    out.images.clear();
    out.palette = vec![Mat4::IDENTITY];
    out.palette_layout.truncate(1);
    out.root_transform = Mat4::IDENTITY;
    // Textures copied over once each (by source model and texture).
    let mut copied: HashMap<(usize, usize), usize> = HashMap::new();
    let mut copy_texture = |out: &mut Model, g: usize, model: &Model, t: &Option<crate::vrm::TexRef>| -> Option<crate::vrm::TexRef> {
        let t = (*t)?;
        let new = *copied.entry((g, t.texture)).or_insert_with(|| {
            let source = &model.textures[t.texture];
            let image = source.image.and_then(|i| model.images.get(i)).map(|image| {
                let range = image.range.clone().and_then(|r| model.data.get(r)).map(|bytes| {
                    let start = out.data.len();
                    out.data.extend_from_slice(bytes);
                    start..out.data.len()
                });
                out.images.push(crate::model::ImageSrc { name: image.name.clone(), range });
                out.images.len() - 1
            });
            out.textures.push(crate::model::TextureSrc { image, sampler: source.sampler });
            out.textures.len() - 1
        });
        Some(crate::vrm::TexRef { texture: new, ..t })
    };
    let (mut min, mut max) = (Vec3::splat(f32::MAX), Vec3::splat(f32::MIN));
    for (order, (_, members)) in buckets.iter().enumerate() {
        let (g0, d0) = members[0];
        let first = groups[g0].model;
        let mut material = first.materials[first.draws[d0].material].clone();
        material.name = format!("{MERGED_PREFIX}{}", material.name);
        material.base_tex = copy_texture(&mut out, g0, first, &material.base_tex);
        material.pbr.metallic_roughness_tex = copy_texture(&mut out, g0, first, &material.pbr.metallic_roughness_tex);
        material.pbr.normal_tex = copy_texture(&mut out, g0, first, &material.pbr.normal_tex);
        material.pbr.occlusion_tex = copy_texture(&mut out, g0, first, &material.pbr.occlusion_tex);
        material.pbr.emissive_tex = copy_texture(&mut out, g0, first, &material.pbr.emissive_tex);
        let base_alpha = material.base_color[3];
        material.base_color = [1.0, 1.0, 1.0, base_alpha];
        let material_index = out.materials.len();
        out.materials.push(material);
        let mut vertices: Vec<Vertex> = Vec::new();
        let mut indices: Vec<u32> = Vec::new();
        for &(g, di) in members {
            let group = &groups[g];
            let model = group.model;
            let d = &model.draws[di];
            let m = &model.materials[d.material];
            let colour = m.base_color;
            let light = [
                ((m.pbr.metallic.clamp(0.0, 1.0) * 65535.0).round()) as u16,
                f16_bits(m.pbr.emissive[0]),
                f16_bits(m.pbr.emissive[1]),
                f16_bits(m.pbr.emissive[2]),
            ];
            let source = &model.streams[d.stream].vertices;
            let mut remap = vec![u32::MAX; source.len()];
            for &i in &d.indices {
                let slot = &mut remap[i as usize];
                if *slot == u32::MAX {
                    let v = source[i as usize];
                    let to_world: Mat4 = group.matrix * model.palette[d.joint_offset as usize + v.joints[0] as usize];
                    let normal_matrix = Mat3::from_mat4(to_world).inverse().transpose();
                    let position = to_world.transform_point3(Vec3::from_array(v.position));
                    min = min.min(position);
                    max = max.max(position);
                    *slot = vertices.len() as u32;
                    vertices.push(Vertex {
                        position: position.to_array(),
                        normal: (normal_matrix * Vec3::from_array(v.normal)).normalize_or_zero().to_array(),
                        uv: v.uv,
                        joints: light,
                        weights: [colour[0], colour[1], colour[2], m.pbr.roughness],
                    });
                }
                indices.push(*slot);
            }
            hidden[g][di] = true;
        }
        let centre = vertices.iter().fold(Vec3::ZERO, |a, v| a + Vec3::from_array(v.position)) / vertices.len().max(1) as f32;
        out.streams.push(VertexStream { vertices, morph: None });
        out.draws.push(DrawItem {
            stream: out.streams.len() - 1,
            indices,
            material: material_index,
            joint_offset: 0,
            sort_center: centre,
            order,
            node,
        });
    }
    out.bounds_min = min;
    out.bounds_max = max;
    Some((out, hidden))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parts_with_one_colour_become_one_draw_in_place() {
        let part = |pos: [f32; 3], color: &str| -> crate::feature::Part {
            serde_json::from_value(serde_json::json!({"shape": "box", "size": [0.1, 0.1, 0.1], "pos": pos, "rot": [0, 30, 0], "color": color}))
                .unwrap()
        };
        let parts = [part([0.0, 0.0, 0.0], "#ff0000"), part([1.0, 0.0, 0.0], "#00ff00"), part([0.0, 2.0, 0.0], "#ff0000")];
        let refs: Vec<&crate::feature::Part> = parts.iter().collect();
        let model = crate::feature::group_model(&crate::feature::group_glb(&refs), "t").unwrap();
        let world = |m: &Model| -> Vec<Vec3> {
            let mut out: Vec<Vec3> = m
                .draws
                .iter()
                .flat_map(|d| {
                    d.indices.iter().map(|&i| {
                        let v = m.streams[d.stream].vertices[i as usize];
                        let p = m.palette[d.joint_offset as usize + v.joints[0] as usize];
                        (p.transform_point3(Vec3::from_array(v.position)) * 1000.0).round()
                    })
                })
                .collect();
            out.sort_by(|a, b| a.x.total_cmp(&b.x).then(a.y.total_cmp(&b.y)).then(a.z.total_cmp(&b.z)));
            out
        };
        let before = world(&model);
        let draws = model.draws.len();
        let mut merged = model;
        assert_eq!(merge_static_draws(&mut merged), 1);
        assert_eq!(merged.draws.len(), draws - 1);
        assert_eq!(world(&merged), before);
        assert!(merged.draws.iter().all(|d| d.stream < merged.streams.len()));
    }
}
