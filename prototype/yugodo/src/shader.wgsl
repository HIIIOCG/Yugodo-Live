// Skinned mesh shader with a simplified MToon shading model.
//
// The lit / shade mix follows the direct-light part of pixiv three-vrm's
// MToon fragment shader (packages/three-vrm-materials-mtoon/src/shaders/
// mtoon.frag, functions `linearstep`, `getShading`, `getDiffuse`), which in
// turn implements VRMC_materials_mtoon-1.0. Rim light, matcap, emission,
// outlines, UV animation, shading-shift textures, normal maps and global
// illumination are not implemented.

struct Globals {
    view_proj: mat4x4<f32>,
    // xyz: unit vector pointing from the surface towards the light, world space.
    light_dir: vec4<f32>,
    // rgb: light colour (linear).
    light_color: vec4<f32>,
    // xyz: camera position, world space (for the view-distance output).
    eye: vec4<f32>,
    // The main light's view of the characters (their shadow map).
    light_view_proj: mat4x4<f32>,
    // The main light's view of the city (the static map; `vs_shadow_city`).
    city_view_proj: mat4x4<f32>,
    // Render debug view (debug_view_mesh.wgsl): x view (0 = final),
    // y depth range (m), z 2^exposure, w the crowd's full-detail distance.
    debug: vec4<f32>,
};

struct Draw {
    // Linear RGBA multiplied with the base colour texture.
    base_color: vec4<f32>,
    // rgb: shade colour (linear), multiplied with the shade texture.
    shade_color: vec4<f32>,
    // KHR_texture_transform as two rows of a 2x3 matrix:
    // uv' = (dot(row0.xyz, (u, v, 1)), dot(row1.xyz, (u, v, 1))).
    uv_row0: vec4<f32>,
    uv_row1: vec4<f32>,
    // x: alpha cutoff, y: shadingShiftFactor, z: shadingToonyFactor.
    params: vec4<f32>,
    // First matrix of this draw's skin in the joint palette.
    joint_offset: u32,
    // 0 = OPAQUE, 1 = MASK, 2 = BLEND.
    alpha_mode: u32,
    // Row of this draw's stream in the active-morph table; 0xffffffff when
    // the stream has no morph targets.
    morph_slot: u32,
    vertex_count: u32,
    // First delta (vec4 index) of the stream's targets in morph_deltas.
    morph_base: u32,
    // 1: add `emissive` in fs_main too (feature props: glowing lamp
    // shades, LED strips); characters keep MToon without emission.
    emissive_mtoon: u32,
    // Mixed crowd only (src/crowd.rs): which per-person recolour this
    // material takes, 0 none (skin, face, eyes), 1 hair, 2 tops, 3 outer /
    // bottoms, 4 shoes. The colours sit in the last palette matrix of each
    // instance (one column per class).
    tint_class: u32,
    // 1 / the material's average luminance (0: 1), so a recolour gives the
    // same shade whatever colour the material had.
    tint_scale: f32,
    // Part ID colour of this draw's material, for the post-processing style
    // (red, green; blue is the character's slot, from `character`).
    part: vec4<f32>,
    // "PBR 寫實" only: metallic, roughness, normal scale, occlusion strength.
    pbr: vec4<f32>,
    // rgb: emissive (linear).
    emissive: vec4<f32>,
    // Which PBR textures exist (1 / 0): metallic-roughness, normal,
    // occlusion, emissive.
    has: vec4<f32>,
    // Characters: x first vec4 of this stream's per-vertex occlusion in
    // morph_deltas (four vertices each, vertex_ao.rs), y 1 when there is one.
    ao: vec4<u32>,
};

// Per model (character row): which character this is, and its "PBR 寫實"
// values when it uses that shader.
struct Character {
    // x: slot code for the part ID's blue channel (fx::shaders::slot_code),
    // y: 1 when drawn with fs_pbr, z: pre-exposure, w: ambient multiplier.
    a: vec4<f32>,
    // x: roughness offset, y: metallic offset, z: normal strength,
    // w: emission scale (2^exposure).
    b: vec4<f32>,
    // x: fill light, y: rim light, z: 1 when lit by baked probes.
    c: vec3<f32>,
    // Matrices per instance (zero for single models).
    palette_stride: u32,
    // Baked probes: x sun visibility, yzw ambient relative to the open sky.
    d: vec4<f32>,
    // MToon characters lit by the scene (`mtoon_scene`; 0 everywhere else):
    // x 1 when on, y environment fill strength, z how much of the shade
    // side comes from the environment (0 = classic MToon), w minimum fill
    // (share of the light present the shade side always gets).
    e: vec4<f32>,
    // x key light (0 auto: the brightest light here, 1 the sun first,
    // 2 only the sun), y environment rim, z highlight limit (lit-side
    // light per light and in total), w exposure (linear multiplier).
    f: vec4<f32>,
    // Scene-lit MToon: xyz where the character's one light direction is
    // worked out (world, about chest height), w 1 when set.
    g: vec4<f32>,
    // Scene-lit MToon: x how much darker the second shade layer (雙層影)
    // is than the first (0 off).
    h: vec4<f32>,
};

// Morph targets: per target and vertex two vec4s (position delta, normal
// delta). The active table holds, per stream, a count and then up to 32
// (target index, weight bits) pairs.
const ACTIVE_STRIDE: u32 = 65u;

@group(0) @binding(0) var<uniform> globals: Globals;
@group(0) @binding(1) var<storage, read> joint_palette: array<mat4x4<f32>>;
@group(0) @binding(2) var<storage, read> morph_deltas: array<vec4<f32>>;
@group(0) @binding(3) var<storage, read> morph_active: array<u32>;
@group(0) @binding(4) var<uniform> character: Character;

// Main-light shadows (`Shadow` and `shadow_visibility` come from
// pbr::SHADING_WGSL, which is prepended): the scene's static map and the
// characters' dynamic map. Group 2 of both the MToon and the PBR pipelines.
@group(2) @binding(5) var shadow_static: texture_depth_2d;
@group(2) @binding(6) var shadow_dynamic: texture_depth_2d;
@group(2) @binding(7) var shadow_sampler: sampler_comparison;
@group(2) @binding(8) var<uniform> shadow: Shadow;
// The sky's irradiance SH (`Env` from pbr::SHADING_WGSL), shared with the
// PBR pipelines (same binding there): MToon characters take their
// environment light from it (`mtoon_scene`).
@group(2) @binding(2) var<uniform> env: Env;

// The feature props' lamps (`light` of a part): up to 32 point / strip /
// spot lights in world space (`Light` and `sample_light` from
// pbr::SHADING_WGSL), radiance relative to the main light. MToon only (the
// PBR pipelines get them in their own light list).
struct Lamps {
    // x: how many are used.
    count: vec4<u32>,
    lights: array<Light, 32>,
};
@group(2) @binding(10) var<uniform> lamps: Lamps;

