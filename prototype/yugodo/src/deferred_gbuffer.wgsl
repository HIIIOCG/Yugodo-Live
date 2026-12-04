// Deferred renderer: depth pre-pass + G-buffer (render/deferred.rs).
// Appended to the "PBR 寫實" shader source (shader.wgsl + pbr shading +
// character_pbr.wgsl ...), so `VertexIn`, `skinned`, `draw`, `character`,
// the material textures and the morph tables are the same as the main pass.
//
// Every opaque and cut-out draw (props, characters, crowd, traffic) writes
// its depth (the main pass then shades with depth test "equal", once per
// pixel) and:
//   normal  rgba16float  octahedral world normal (normal map applied),
//                        roughness, metallic
//   motion  rg16float    this frame's minus last frame's screen position
//                        (uv units, without the TAA jitter): camera motion
//                        and the object's own (skinning, crowd, traffic,
//                        the swivel chair: last frame's joint palette lives
//                        in the second half of every palette buffer)
//   albedo  rgba8unorm   base colour, a: material class (0 prop, 0.5 prop
//                        with a clear coat, 1 character)
// The clip position is @invariant here and in `vs_main`, so both passes
// rasterise bit-identical depths.

struct GbufferFrame {
    // This frame's and last frame's camera, both without the TAA jitter.
    view_proj: mat4x4<f32>,
    prev_view_proj: mat4x4<f32>,
    // x: 1 when the palettes' second halves hold last frame's pose.
    a: vec4<f32>,
};

@group(2) @binding(40) var<uniform> gbuffer_frame: GbufferFrame;

struct GbufferVertex {
    @builtin(position) @invariant clip: vec4<f32>,
    @location(0) normal: vec3<f32>,
    @location(1) uv: vec2<f32>,
    @location(2) world: vec3<f32>,
    @location(3) current: vec4<f32>,
    @location(4) previous: vec4<f32>,
    // Merged still props (shader.wgsl `merged_draw`): the part's colour and
    // roughness, and its emission and metallic.
    @location(5) @interpolate(flat) part: vec4<f32>,
    @location(6) @interpolate(flat) part_light: vec4<f32>,
};

// Last frame's world position of this vertex: morph targets as now (their
// motion is not tracked), skinning with the palette's second half.
fn gbuffer_prev_world(in: VertexIn, vertex: u32, instance: u32, now: vec4<f32>) -> vec4<f32> {
    let half = arrayLength(&joint_palette) / 2u;
    let base = draw.joint_offset + instance * character.palette_stride;
    if gbuffer_frame.a.x < 0.5 || half == 0u || base + max(max(in.joints.x, in.joints.y), max(in.joints.z, in.joints.w)) >= half {
        return now;
    }
    var position = in.position;
    if (draw.morph_slot != 0xffffffffu) {
        let row = draw.morph_slot * ACTIVE_STRIDE;
        let count = min(morph_active[row], 32u);
        for (var i = 0u; i < count; i = i + 1u) {
            let morph_target = morph_active[row + 1u + i * 2u];
            let weight = bitcast<f32>(morph_active[row + 2u + i * 2u]);
            let at = (draw.morph_base + morph_target * draw.vertex_count + vertex) * 2u;
            position = position + weight * morph_deltas[at].xyz;
        }
    }
    let p = half + base;
    if merged_draw() {
        return joint_palette[p] * vec4<f32>(position, 1.0);
    }
    let skin = joint_palette[p + in.joints.x] * in.weights.x
        + joint_palette[p + in.joints.y] * in.weights.y
        + joint_palette[p + in.joints.z] * in.weights.z
        + joint_palette[p + in.joints.w] * in.weights.w;
    return skin * vec4<f32>(position, 1.0);
}

@vertex
fn vs_gbuffer(in: VertexIn, @builtin(vertex_index) vertex: u32, @builtin(instance_index) instance: u32) -> GbufferVertex {
    let s = skinned(in, vertex, instance);
    var out: GbufferVertex;
    // Same expression as vs_main (both @invariant).
    out.clip = globals.view_proj * s.world;
    out.normal = s.normal;
    out.uv = uv_of(in);
    out.world = s.world.xyz;
    out.current = gbuffer_frame.view_proj * s.world;
    out.previous = gbuffer_frame.prev_view_proj * gbuffer_prev_world(in, vertex, instance, s.world);
    out.part = merged_part(in);
    out.part_light = merged_light(in);
    return out;
}

