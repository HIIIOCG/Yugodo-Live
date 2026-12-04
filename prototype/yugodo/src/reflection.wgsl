// Reflections (see reflection.rs): the room's reflection probe and the
// colour pyramid that screen-space reflections read.
//
// fs_face: one face of the probe cube (mip 0) from the picture a 90° camera
// took along that face (the probe slot's HDR target; alpha = coverage, 0
// where nothing was drawn, so the shader can show the sky there).
// fs_mip: GGX prefilter of one face of mip m from mip m-1 (roughness grows
// with the mip like the sky's specular cube).
// cs_ssr_first / cs_ssr_down: the previous frame's HDR picture at half
// resolution and its smaller mips (blurrier reflections for rougher
// surfaces).
//
// The bindings of the three kinds of passes use different numbers, so one
// module serves them all.

const PI: f32 = 3.14159265359;

struct FullOut {
    @builtin(position) pos: vec4<f32>,
    @location(0) uv: vec2<f32>,
};

@vertex
fn vs_full(@builtin(vertex_index) i: u32) -> FullOut {
    let x = f32((i << 1u) & 2u);
    let y = f32(i & 2u);
    var out: FullOut;
    out.pos = vec4<f32>(x * 2.0 - 1.0, 1.0 - y * 2.0, 0.0, 1.0);
    out.uv = vec2<f32>(x, y);
    return out;
}

// wgpu cube faces (+X, -X, +Y, -Y, +Z, -Z); s to the right, t down.
fn face_direction(face: u32, s: f32, t: f32) -> vec3<f32> {
    var d: vec3<f32>;
    switch face {
        case 0u: { d = vec3<f32>(1.0, -t, -s); }
        case 1u: { d = vec3<f32>(-1.0, -t, s); }
        case 2u: { d = vec3<f32>(s, 1.0, t); }
        case 3u: { d = vec3<f32>(s, -1.0, -t); }
        case 4u: { d = vec3<f32>(s, -t, 1.0); }
        default: { d = vec3<f32>(-s, -t, -1.0); }
    }
    return normalize(d);
}

// --- probe face ------------------------------------------------------------

struct FaceParams {
    // The capture camera of this face, turned only (eye at the origin).
    view_proj: mat4x4<f32>,
    face: vec4<u32>,
};

@group(0) @binding(0) var face_source: texture_2d<f32>;
@group(0) @binding(1) var face_sampler: sampler;
@group(0) @binding(2) var<uniform> face_params: FaceParams;

@fragment
fn fs_face(in: FullOut) -> @location(0) vec4<f32> {
    let d = face_direction(face_params.face.x, in.uv.x * 2.0 - 1.0, in.uv.y * 2.0 - 1.0);
    let c = face_params.view_proj * vec4<f32>(d, 1.0);
    let ndc = c.xy / max(c.w, 1e-6);
    let uv = clamp(vec2<f32>(ndc.x * 0.5 + 0.5, 0.5 - ndc.y * 0.5), vec2<f32>(0.0), vec2<f32>(1.0));
    let s = textureSampleLevel(face_source, face_sampler, uv, 0.0);
    // Guard against NaN / infinity from the scene.
    let rgb = clamp(s.rgb, vec3<f32>(0.0), vec3<f32>(64.0));
    return vec4<f32>(select(vec3<f32>(0.0), rgb, rgb == rgb), clamp(s.a, 0.0, 1.0));
}

// --- probe mips ------------------------------------------------------------

struct MipParams {
    face: u32,
    // GGX alpha that takes mip m-1 to mip m.
    alpha: f32,
    source_size: f32,
    pad: f32,
};

@group(0) @binding(3) var mip_source: texture_cube<f32>;
@group(0) @binding(4) var mip_sampler: sampler;
@group(0) @binding(5) var<uniform> mip_params: MipParams;

const MIP_SAMPLES: u32 = 48u;

