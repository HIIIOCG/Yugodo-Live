// Without ray query: a shadow map from the key light with a rotated PCF
// disk, and screen-space AO from the G-buffer. Same output as raytrace.wgsl.
@group(0) @binding(0) var<uniform> frame: Frame;
@group(0) @binding(1) var g_normal: texture_2d<f32>;
@group(0) @binding(2) var g_position: texture_2d<f32>;
@group(0) @binding(3) var shadow_map: texture_depth_2d;
@group(0) @binding(4) var shadow_sampler: sampler_comparison;
@group(0) @binding(5) var out_raw: texture_storage_2d<rgba16float, write>;

const PCF_TAPS: u32 = 12u;
const SSAO_TAPS: u32 = 8u;

fn shadow_visibility(p: vec3<f32>, n: vec3<f32>, u: vec2<f32>) -> f32 {
    let clip = frame.shadow_view_proj * vec4<f32>(p + n * 0.01, 1.0);
    let ndc = clip.xyz / clip.w;
    let uv = ndc.xy * vec2<f32>(0.5, -0.5) + 0.5;
    if (clip.w <= 0.0 || any(uv < vec2<f32>(0.0)) || any(uv > vec2<f32>(1.0))) {
        return 1.0;
    }
    // Penumbra grows with the light radius over the distance to the light.
    let radius = clamp(frame.light.w / max(clip.w, 0.1) * 0.35, 0.0005, 0.01);
    let spin = u.x * 6.2831853;
    var sum = 0.0;
    for (var i = 0u; i < PCF_TAPS; i = i + 1u) {
        let fi = (f32(i) + u.y) / f32(PCF_TAPS);
        let angle = spin + f32(i) * 2.3999632; // golden angle
        let offset = vec2<f32>(cos(angle), sin(angle)) * sqrt(fi) * radius;
        sum = sum + textureSampleCompareLevel(shadow_map, shadow_sampler, uv + offset, ndc.z - 0.0005);
    }
    return sum / f32(PCF_TAPS);
}

fn ssao(pixel: vec2<u32>, p: vec3<f32>, n: vec3<f32>, f: u32) -> f32 {
    var occluded = 0.0;
    let radius = frame.params.x;
    for (var i = 0u; i < SSAO_TAPS; i = i + 1u) {
        let u = rand2(pixel, f, 2u + i);
        let dir = cosine_dir(n, u);
        let s = p + n * 0.01 + dir * (radius * (0.15 + 0.85 * fract(u.x * 7.31 + u.y)));
        let clip = frame.view_proj * vec4<f32>(s, 1.0);
        if (clip.w <= 0.0) {
            continue;
        }
        let uv = clip.xy / clip.w * vec2<f32>(0.5, -0.5) + 0.5;
        if (any(uv < vec2<f32>(0.0)) || any(uv >= vec2<f32>(1.0))) {
            continue;
        }
        let q = vec2<u32>(uv * frame.size.xy);
        let scene_depth = textureLoad(g_normal, q, 0).w;
        let sample_depth = distance(s, frame.eye.xyz);
        if (scene_depth > 0.0 && scene_depth < sample_depth - 0.02 && sample_depth - scene_depth < radius) {
            occluded = occluded + 1.0;
        }
    }
    return 1.0 - occluded / f32(SSAO_TAPS);
}

@compute @workgroup_size(8, 8)
fn main(@builtin(global_invocation_id) id: vec3<u32>) {
    let size = vec2<u32>(frame.size.xy);
    if (any(id.xy >= size)) {
        return;
    }
    let nd = textureLoad(g_normal, id.xy, 0);
    if (nd.w <= 0.0) {
        textureStore(out_raw, id.xy, vec4<f32>(1.0, 1.0, 0.0, 0.0));
        return;
    }
    let n = nd.xyz;
    let p = textureLoad(g_position, id.xy, 0).xyz;
    let f = u32(frame.eye.w);
    var shadow = 0.0;
    if (dot(n, frame.light.xyz - p) > 0.0) {
        shadow = shadow_visibility(p, n, rand2(id.xy, f, 0u));
    }
    textureStore(out_raw, id.xy, vec4<f32>(shadow, ssao(id.xy, p, n, f), 0.0, 0.0));
}