// Shadow maps of up to 16 lamps (render/lamp_fx.rs, MAX_SHADOW_LAMPS): a lamp's `color.a` is
// its slot + 1 (0: no shadow). A spot has one layer, a point or strip six
// (cube faces +x -x +y -y +z -z, 90°+ each). Same group 2 binding numbers
// in the MToon and the PBR pipelines; the comparison sampler is binding 7.
struct LampShadows {
    // x: 1 when the maps are drawn, y: PCF radius in texels, z: 1 / map size.
    params: vec4<f32>,
    // Per slot: xyz lamp position, w first layer.
    slots: array<vec4<f32>, 16>,
    // Per slot: x faces (1 or 6), y tan of half the field of view, z near
    // plane, w the emitter's radius (m).
    info: array<vec4<f32>, 16>,
    view_proj: array<mat4x4<f32>, 48>,
};
@group(2) @binding(11) var lamp_shadow_maps: texture_depth_2d_array;
@group(2) @binding(12) var<uniform> lamp_shadows: LampShadows;

// How much of `light` reaches `world` past its shadow casters (1 without a
// shadow map). `n`: the surface normal (offsets the lookup against acne).
fn lamp_shadow(light: Light, world: vec3<f32>, n: vec3<f32>, pixel: vec2<f32>) -> f32 {
    if light.color.a < 0.5 || lamp_shadows.params.x < 0.5 {
        return 1.0;
    }
    let slot = min(u32(light.color.a - 0.5), 15u);
    let s = lamp_shadows.slots[slot];
    let info = lamp_shadows.info[slot];
    let to = world - s.xyz;
    var layer = u32(s.w + 0.5);
    if info.x > 1.5 {
        let a = abs(to);
        var face = 0u;
        if a.x >= a.y && a.x >= a.z {
            face = select(1u, 0u, to.x > 0.0);
        } else if a.y >= a.z {
            face = select(3u, 2u, to.y > 0.0);
        } else {
            face = select(5u, 4u, to.z > 0.0);
        }
        layer += face;
    }
    layer = min(layer, 47u);
    // About 1.5 texels of normal offset at this distance.
    let texel_world = 2.0 * length(to) * info.y * lamp_shadows.params.z;
    let p = world + n * (texel_world * 1.5);
    let clip = lamp_shadows.view_proj[layer] * vec4<f32>(p, 1.0);
    if clip.w <= 1e-5 {
        return 1.0;
    }
    let ndc = clip.xyz / clip.w;
    let uv = vec2<f32>(ndc.x * 0.5 + 0.5, 0.5 - ndc.y * 0.5);
    if any(uv < vec2<f32>(0.0)) || any(uv > vec2<f32>(1.0)) || ndc.z > 1.0 {
        return 1.0;
    }
    // Characters (`shadow_stable`): one comparison, no filter (as the
    // sun's map in shadow_map_pcss).
    if shadow_stable {
        return textureSampleCompareLevel(lamp_shadow_maps, shadow_sampler, uv, i32(layer), ndc.z - 0.0003);
    }
    var taps = array<vec2<f32>, 8>(
        vec2<f32>(-0.326, -0.406), vec2<f32>(-0.840, -0.074), vec2<f32>(-0.696, 0.457),
        vec2<f32>(-0.203, 0.621), vec2<f32>(0.962, -0.195), vec2<f32>(0.473, -0.480),
        vec2<f32>(0.519, 0.767), vec2<f32>(0.185, -0.893),
    );
    let rotation = shadow_map_rotation(pixel);
    let c = cos(rotation);
    let sn = sin(rotation);
    // Contact-hardening (PCSS): the lamp's size (a strip's length and
    // radius, a soft spot's core; small bulbs stay sharp), the casters found
    // around the lookup, and the penumbra they throw at this distance.
    var size = 0.02;
    if light.position.w > 2.5 {
        size = max(sqrt(max(light.spot.w, 0.0)) + length(light.spot.xyz), 0.02);
    } else if light.position.w > 1.5 {
        size = max(sqrt(max(light.spot.z, 0.0)), 0.02);
    }
    let base_px = lamp_shadows.params.y;
    let search_px = clamp(size / max(texel_world, 1e-5), base_px, 16.0);
    let map_size = vec2<f32>(textureDimensions(lamp_shadow_maps));
    var blockers = 0.0;
    var blocker_depth = 0.0;
    for (var i = 0; i < 8; i++) {
        let t = taps[i];
        let offset = vec2<f32>(c * t.x - sn * t.y, sn * t.x + c * t.y) * (search_px * lamp_shadows.params.z);
        let q = clamp(vec2<i32>((uv + offset) * map_size), vec2<i32>(0), vec2<i32>(map_size) - 1);
        let d = textureLoad(lamp_shadow_maps, q, i32(layer), 0);
        if d < ndc.z - 0.0003 {
            blockers += 1.0;
            blocker_depth += d;
        }
    }
    if blockers < 0.5 {
        return 1.0;
    }
    // Where on the lamp-to-surface line the average caster sits: clip space
    // is linear along it (the lamp itself has w = 0).
    let d_b = blocker_depth / blockers;
    let clip_l = lamp_shadows.view_proj[layer] * vec4<f32>(s.xyz, 1.0);
    let dz = clip.z - clip_l.z;
    let dw = clip.w - clip_l.w;
    let k = clamp((clip_l.z - d_b * clip_l.w) / (d_b * dw - dz + select(1e-6, -1e-6, d_b * dw - dz < 0.0)), 0.02, 1.0);
    let receiver = length(p - s.xyz);
    let caster = k * receiver;
    let penumbra = size * (receiver - caster) / max(caster, 1e-3);
    let radius_px = clamp(penumbra / max(texel_world, 1e-5), base_px, 24.0);
    let radius = radius_px * lamp_shadows.params.z;
    var sum = 0.0;
    for (var i = 0; i < 8; i++) {
        let t = taps[i];
        let offset = vec2<f32>(c * t.x - sn * t.y, sn * t.x + c * t.y) * radius;
        sum += textureSampleCompareLevel(lamp_shadow_maps, shadow_sampler, clamp(uv + offset, vec2<f32>(0.0), vec2<f32>(1.0)), i32(layer), ndc.z - 0.0003);
    }
    return sum / 8.0;
}

// A small lamp highlight on props (MToon has none): GGX with the part's
// roughness, dielectric unless metallic.
fn lamp_highlight(n: vec3<f32>, v: vec3<f32>, l: vec3<f32>, base: vec3<f32>, metallic: f32, roughness: f32) -> vec3<f32> {
    let n_dot_l = dot(n, l);
    let n_dot_v = max(dot(n, v), 1e-4);
    if n_dot_l <= 0.0 {
        return vec3<f32>(0.0);
    }
    let h = normalize(l + v);
    let alpha = max(roughness * roughness, 0.01);
    let f0 = mix(vec3<f32>(0.04), base, clamp(metallic, 0.0, 1.0));
    return f_schlick(f0, max(dot(v, h), 0.0)) * (d_ggx(max(dot(n, h), 0.0), alpha) * v_smith(n_dot_l, n_dot_v, alpha) * n_dot_l);
}