struct GbufferOut {
    @location(0) normal: vec4<f32>,
    @location(1) motion: vec2<f32>,
    @location(2) albedo: vec4<f32>,
};

fn gbuffer_oct(n: vec3<f32>) -> vec2<f32> {
    let m = n / (abs(n.x) + abs(n.y) + abs(n.z));
    if m.z >= 0.0 {
        return m.xy;
    }
    let s = select(vec2<f32>(-1.0), vec2<f32>(1.0), m.xy >= vec2<f32>(0.0));
    return (1.0 - abs(m.yx)) * s;
}

fn gbuffer_uv(clip: vec4<f32>) -> vec2<f32> {
    let ndc = clip.xy / max(clip.w, 1e-6);
    return vec2<f32>(ndc.x * 0.5 + 0.5, 0.5 - ndc.y * 0.5);
}

@fragment
fn fs_gbuffer(in: GbufferVertex, @builtin(front_facing) front_facing: bool) -> GbufferOut {
    var raw_base = textureSample(base_texture, base_sampler, in.uv) * draw.base_color;
    if merged_draw() {
        raw_base = vec4<f32>(raw_base.rgb * in.part.rgb, raw_base.a);
    }
    let mr = textureSample(mr_texture, mr_sampler, in.uv);
    let mapped_normal = textureSample(normal_texture, normal_sampler, in.uv).xyz * 2.0 - 1.0;
    let dp1 = dpdx(in.world);
    let dp2 = dpdy(in.world);
    let duv1 = dpdx(in.uv);
    let duv2 = dpdy(in.uv);
    // Cut-outs: at least everything the shading pass discards (a hard
    // cutoff; the shading pass's soft edge only keeps more).
    if draw.alpha_mode == 1u && raw_base.a < draw.params.x {
        discard;
    }
    let pbr_shaded = character.a.y > 0.5;
    var n = vec3<f32>(0.0, 0.0, 1.0);
    if length(in.normal) > 1e-6 {
        n = normalize(in.normal);
    }
    if !front_facing {
        n = -n;
    }
    if pbr_shaded && draw.has.y > 0.5 {
        let dp2perp = cross(dp2, n);
        let dp1perp = cross(n, dp1);
        var t = -(dp2perp * duv1.x + dp1perp * duv2.x);
        var b = dp2perp * duv1.y + dp1perp * duv2.y;
        let inv = inverseSqrt(max(max(dot(t, t), dot(b, b)), 1e-20));
        t *= inv;
        b *= inv;
        let strength = draw.pbr.z * character.b.z;
        let bent = t * (mapped_normal.x * strength) + b * (mapped_normal.y * strength) + n * mapped_normal.z;
        if dot(bent, bent) > 1e-8 {
            n = normalize(bent);
        }
    }
    var roughness = 1.0;
    var metallic = 0.0;
    if pbr_shaded {
        roughness = draw.pbr.y;
        metallic = draw.pbr.x;
        if merged_draw() {
            roughness = in.part.w;
            metallic = in.part_light.w;
        }
        if draw.has.x > 0.5 {
            roughness *= mr.g;
            metallic *= mr.b;
        }
        roughness = clamp(roughness + character.b.x, 0.03, 1.0);
        metallic = clamp(metallic + character.b.y, 0.0, 1.0);
    }
    let prop = draw.part.a < 0.5;
    if prop && pbr_shaded {
        raw_base = vec4<f32>(plausible_albedo(raw_base.rgb, metallic), raw_base.a);
    }
    var kind_id = select(1.0, 0.0, prop);
    if prop && pbr_shaded && u32(draw.uv_row0.w + 0.5) == REFLECT_CLEARCOAT {
        kind_id = 0.5;
    }
    var out: GbufferOut;
    out.normal = vec4<f32>(gbuffer_oct(n), roughness, metallic);
    out.motion = gbuffer_uv(in.current) - gbuffer_uv(in.previous);
    out.albedo = vec4<f32>(clamp(raw_base.rgb, vec3<f32>(0.0), vec3<f32>(1.0)), kind_id);
    return out;
}
