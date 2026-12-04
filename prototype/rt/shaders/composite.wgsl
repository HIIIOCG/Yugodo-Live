// Shading: albedo x (key light x visibility + ambient x AO), filmic tone map,
// sRGB encode. `view.mode`: 0 final image, 1 light visibility, 2 AO.
@group(0) @binding(0) var<uniform> frame: Frame;
struct View {
    mode: vec4<f32>,
};
@group(0) @binding(1) var<uniform> view: View;
@group(0) @binding(2) var g_albedo: texture_2d<f32>;
@group(0) @binding(3) var g_normal: texture_2d<f32>;
@group(0) @binding(4) var g_position: texture_2d<f32>;
@group(0) @binding(5) var lighting: texture_2d<f32>;
@group(0) @binding(6) var output: texture_storage_2d<rgba8unorm, write>;

fn srgb(c: vec3<f32>) -> vec3<f32> {
    let lo = c * 12.92;
    let hi = 1.055 * pow(c, vec3<f32>(1.0 / 2.4)) - 0.055;
    return select(hi, lo, c <= vec3<f32>(0.0031308));
}

// ACES fit (Narkowicz 2015).
fn tonemap(x: vec3<f32>) -> vec3<f32> {
    return clamp((x * (2.51 * x + 0.03)) / (x * (2.43 * x + 0.59) + 0.14), vec3<f32>(0.0), vec3<f32>(1.0));
}

@compute @workgroup_size(8, 8)
fn main(@builtin(global_invocation_id) id: vec3<u32>) {
    let size = vec2<u32>(frame.size.xy);
    if (any(id.xy >= size)) {
        return;
    }
    let vis = textureLoad(lighting, id.xy, 0).xy;
    let mode = u32(view.mode.x);
    if (mode == 1u) {
        textureStore(output, id.xy, vec4<f32>(vec3<f32>(vis.x), 1.0));
        return;
    }
    if (mode == 2u) {
        textureStore(output, id.xy, vec4<f32>(vec3<f32>(vis.y), 1.0));
        return;
    }
    let nd = textureLoad(g_normal, id.xy, 0);
    if (nd.w <= 0.0) {
        textureStore(output, id.xy, vec4<f32>(srgb(vec3<f32>(0.55, 0.65, 0.8)), 1.0));
        return;
    }
    let albedo = textureLoad(g_albedo, id.xy, 0).rgb;
    let p = textureLoad(g_position, id.xy, 0).xyz;
    let to_light = frame.light.xyz - p;
    let d2 = max(dot(to_light, to_light), 0.01);
    let l = to_light * inverseSqrt(d2);
    let direct = vec3<f32>(1.0, 0.95, 0.88) * frame.params.w * max(dot(nd.xyz, l), 0.0) / d2 * vis.x;
    let sky = mix(vec3<f32>(0.22, 0.21, 0.2), vec3<f32>(0.3, 0.32, 0.36), nd.y * 0.5 + 0.5);
    let ambient = sky * vis.y;
    let color = albedo * (direct + ambient);
    textureStore(output, id.xy, vec4<f32>(srgb(tonemap(color)), 1.0));
}