@group(1) @binding(0) var<uniform> draw: Draw;
@group(1) @binding(1) var base_texture: texture_2d<f32>;
@group(1) @binding(2) var base_sampler: sampler;
@group(1) @binding(3) var shade_texture: texture_2d<f32>;
@group(1) @binding(4) var shade_sampler: sampler;

struct VertexIn {
    @location(0) position: vec3<f32>,
    @location(1) normal: vec3<f32>,
    @location(2) uv: vec2<f32>,
    @location(3) joints: vec4<u32>,
    @location(4) weights: vec4<f32>,
};

// A draw of merged still props (src/merge.rs `merge_still_groups`, marked
// by shade_color.w = 2): every vertex carries its part's colour and
// roughness in `weights` and its metallic (joints.x, unorm) and emission
// (joints.yzw, f16) in `joints`, and the material's factors are 1.
fn merged_draw() -> bool {
    return draw.shade_color.w > 1.5;
}

// The part's (colour rgb, roughness) and (emission rgb, metallic) of a merged
// draw's vertex.
fn merged_part(in: VertexIn) -> vec4<f32> {
    return in.weights;
}

fn merged_light(in: VertexIn) -> vec4<f32> {
    return vec4<f32>(
        unpack2x16float(in.joints.y).x,
        unpack2x16float(in.joints.z).x,
        unpack2x16float(in.joints.w).x,
        f32(in.joints.x) / 65535.0,
    );
}

struct VertexOut {
    // Invariant: the deferred renderer's G-buffer pass (deferred_gbuffer.wgsl)
    // rasterises the same depth, which the shading pass tests "equal".
    @builtin(position) @invariant clip: vec4<f32>,
    @location(0) normal: vec3<f32>,
    @location(1) uv: vec2<f32>,
    // Distance from the camera, metres.
    @location(2) distance: f32,
    // World position (for the PBR shader's view vector and point lights).
    @location(3) world: vec3<f32>,
    // Per-person recolour (crowd): rgb the new colour per unit of the
    // original's luminance, a how much of it (0: unchanged).
    @location(4) @interpolate(flat) tint: vec4<f32>,
    // Merged still props only (see `merged_draw`): the part's colour and
    // roughness, and its emission and metallic.
    @location(5) @interpolate(flat) part: vec4<f32>,
    @location(6) @interpolate(flat) part_light: vec4<f32>,
    // The character's own occlusion at this vertex (1: none or not baked).
    @location(7) ao: f32,
};

// This instance's recolour for the draw's material class (crowd only).
fn crowd_tint(instance: u32) -> vec4<f32> {
    if draw.tint_class == 0u || character.palette_stride == 0u {
        return vec4<f32>(0.0);
    }
    let m = joint_palette[(instance + 1u) * character.palette_stride - 1u];
    return m[min(draw.tint_class, 4u) - 1u];
}

// The shade colour of a recoloured material: the recoloured base times
// the original's shade / base ratio (a separate recolour of the shade
// could come out lighter than the lit side, or black, when the material's
// shade and base colours differ a lot).
fn tint_shade(shade: vec3<f32>, original: vec3<f32>, tinted: vec3<f32>, tint: vec4<f32>) -> vec3<f32> {
    if tint.a <= 0.0 {
        return shade;
    }
    let weights = vec3<f32>(0.2126, 0.7152, 0.0722);
    let ratio = clamp(dot(shade, weights) / max(dot(original, weights), 1e-4), 0.35, 1.0);
    return mix(shade, tinted * ratio, tint.a);
}

// Recolour keeping the original's light and dark (texture detail stays).
fn apply_tint(color: vec3<f32>, tint: vec4<f32>) -> vec3<f32> {
    if tint.a <= 0.0 {
        return color;
    }
    let scale = select(draw.tint_scale, 1.0, draw.tint_scale <= 0.0);
    // Capped: a bright highlight on a dark material must not blow out.
    let luminance = min(dot(color, vec3<f32>(0.2126, 0.7152, 0.0722)) * scale, 1.6);
    return mix(color, luminance * tint.rgb, tint.a);
}

// Props' base colour kept inside the range real surfaces have (the
// `albedo_check` view): no non-metal is darker than about 0.035 linear
// (sRGB ~52: black plastic, rubber, charcoal) and no metal's F0 under
// about 0.5 (sRGB ~186). Darker than that, a surface multiplies its light,
// shadows, AO and bounce by ~0.01 and only black is left: clay showed the
// detail, the textured picture lost it. Lifted by a gain, so the hue and
// the texture's light and dark stay; already plausible colours are not
// touched.
const ALBEDO_FLOOR_DIELECTRIC: f32 = 0.035;
const ALBEDO_FLOOR_METAL: f32 = 0.5;
fn plausible_albedo(color: vec3<f32>, metallic: f32) -> vec3<f32> {
    let floor_lum = mix(ALBEDO_FLOOR_DIELECTRIC, ALBEDO_FLOOR_METAL, metallic);
    let lum = dot(color, vec3<f32>(0.2126, 0.7152, 0.0722));
    if lum >= floor_lum {
        return color;
    }
    if lum < 1e-4 {
        return vec3<f32>(floor_lum);
    }
    // A gain keeps the hue; a saturated dark colour that would clip gets
    // the rest as grey.
    let lifted = min(color * (floor_lum / lum), vec3<f32>(1.0));
    let short = floor_lum - dot(lifted, vec3<f32>(0.2126, 0.7152, 0.0722));
    return min(lifted + vec3<f32>(max(short, 0.0)), vec3<f32>(1.0));
}

// Scene outputs: HDR colour, then for the post-processing style the part ID
// colour with the character mask in alpha, and the view distance. The last
// two carry a coverage weight in alpha: the pipeline blends them with
// SrcAlpha / OneMinusSrcAlpha, so a weight of 0 keeps what is behind and 1
// replaces it (nearly transparent pixels do not mark the mask).
struct FragmentOut {
    @location(0) color: vec4<f32>,
    @location(1) part: vec4<f32>,
    @location(2) distance: vec4<f32>,
};

// The style targets' values for this draw (see FragmentOut).
// * In the character mask (`draw.part.a` = 1): part ID + mask 1 and the view
//   distance, replacing what is behind where the pixel is opaque enough.
// * Everything else (props, glass, sheers: `part.a` = 0; the crowd and
//   riders kept out of the mask: 0.75) is an occluder of the character
//   layer. Its pipelines (render.rs, "occluder") keep the part ID and
//   multiply the mask by 1 - alpha, so a wall in front of a character
//   clears the mask and a 50 % curtain halves every style effect behind it;
//   the distance goes back to "nothing" only behind opaque surfaces
//   (behind glass the character keeps its own distance, and fades with
//   the mask).
const STYLE_FAR_DISTANCE: f32 = 1.0e4;

