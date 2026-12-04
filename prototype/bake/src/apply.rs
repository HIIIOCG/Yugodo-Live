//! Hands the bake to an existing renderer: the scene rewritten so that
//! TEXCOORD_1 holds the lightmap coordinates.
//!
//! `pbr` (and yugodo through it) already uploads `VertexStream::uv1`; a
//! renderer that samples the lightmap with TEXCOORD_1 needs no other change
//! to its geometry path. Every unit (mesh node instance) becomes its own
//! stream with the layout's split vertices; draws keep their materials,
//! nodes, palette entries and order.

use scene::{DrawItem, Scene, VertexStream};

use crate::layout::LightmapLayout;

/// What [`with_lightmap_uv`] changed.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Rewritten {
    /// Streams made for units.
    pub streams: usize,
    /// Draws not in the layout (no triangles), kept on their old stream.
    pub untouched_draws: usize,
    /// Materials whose textures read TEXCOORD_1; they now read the
    /// lightmap coordinates instead (none in the test scenes).
    pub materials_using_uv1: Vec<usize>,
}

/// The scene with TEXCOORD_1 replaced by lightmap coordinates. `layout`
/// must come from a bake of this same scene (same file, same loader).
pub fn with_lightmap_uv(mut scene: Scene, layout: &LightmapLayout) -> (Scene, Rewritten) {
    let mut report = Rewritten::default();
    for (i, m) in scene.materials.iter().enumerate() {
        let uses = [&m.base_tex, &m.metallic_roughness_tex, &m.normal_tex, &m.occlusion_tex, &m.emissive_tex]
            .iter()
            .any(|t| t.as_ref().is_some_and(|t| t.tex_coord == 1));
        if uses {
            report.materials_using_uv1.push(i);
        }
    }
    let old_streams = std::mem::take(&mut scene.streams);
    let mut old_draws: Vec<Option<DrawItem>> = std::mem::take(&mut scene.draws).into_iter().map(Some).collect();
    let mut streams: Vec<VertexStream> = Vec::new();
    let mut draws: Vec<DrawItem> = Vec::new();
    for unit in &layout.units {
        let src = &old_streams[unit.stream];
        let pick = |i: &u32| *i as usize;
        let stream = VertexStream {
            vertices: unit.source.iter().map(|i| src.vertices[pick(i)]).collect(),
            uv1: Some(unit.uv.clone()),
            colors: src.colors.as_ref().map(|c| unit.source.iter().map(|i| c[pick(i)]).collect()),
            generated_normals: src.generated_normals,
            tangents: src.tangents.as_ref().map(|t| unit.source.iter().map(|i| t[pick(i)]).collect()),
            generated_tangents: src.generated_tangents,
        };
        let index = streams.len();
        streams.push(stream);
        for (k, &d) in unit.draws.iter().enumerate() {
            if let Some(mut draw) = old_draws.get_mut(d).and_then(|x| x.take()) {
                draw.stream = index;
                draw.indices = unit.indices[k].clone();
                draws.push(draw);
            }
        }
    }
    report.streams = streams.len();
    // Draws the bake skipped (fewer than three indices) keep their stream.
    let mut kept: Vec<Option<usize>> = vec![None; old_streams.len()];
    let leftovers: Vec<DrawItem> = old_draws.into_iter().flatten().collect();
    report.untouched_draws = leftovers.len();
    let mut old_streams: Vec<Option<VertexStream>> = old_streams.into_iter().map(Some).collect();
    for mut draw in leftovers {
        let s = draw.stream;
        if kept[s].is_none()
            && let Some(stream) = old_streams.get_mut(s).and_then(|x| x.take())
        {
            kept[s] = Some(streams.len());
            streams.push(stream);
        }
        if let Some(k) = kept[s] {
            draw.stream = k;
            draws.push(draw);
        }
    }
    draws.sort_by_key(|d| d.order);
    scene.streams = streams;
    scene.draws = draws;
    (scene, report)
}