fn radical_inverse(bits_in: u32) -> f32 {
    var bits = bits_in;
    bits = (bits << 16u) | (bits >> 16u);
    bits = ((bits & 0x55555555u) << 1u) | ((bits & 0xAAAAAAAAu) >> 1u);
    bits = ((bits & 0x33333333u) << 2u) | ((bits & 0xCCCCCCCCu) >> 2u);
    bits = ((bits & 0x0F0F0F0Fu) << 4u) | ((bits & 0xF0F0F0F0u) >> 4u);
    bits = ((bits & 0x00FF00FFu) << 8u) | ((bits & 0xFF00FF00u) >> 8u);
    return f32(bits) * 2.3283064365386963e-10;
}

@fragment
fn fs_mip(in: FullOut) -> @location(0) vec4<f32> {
    let n = face_direction(mip_params.face, in.uv.x * 2.0 - 1.0, in.uv.y * 2.0 - 1.0);
    let alpha = max(mip_params.alpha, 1e-3);
    let up = select(vec3<f32>(1.0, 0.0, 0.0), vec3<f32>(0.0, 0.0, 1.0), abs(n.z) < 0.999);
    let tx = normalize(cross(up, n));
    let ty = cross(n, tx);
    var sum = vec4<f32>(0.0);
    var weight = 0.0;
    for (var i = 0u; i < MIP_SAMPLES; i++) {
        let xi = vec2<f32>((f32(i) + 0.5) / f32(MIP_SAMPLES), radical_inverse(i));
        let phi = 2.0 * PI * xi.x;
        let cos_theta = sqrt((1.0 - xi.y) / (1.0 + (alpha * alpha - 1.0) * xi.y));
        let sin_theta = sqrt(max(1.0 - cos_theta * cos_theta, 0.0));
        let h = normalize(tx * (sin_theta * cos(phi)) + ty * (sin_theta * sin(phi)) + n * cos_theta);
        let l = normalize(2.0 * dot(n, h) * h - n);
        let n_dot_l = dot(n, l);
        if n_dot_l > 0.0 {
            sum += textureSampleLevel(mip_source, mip_sampler, l, 0.0) * n_dot_l;
            weight += n_dot_l;
        }
    }
    return sum / max(weight, 1e-6);
}

// --- SSR colour pyramid -----------------------------------------------------

@group(0) @binding(6) var ssr_source: texture_2d<f32>;
@group(0) @binding(7) var ssr_target: texture_storage_2d<rgba16float, write>;
@group(0) @binding(8) var ssr_linear: sampler;

// Mip 0: the HDR picture at half resolution (bilinear = 2x2 average).
@compute @workgroup_size(8, 8)
fn cs_ssr_first(@builtin(global_invocation_id) id: vec3<u32>) {
    let size = textureDimensions(ssr_target);
    if id.x >= size.x || id.y >= size.y {
        return;
    }
    let uv = (vec2<f32>(id.xy) + 0.5) / vec2<f32>(size);
    let c = textureSampleLevel(ssr_source, ssr_linear, uv, 0.0).rgb;
    let rgb = clamp(c, vec3<f32>(0.0), vec3<f32>(64.0));
    textureStore(ssr_target, id.xy, vec4<f32>(select(vec3<f32>(0.0), rgb, rgb == rgb), 1.0));
}

// Mip m from mip m-1: 2x2 average.
@compute @workgroup_size(8, 8)
fn cs_ssr_down(@builtin(global_invocation_id) id: vec3<u32>) {
    let size = textureDimensions(ssr_target);
    if id.x >= size.x || id.y >= size.y {
        return;
    }
    let last = vec2<i32>(textureDimensions(ssr_source)) - 1;
    let base = vec2<i32>(id.xy) * 2;
    var sum = vec4<f32>(0.0);
    for (var k = 0; k < 4; k++) {
        let q = clamp(base + vec2<i32>(k & 1, k >> 1u), vec2<i32>(0), last);
        sum += textureLoad(ssr_source, q, 0);
    }
    textureStore(ssr_target, id.xy, sum * 0.25);
}