fn style_in_mask() -> bool {
    return draw.part.a > 0.9;
}

fn style_part(alpha: f32) -> vec4<f32> {
    if style_in_mask() {
        return vec4<f32>(draw.part.r, draw.part.g, character.a.x, select(0.0, 1.0, alpha > 0.5));
    }
    return vec4<f32>(0.0, 0.0, 0.0, clamp(alpha, 0.0, 1.0));
}

fn style_distance(alpha: f32, distance: f32) -> vec4<f32> {
    if style_in_mask() {
        return vec4<f32>(distance, 0.0, 0.0, select(0.0, 1.0, alpha > 0.5));
    }
    return vec4<f32>(STYLE_FAR_DISTANCE, 0.0, 0.0, select(0.0, 1.0, alpha > 0.5 && draw.alpha_mode != 2u));
}

// A vertex after morph targets and skinning, in world space.
struct Skinned {
    world: vec4<f32>,
    normal: vec3<f32>,
};

fn skinned(in: VertexIn, vertex: u32, instance: u32) -> Skinned {
    // Morph targets first (in the mesh's own space), as glTF specifies.
    var position = in.position;
    var normal = in.normal;
    if (draw.morph_slot != 0xffffffffu) {
        let row = draw.morph_slot * ACTIVE_STRIDE;
        let count = min(morph_active[row], 32u);
        for (var i = 0u; i < count; i = i + 1u) {
            let morph_target = morph_active[row + 1u + i * 2u];
            let weight = bitcast<f32>(morph_active[row + 2u + i * 2u]);
            let at = (draw.morph_base + morph_target * draw.vertex_count + vertex) * 2u;
            position = position + weight * morph_deltas[at].xyz;
            normal = normal + weight * morph_deltas[at + 1u].xyz;
        }
    }

    // Linear blend skinning. Unskinned meshes use one palette entry holding
    // their node's world matrix, with weight 1. Merged still props: one
    // matrix; their skin fields carry the part's colour and factors.
    let base = draw.joint_offset + instance * character.palette_stride;
    var skin = joint_palette[base];
    if !merged_draw() {
        skin = joint_palette[base + in.joints.x] * in.weights.x
            + joint_palette[base + in.joints.y] * in.weights.y
            + joint_palette[base + in.joints.z] * in.weights.z
            + joint_palette[base + in.joints.w] * in.weights.w;
    }
    var out: Skinned;
    out.world = skin * vec4<f32>(position, 1.0);
    out.normal = (skin * vec4<f32>(normal, 0.0)).xyz;
    return out;
}

fn uv_of(in: VertexIn) -> vec2<f32> {
    let uv1 = vec3<f32>(in.uv, 1.0);
    return vec2<f32>(dot(draw.uv_row0.xyz, uv1), dot(draw.uv_row1.xyz, uv1));
}

@vertex
fn vs_main(in: VertexIn, @builtin(vertex_index) vertex: u32, @builtin(instance_index) instance: u32) -> VertexOut {
    let s = skinned(in, vertex, instance);
    var out: VertexOut;
    out.clip = globals.view_proj * s.world;
    out.distance = length(s.world.xyz - globals.eye.xyz);
    out.world = s.world.xyz;
    out.normal = s.normal;
    out.uv = uv_of(in);
    out.tint = crowd_tint(instance);
    out.part = merged_part(in);
    out.part_light = merged_light(in);
    out.ao = 1.0;
    if draw.ao.y == 1u {
        out.ao = morph_deltas[draw.ao.x + vertex / 4u][vertex % 4u];
    }
    return out;
}

struct ShadowOut {
    @builtin(position) clip: vec4<f32>,
    @location(0) uv: vec2<f32>,
};

// Characters into their shadow map, seen from the main light.
@vertex
fn vs_shadow(in: VertexIn, @builtin(vertex_index) vertex: u32, @builtin(instance_index) instance: u32) -> ShadowOut {
    var out: ShadowOut;
    out.clip = globals.light_view_proj * skinned(in, vertex, instance).world;
    out.uv = uv_of(in);
    return out;
}

// The city's props into the static (city-wide) map, same fragment stage.
@vertex
fn vs_shadow_city(in: VertexIn, @builtin(vertex_index) vertex: u32, @builtin(instance_index) instance: u32) -> ShadowOut {
    var out: ShadowOut;
    out.clip = globals.city_view_proj * skinned(in, vertex, instance).world;
    out.uv = uv_of(in);
    return out;
}

// Depth only; cut-out (MASK) materials are alpha tested.
@fragment
fn fs_shadow(in: ShadowOut) {
    if draw.alpha_mode == 1u {
        let alpha = textureSample(base_texture, base_sampler, in.uv).a * draw.base_color.a;
        if alpha < draw.params.x {
            discard;
        }
    }
}

fn linearstep(a: f32, b: f32, t: f32) -> f32 {
    return clamp((t - a) / max(b - a, 1e-5), 0.0, 1.0);
}

// --- MToon characters lit by the scene ------------------------------------
// The classic MToon mix(shade, lit, ramp) × light, with the light taken from
// where the character stands (units: white under the main light = 1, the
// props' scale):
// - every light (the sun, each lamp) through its own MToon terminator
//   (shift / toony) times its own shadow, added up: in one light's shadow
//   the others still draw their toon split, and overlapping lights stack;
// - classic MToon only (scene share 0): one key light, per pixel the
//   brightest visible one, blended by a steep weight;
// - lit side: base × (lights + environment);
// - shade side: shade × environment (sky SH or baked probe, ray-traced or
//   screen-space bounced light), never below a share of the light present
//   (faces stay readable, the shade keeps its colour);
// - the other lights: through the same ramp on the lit colour, a little on
//   the shade colour; every light and the lit side are compressed towards
//   the highlight limit (lamps + windows + sun cannot burn the skin white);
// - a rim from the environment and lights behind.
// Occlusion stays off (characters; the Yugo style has its own AO), shadows
// only darken direct light.

fn mtoon_luma(c: vec3<f32>) -> f32 {
    return dot(c, vec3<f32>(0.2126, 0.7152, 0.0722));
}

// Soft shoulder: luminance above 60% of `cap` bends towards `cap`, hue kept.
fn mtoon_compress(light: vec3<f32>, cap: f32) -> vec3<f32> {
    let y = mtoon_luma(light);
    let knee = cap * 0.6;
    if y <= knee || cap <= 0.0 {
        return light;
    }
    let over = y - knee;
    let room = cap - knee;
    return light * ((knee + over * room / (over + room)) / y);
}

