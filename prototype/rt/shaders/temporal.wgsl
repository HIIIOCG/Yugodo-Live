// Temporal accumulation (the "T" of SVGF): reproject last frame's history
// through the previous camera, reject it on depth / normal mismatch, blend
// with this frame's noisy sample and keep first and second moments so the
// spatial filter knows how noisy each pixel still is.
@group(0) @binding(0) var<uniform> frame: Frame;
@group(0) @binding(1) var raw: texture_2d<f32>;
@group(0) @binding(2) var g_normal: texture_2d<f32>;
@group(0) @binding(3) var g_position: texture_2d<f32>;
@group(0) @binding(4) var prev_normal: texture_2d<f32>;
// rg = mean (shadow, ao), ba = second moments.
@group(0) @binding(5) var history_in: texture_2d<f32>;
@group(0) @binding(6) var length_in: texture_2d<f32>;
@group(0) @binding(7) var history_out: texture_storage_2d<rgba16float, write>;
@group(0) @binding(8) var length_out: texture_storage_2d<r32float, write>;
// rg = mean, ba = variance: input of the spatial filter.
@group(0) @binding(9) var filter_out: texture_storage_2d<rgba16float, write>;

@compute @workgroup_size(8, 8)
fn main(@builtin(global_invocation_id) id: vec3<u32>) {
    let size = vec2<u32>(frame.size.xy);
    if (any(id.xy >= size)) {
        return;
    }
    let current = textureLoad(raw, id.xy, 0).xy;
    let nd = textureLoad(g_normal, id.xy, 0);
    if (nd.w <= 0.0) {
        textureStore(history_out, id.xy, vec4<f32>(current, current * current));
        textureStore(length_out, id.xy, vec4<f32>(0.0));
        textureStore(filter_out, id.xy, vec4<f32>(current, 0.0, 0.0));
        return;
    }
    let p = textureLoad(g_position, id.xy, 0).xyz;

    // Where was this point last frame?
    var valid = frame.params.y < 0.5;
    let prev_clip = frame.prev_view_proj * vec4<f32>(p, 1.0);
    var prev_pixel = vec2<i32>(-1, -1);
    if (prev_clip.w > 0.0) {
        let uv = prev_clip.xy / prev_clip.w * vec2<f32>(0.5, -0.5) + 0.5;
        prev_pixel = vec2<i32>(floor(uv * frame.size.xy));
    }
    valid = valid && all(prev_pixel >= vec2<i32>(0)) && all(prev_pixel < vec2<i32>(size));
    var history = vec4<f32>(current, current * current);
    var count = 0.0;
    if (valid) {
        let q = vec2<u32>(prev_pixel);
        let prev = textureLoad(prev_normal, q, 0);
        let expected = distance(p, frame.prev_eye.xyz);
        let same_surface = dot(prev.xyz, nd.xyz) > 0.9 && abs(prev.w - expected) < 0.03 * expected + 0.01;
        if (same_surface) {
            history = textureLoad(history_in, q, 0);
            count = textureLoad(length_in, q, 0).x;
        }
    }
    count = min(count + 1.0, frame.params.z);
    let alpha = 1.0 / count;
    let mean = mix(history.xy, current, alpha);
    let moment = mix(history.zw, current * current, alpha);
    var variance = max(moment - mean * mean, vec2<f32>(0.0));
    // A short history says little about the noise: assume it is high.
    if (count < 4.0) {
        variance = max(variance, vec2<f32>(0.25 / count));
    }
    textureStore(history_out, id.xy, vec4<f32>(mean, moment));
    textureStore(length_out, id.xy, vec4<f32>(count));
    textureStore(filter_out, id.xy, vec4<f32>(mean, variance));
}