// Environment light on a character surface: the sky's SH (half flattened
// towards its average, the anime look) or the baked probe, plus bounced
// light; with ray-traced GI the traced light replaces the open sky by the
// characters' bounce share.
fn mtoon_environment(n: vec3<f32>, world: vec3<f32>) -> vec3<f32> {
    var probe = vec3<f32>(1.0);
    if character.c.z > 0.5 {
        probe = character.d.yzw;
    }
    let average = env.sh[0].rgb * 0.282095;
    let sky = max(mix(sh_eval(env.sh, n), average, 0.5), vec3<f32>(0.0)) * probe;
    var ambient = sky;
    if gi_volume_on() {
        // Baked irradiance volume (render/gi_volume.rs): the light where the
        // character stands replaces the open sky, all of it (it holds the
        // sky where the sky reaches; see screen_gi_bounce).
        gi_normal = n;
        gi_smooth = true;
        let s = screen_gi_at(world);
        gi_smooth = false;
        ambient = s.rgb * screen_gi.rt.w;
    } else if screen_gi.params.w > 0.5 {
        let s = screen_gi_at(world);
        let share = screen_gi.params.z;
        if screen_gi.rt.x > 0.5 && s.a > 0.0 {
            ambient = sky * (1.0 - share) + s.rgb * (screen_gi.rt.y * share);
        } else {
            ambient = sky + s.rgb * (screen_gi.params.y * share);
        }
    }
    // Half of its colour: a blue sky or a green wall tints the character a
    // little; the authored shade colour keeps its own hue (warm skin).
    ambient = max(ambient, vec3<f32>(0.0));
    return mix(vec3<f32>(mtoon_luma(ambient)), ambient, 0.5) * character.e.y;
}

// Where the environment light comes from (the SH's linear band: the sky
// above, a bright floor below), for its own soft light / shade split.
fn mtoon_environment_dir() -> vec3<f32> {
    let w = vec3<f32>(0.2126, 0.7152, 0.0722);
    let d = vec3<f32>(dot(env.sh[3].rgb, w), dot(env.sh[1].rgb, w), dot(env.sh[2].rgb, w));
    if dot(d, d) < 1e-12 {
        return vec3<f32>(0.0, 1.0, 0.0);
    }
    return normalize(d);
}

// Clay, direct and indirect light shade every character material alike:
// one shade ratio and one toon ramp. A face is several materials (skin,
// mouth, ...) with their own shade colour, shift and toony, and keeping
// those drew their seams as blocks of light and shade on the grey face.
const CLAY_SHADE_RATIO: f32 = 0.8;
const CLAY_SHIFT: f32 = 0.0;
// vrm.rs NEUTRAL_TOONY.
const CLAY_TOONY: f32 = 0.5;
// Second shade layer (mtoon_scene): where its edge falls on the structure
// light (n · l_form); how dark it is comes from the card (character.h.x).
const SHADE2_EDGE: f32 = 0.12;
// The rim's share that is white sheen instead of the base colour.
const RIM_SHEEN: f32 = 0.25;

// The character's light, stylised like a VTuber app's built-in light: it
// lights the side the camera sees. Whatever the room does, its direction is
// kept within LIGHT_MAX_SIDE degrees left / right of the camera, at most
// LIGHT_MAX_ABOVE degrees from above and LIGHT_MAX_BELOW from below (the
// built-in light's 90,0,0 straight at the front, 65,0,0 from above, 110,0,0
// from below, 80° to the sides). A light from behind turns to the side, so
// the front gets one clean light / shade edge instead of a backlit face cut
// in two; the scene's colours and cast shadows are unchanged.
const LIGHT_MAX_SIDE: f32 = 80.0;
const LIGHT_MAX_ABOVE: f32 = 25.0;
const LIGHT_MAX_BELOW: f32 = 20.0;

fn mtoon_stylise_light(l: vec3<f32>, to_camera: vec3<f32>) -> vec3<f32> {
    var f = vec3<f32>(to_camera.x, 0.0, to_camera.z);
    if dot(f, f) < 1e-8 {
        f = vec3<f32>(0.0, 0.0, 1.0);
    }
    f = normalize(f);
    let r = vec3<f32>(f.z, 0.0, -f.x);
    let deg = 0.017453292;
    // A light from behind stays at the side (80°). Not turned to the front:
    // a backlit sun then lit the whole side the camera sees and the
    // character glared. Straight behind, the side flips with the slightest
    // change; `l` is one direction for the whole character (mtoon_scene
    // looks the room's light up at the anchor), so the whole character
    // flips together, never a leg lit on both sides.
    let side = clamp(atan2(dot(l, r), dot(l, f)), -LIGHT_MAX_SIDE * deg, LIGHT_MAX_SIDE * deg);
    let up = clamp(asin(clamp(l.y, -1.0, 1.0)), -LIGHT_MAX_BELOW * deg, LIGHT_MAX_ABOVE * deg);
    let flat = f * cos(side) + r * sin(side);
    return normalize(flat * cos(up) + vec3<f32>(0.0, sin(up), 0.0));
}

fn mtoon_shift() -> f32 {
    return select(draw.params.y, CLAY_SHIFT, dbg_clay());
}

fn mtoon_toony() -> f32 {
    return select(draw.params.z, CLAY_TOONY, dbg_clay());
}

fn mtoon_scene(base: vec3<f32>, authored_shade: vec3<f32>, n: vec3<f32>, world: vec3<f32>, pixel: vec2<f32>) -> vec3<f32> {
    // Darker than classic MToon's shade in dim light, so a little richer
    // (anime shadows deepen in colour rather than going grey).
    let shade = max(mix(vec3<f32>(mtoon_luma(authored_shade)), authored_shade, 1.2), vec3<f32>(0.0));
    let shift = mtoon_shift();
    let toony = mtoon_toony();
    let cap = character.f.z;
    let mode = u32(character.f.x + 0.5);
    let view_dir = normalize(globals.eye.xyz - world);
    let environment = mtoon_environment(n, world);

    // Candidates: the sun (index 0), then the lamps. Per light: c its
    // radiance (compressed), v its visibility, w its key weight.
    var weights = 0.0;
    var key_visible = vec3<f32>(0.0);
    var key_colour = vec3<f32>(0.0);
    var key_dir = vec3<f32>(0.0);
    // Every light on the lit colour through its own ramp, and the part of
    // that the key takes over (subtracted at the end).
    var through_ramp = vec3<f32>(0.0);
    var through_ramp_key = vec3<f32>(0.0);
    var behind = vec3<f32>(0.0);
    // Per light, its own toon split: the light that reaches this pixel
    // (c × v) and the part of it on the lit side of its terminator.
    var present = vec3<f32>(0.0);
    var lit_light = vec3<f32>(0.0);
    // The character's one light: every light summed at its anchor (where
    // it stands, chest height), weighted by how bright it is there and
    // whether it reaches there; `key_reach` how much of that light reaches
    // this pixel (its cast shadows).
    let anchored = character.g.w > 0.5;
    let anchor = select(world, character.g.xyz, anchored);
    var char_dir = vec3<f32>(0.0);
    var char_weight = 0.0;
    var key_reach = 0.0;

    // The sun.
    var sun_colour = mtoon_compress(globals.light_color.rgb, cap);
    var sun_seen = deferred_sun(world, n, pixel);
    if character.c.z > 0.5 {
        sun_seen *= character.d.x;
    }
    dbg_track_light(globals.light_color.rgb, sun_seen, false);
    let sun_dir = globals.light_dir.xyz;
    {
        // At the anchor: a little towards the sun, out of the body (the
        // characters' own shadow map would put the anchor in its shadow);
        // one fixed pattern so every pixel agrees.
        // Five points over the body (chest, head, hips, both sides), so a
        // window bar or a leaf shadow on the anchor does not turn the sun
        // off for the whole character: its stripes still fall on the body
        // through `key_reach` below.
        var sun_at = sun_seen;
        if anchored {
            let side = normalize(cross(sun_dir, vec3<f32>(0.0, 1.0, 0.0)) + vec3<f32>(1e-4, 0.0, 0.0));
            let out = anchor + sun_dir * 0.5;
            sun_at = (sun_visibility(out, sun_dir, vec2<f32>(0.5))
                + sun_visibility(out + vec3<f32>(0.0, 0.35, 0.0), sun_dir, vec2<f32>(0.5))
                + sun_visibility(out - vec3<f32>(0.0, 0.35, 0.0), sun_dir, vec2<f32>(0.5))
                + sun_visibility(out + side * 0.2, sun_dir, vec2<f32>(0.5))
                + sun_visibility(out - side * 0.2, sun_dir, vec2<f32>(0.5))) * 0.2;
            if character.c.z > 0.5 {
                sun_at *= character.d.x;
            }
        }
        let aw = mtoon_luma(sun_colour) * sun_at;
        char_dir += aw * sun_dir;
        char_weight += aw;
        // A light's shadow counts only where the surface faces it: on its
        // own far side (the body's own shadow of a light from behind) the
        // stylised direction decides (mtoon_stylise_light); window bars and
        // leaves fall on the side facing the light and are kept.
        let sun_facing = smoothstep(0.0, 0.2, dot(n, sun_dir));
        key_reach += aw * mix(1.0, sun_seen, sun_facing);
        // Colour: the sun as far as it reaches the character (not this
        // pixel's own self-shadow), cast shadows only where it faces it.
        let sun_colour_seen = select(sun_seen, mix(sun_at, sun_seen, sun_facing), anchored);
        let bias = select(1.0, 4.0, mode >= 1u);
        let e = mtoon_luma(sun_colour) * sun_seen * bias;
        let w = e * e * e * e + 1e-12;
        let r = linearstep(-1.0 + toony, 1.0 - toony, dot(n, sun_dir) + shift);
        let m = mix(shade * 0.2, base, r) * sun_colour * sun_seen;
        present += sun_colour * sun_colour_seen;
        lit_light += sun_colour * sun_seen * r;
        weights += w;
        key_visible += w * sun_colour * sun_seen;
        key_colour += w * sun_colour;
        key_dir += w * sun_dir;
        through_ramp += m;
        through_ramp_key += w * m;
        behind += sun_colour * sun_seen * max(dot(sun_dir, -view_dir), 0.0);
    }
    // The lamps.
    let lamp_count = min(lamps.count.x, 32u);
    for (var i = 0u; i < lamp_count; i++) {
        let light = lamps.lights[i];
        let reach = light.direction.w + length(light.spot.xyz) * select(0.0, 1.0, light.position.w > 2.5);
        // At the anchor (the character's one light direction).
        var aw = 0.0;
        var lamp_at = 1.0;
        if anchored {
            let away_a = anchor - light.position.xyz;
            if light.direction.w <= 0.0 || dot(away_a, away_a) <= reach * reach {
                let at = sample_light(light, anchor);
                aw = mtoon_luma(mtoon_compress(at.radiance, cap));
                if aw > 1e-4 {
                    lamp_at = lamp_shadow(light, anchor + at.l * 0.35, at.l, vec2<f32>(0.5));
                    aw *= lamp_at;
                    char_dir += aw * at.l;
                    char_weight += aw;
                }
            }
        }
        let away = world - light.position.xyz;
        if light.direction.w > 0.0 && dot(away, away) > reach * reach {
            key_reach += aw;
            continue;
        }
        let lamp = sample_light(light, world);
        if !anchored {
            aw = mtoon_luma(mtoon_compress(lamp.radiance, cap));
            char_dir += aw * lamp.l;
            char_weight += aw;
        }
        if max(lamp.radiance.r, max(lamp.radiance.g, lamp.radiance.b)) < 1e-4 {
            key_reach += aw;
            continue;
        }
        let c = mtoon_compress(lamp.radiance, cap);
        let v = deferred_lamp_shadow(light, world, n, pixel);
        if !anchored {
            // (Without an anchor the weight carries this pixel's shadow.)
            char_dir += aw * (v - 1.0) * lamp.l;
            char_weight += aw * (v - 1.0);
        }
        let lamp_facing = smoothstep(0.0, 0.2, dot(n, lamp.l));
        key_reach += aw * mix(1.0, v, lamp_facing);
        let lamp_seen = select(v, mix(lamp_at, v, lamp_facing), anchored);
        dbg_track_light(lamp.radiance, v, true);
        let e = mtoon_luma(c) * v * select(1.0, 0.0, mode == 2u);
        let w = e * e * e * e;
        let r = linearstep(-1.0 + toony, 1.0 - toony, dot(n, lamp.l) + shift);
        let m = mix(shade * 0.2, base, r) * c * v;
        present += c * lamp_seen;
        lit_light += c * v * r;
        weights += w;
        key_visible += w * c * v;
        key_colour += w * c;
        key_dir += w * lamp.l;
        through_ramp += m;
        through_ramp_key += w * m;
        behind += c * v * max(dot(lamp.l, -view_dir), 0.0);
    }

    let inv = 1.0 / weights;
    key_visible *= inv;
    key_colour *= inv;
    var l = sun_dir;
    if dot(key_dir, key_dir) > 1e-20 {
        l = normalize(key_dir);
    }
    // No light at all (or all blocked): the sun's colour, nothing visible.
    if mtoon_luma(key_colour) < 1e-5 {
        key_colour = sun_colour;
    }
    let seen = clamp(mtoon_luma(key_visible) / max(mtoon_luma(key_colour), 1e-5), 0.0, 1.0);
    let shading = linearstep(-1.0 + toony, 1.0 - toony, dot(n, l) + shift) * seen;

    // Classic MToon with the key light: shade × light on the far side.
    let classic = mix(authored_shade, base, shading) * key_colour;
    // Scene-lit: the room's own light direction at this spot (the baked
    // volume's linear band, read by mtoon_environment) or the sky's; a light
    // with little direction (overcast, an even room) does not vote below.
    var env_dir = mtoon_environment_dir();
    var directional = 1.0;
    if gi_volume_on() && anchored {
        // At the anchor, once for the whole character: this pixel's own
        // lookup (near the floor, the chair) turned the character's light
        // from pixel to pixel and cut a leg by two edges.
        gi_smooth = true;
        let _at_anchor = gi_volume_irradiance(anchor, vec3<f32>(0.0, 1.0, 0.0));
        gi_smooth = false;
    }
    if gi_volume_on() && dot(gi_last_l1, gi_last_l1) > 1e-12 {
        env_dir = normalize(gi_last_l1);
        directional = smoothstep(0.05, 0.25, length(gi_last_l1) / max(gi_last_l0, 1e-6));
    }
    let n_env = dot(n, env_dir) + shift;
    // One light / shade edge per character, every light's colour. All the
    // lights are summed where the character stands (brightness × whether
    // they reach it) into one direction, the character's own parallel
    // light: its terminator is the only edge, so a body between two lamps
    // is not striped by two half-lit sides. The room's directional light
    // joins the sum (weaker, no shadow). Where that light is blocked at
    // this pixel (a cast shadow: hair on the face, an arm on the body) the
    // pixel takes the shade layer. Both layers carry the mix of all the
    // lights' colours: lit = base × (all the light present + environment),
    // shade = shade colour × (environment + fill + a share of the lights).
    let env_strength = mtoon_luma(env.sh[0].rgb * 0.282095) * character.e.y * directional;
    var dir_sum = char_dir + env_dir * env_strength * 0.5;
    var l_char = env_dir;
    if dot(dir_sum, dir_sum) > 1e-12 {
        l_char = normalize(dir_sum);
    }
    l_char = mtoon_stylise_light(l_char, globals.eye.xyz - anchor);
    // How much of the character's light reaches this pixel.
    var reach_share = 1.0;
    if char_weight > 1e-4 {
        reach_share = clamp(key_reach / char_weight, 0.0, 1.0);
    }
    // One narrow edge (antialiased by MSAA), then cast shadows.
    let key_frac = clamp(char_weight / max(char_weight + mtoon_luma(environment), 1e-5), 0.0, 1.0);
    // No direct light worth the name here (only the room's light: under a
    // roof, in a dark corner): the whole character is in the shade layer,
    // and the second shade draws its form.
    let has_key = smoothstep(0.15, 0.35, key_frac);
    let lit_t = smoothstep(-0.05, 0.05, dot(n, l_char) + shift) * smoothstep(0.35, 0.65, reach_share) * has_key;
    // How much the direct light outweighs the room light at the character:
    // the fill makes up the rest on both layers.
    let fill = character.e.w * (present + environment) * (1.0 - lit_t * key_frac);
    let lit_side = base * mtoon_compress(present + environment, cap) + shade * fill;
    // Wholly in the shade (no key), the shade layer is the whole character:
    // its colour halfway to the base colour, so it stays as bright as the
    // room around it (as "PBR 寫實" there); the second shade gives the form.
    let shade_tone = mix(shade, base, 0.5 * (1.0 - has_key));
    let shade_flat = shade_tone * (environment + fill + present * 0.2);
    // Second shade (雙層影): inside the shade layer, a deeper layer cut by a
    // second hard edge, from a structure light on the camera's side (above,
    // leaning to the side the character's light comes from). Backlit, or
    // wholly in the shade, the front is one shade layer; this edge still
    // draws its form there (under the chin, the far side of arms, legs and
    // the body), the way an artist paints a second shade.
    let up = vec3<f32>(0.0, 1.0, 0.0);
    var key_side = l_char - view_dir * dot(l_char, view_dir);
    key_side.y = 0.0;
    if dot(key_side, key_side) > 1e-6 {
        key_side = normalize(key_side);
    }
    let l_form = normalize(view_dir + up * 0.45 + key_side * 0.3);
    let form_t = smoothstep(SHADE2_EDGE - 0.05, SHADE2_EDGE + 0.05, dot(n, l_form) + shift);
    let shade2_depth = 1.0 - clamp(character.h.x, 0.0, 1.0);
    let shade_side = mix(shade_flat * shade2_depth, shade_flat, form_t);
    var scene = mix(shade_side, lit_side, lit_t);
    // Classic MToon (character.e.z = 0) keeps one key and adds the other
    // lights' share that is not the key.
    let classic_all = classic + max(through_ramp - through_ramp_key * inv, vec3<f32>(0.0));
    var color = mix(classic_all, scene, clamp(character.e.z, 0.0, 1.0));
    // Rim: the environment and the lights behind, at grazing angles.
    // Its colour is not the base colour alone: at grazing angles every
    // surface reflects towards white (Fresnel; cloth's sheen), and MToon's
    // own rim is added, not multiplied by the base. Times the base, black
    // trousers or hair against a bright window got no rim at all and their
    // whole form was one flat dark shape; light colours barely change.
    let rim = pow(1.0 - clamp(dot(n, view_dir), 0.0, 1.0), 4.0) * character.f.y;
    let rim_tint = base + (vec3<f32>(1.0) - base) * RIM_SHEEN;
    color += rim_tint * mtoon_compress(environment * 0.5 + behind, cap) * rim;
    if dbg_on() {
        dbg_sun = sun_seen;
        dbg_direct = mix(shade * present * 0.2, base * present, lit_t) * character.f.w;
        dbg_toon_on = true;
        dbg_toon_lit = lit_t;
        dbg_toon_shade2 = 1.0 - form_t;
        dbg_toon_cast = 1.0 - smoothstep(0.35, 0.65, reach_share);
        dbg_toon_lit_colour = lit_side * character.f.w;
        dbg_toon_shade_colour = shade_side * character.f.w;
        dbg_toon_mix = (present + environment) * character.f.w;
        dbg_toon_rim = rim_tint * mtoon_compress(environment * 0.5 + behind, cap) * rim * character.f.w;
        dbg_toon_dir = l_char;
        dbg_indirect = mix(mix(shade_tone * shade2_depth, shade_tone, form_t) * (environment + fill), base * environment + shade * fill, lit_t) * character.f.w;
    }
    return color * character.f.w;
}

fn mtoon_out(color: vec3<f32>, alpha: f32, distance: f32) -> FragmentOut {
    var out: FragmentOut;
    out.color = vec4<f32>(color, alpha);
    out.part = style_part(alpha);
    out.distance = style_distance(alpha, distance);
    if dbg_writes() {
        out = dbg_out(out, alpha);
    }
    return out;
}

@fragment
fn fs_main(in: VertexOut, @builtin(front_facing) front_facing: bool) -> FragmentOut {
    // Everything that needs screen-space derivatives happens first, before
    // any discard.
    let raw_base = textureSample(base_texture, base_sampler, in.uv) * draw.base_color;
    var base = vec4<f32>(apply_tint(raw_base.rgb, in.tint), raw_base.a);
    var shade = tint_shade(textureSample(shade_texture, shade_sampler, in.uv).rgb * draw.shade_color.rgb, raw_base.rgb, base.rgb, in.tint);
    let alpha_width = fwidth(base.a);
    // For the bounced light's upsampling (screen_gi_apply.wgsl).
    let gi_dpx = dpdx(in.world);
    let gi_dpy = dpdy(in.world);
    // Render debug views (debug_view_mesh.wgsl): derivatives now; clay,
    // direct and indirect light shade one grey material (mtoon_shift).
    dbg_begin(in.world, in.uv);
    if dbg_clay() {
        base = vec4<f32>(vec3<f32>(0.75), base.a);
        shade = vec3<f32>(0.75 * CLAY_SHADE_RATIO);
    }

    var alpha = 1.0;
    if draw.alpha_mode == 1u {
        // MASK. The pipeline has alpha-to-coverage on: sharpening alpha around
        // the cutoff to one pixel gives anti-aliased cut-out edges with MSAA.
        // Where alpha does not vary across the pixel there is no edge, and the
        // glTF rule applies as written: opaque when alpha >= cutoff.
        if alpha_width < 1e-5 {
            alpha = select(0.0, 1.0, base.a >= draw.params.x);
        } else {
            alpha = clamp((base.a - draw.params.x) / alpha_width + 0.5, 0.0, 1.0);
        }
        if alpha <= 0.0 {
            discard;
        }
    } else if draw.alpha_mode == 2u {
        // BLEND.
        alpha = base.a;
    }

    // Back faces of double-sided materials are lit with the flipped normal.
    let normal_length = length(in.normal);
    var normal = vec3<f32>(0.0, 0.0, 1.0);
    if normal_length > 1e-6 {
        normal = in.normal / normal_length;
    }
    if !front_facing {
        normal = -normal;
    }
    dbg_surface(in.world, normal, base.rgb, vec2<f32>(draw.pbr.y, draw.pbr.x), select(vec3<f32>(0.0), draw.emissive.rgb, draw.emissive_mtoon == 1u && !dbg_clay()), in.distance, in.uv, in.clip.xy);

    // Characters split light / shade at a visibility threshold: their
    // shadow-map lookups take no per-pixel pattern (shadow_stable), else a
    // hair's shadow on the face is a dotted grid that crawls.
    shadow_stable = draw.part.a > 0.5;
    // Characters lit by the scene (CharacterUniform::mtoon_lit): the shade
    // side from the environment, the terminator from the strongest light.
    if draw.part.a > 0.5 && character.e.x > 0.5 {
        return mtoon_out(mtoon_scene(base.rgb, shade, normal, in.world, in.clip.xy), alpha, in.distance);
    }

    // getShading(): N.L, shifted, then squeezed into a band by the toony factor.
    let n_dot_l = clamp(dot(normal, globals.light_dir.xyz), -1.0, 1.0);
    // The main light's shadow joins the lit / shade split: shadowed parts
    // take the shade colour, with the same soft edge as the terminator.
    let sun = deferred_sun(in.world, normal, in.clip.xy);
    var shading = linearstep(-1.0 + mtoon_toony(), 1.0 - mtoon_toony(), n_dot_l + mtoon_shift()) * sun;
    // Baked probes: the sun only as far as it reaches the character, and
    // the whole picture as bright as the probes' ambient light where the
    // sun does not (so the look outdoors is unchanged, rooms are darker).
    var probe = vec3<f32>(1.0);
    if character.c.z > 0.5 {
        shading *= character.d.x;
        probe = mix(character.d.yzw, vec3<f32>(1.0), character.d.x);
    }
    // getDiffuse(): mix of the shade and lit colours, times the light colour.
    // The sun's colour (golden hour) tints only the lit side; the shade
    // colour stays as authored.
    var color = mix(shade, base.rgb * globals.light_color.rgb, shading) * probe;
    let dbg_before = color;
    // Screen-space ambient occlusion on the shade (ambient) part and light
    // bounced off what is on screen (screen_gi_apply.wgsl); scene props get
    // both, characters a share of the bounce. Lamps and emission stay as is.
    gi_normal = normal;
    screen_gi_dpx = gi_dpx;
    screen_gi_dpy = gi_dpy;
    screen_gi_vertex_ao = in.ao;
    color = screen_gi_apply(color, shade * probe, base.rgb * globals.light_color.rgb, in.world, draw.part.a < 0.5);
    if dbg_on() {
        dbg_track_light(globals.light_color.rgb, sun, false);
        dbg_sun = sun;
        dbg_direct = base.rgb * globals.light_color.rgb * shading * probe;
        dbg_indirect = max(shade * (1.0 - shading) * probe + (color - dbg_before), vec3<f32>(0.0));
    }
    // The props' lamps: the same lit / shade split per lamp, the shaded side
    // only faintly (a lamp behind a surface hardly lights it).
    let lamp_count = min(lamps.count.x, 32u);
    let view_dir = normalize(globals.eye.xyz - in.world);
    for (var i = 0u; i < lamp_count; i++) {
        let light = lamps.lights[i];
        // Out of reach (range plus a strip's half length): skip early.
        let reach = light.direction.w + length(light.spot.xyz) * select(0.0, 1.0, light.position.w > 2.5);
        let away = in.world - light.position.xyz;
        if light.direction.w > 0.0 && dot(away, away) > reach * reach {
            continue;
        }
        var lamp = sample_light(light, in.world);
        if max(lamp.radiance.r, max(lamp.radiance.g, lamp.radiance.b)) < 1e-4 {
            continue;
        }
        let lamp_seen = deferred_lamp_shadow(light, in.world, normal, in.clip.xy);
        dbg_track_light(lamp.radiance, lamp_seen, true);
        lamp.radiance *= lamp_seen;
        let lit = linearstep(-1.0 + mtoon_toony(), 1.0 - mtoon_toony(), dot(normal, lamp.l) + mtoon_shift());
        color += mix(shade * 0.2, base.rgb, lit) * lamp.radiance;
        if dbg_on() {
            dbg_direct += mix(shade * 0.2, base.rgb, lit) * lamp.radiance;
        }
        if draw.emissive_mtoon == 1u {
            color += lamp_highlight(normal, view_dir, lamp.l, base.rgb, draw.pbr.x, draw.pbr.y) * lamp.radiance;
        }
    }
    if draw.emissive_mtoon == 1u && !dbg_clay() {
        color += draw.emissive.rgb;
    }
    var out: FragmentOut;
    out.color = vec4<f32>(color, alpha);
    // Characters mark the mask and the view distance (the style's
    // inputs); everything else occludes them (style_part).
    out.part = style_part(alpha);
    out.distance = style_distance(alpha, in.distance);
    if dbg_writes() {
        out = dbg_out(out, alpha);
    }
    return out;
}
