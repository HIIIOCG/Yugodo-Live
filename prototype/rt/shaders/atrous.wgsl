// One iteration of the edge-aware a-trous wavelet filter (the spatial part of
// SVGF, Schied et al. 2017): a 5x5 B3-spline kernel with holes of `step`
// pixels, weighted by normal, depth and value similarity, where the value
// tolerance follows the per-pixel variance. Variance is filtered with the
// squared weights.
@group(0) @binding(0) var<uniform> frame: Frame;
struct Step {
    // x step in pixels.
    value: vec4<f32>,
};
@group(0) @binding(1) var<uniform> pass_step: Step;
@group(0) @binding(2) var input: texture_2d<f32>;
@group(0) @binding(3) var g_normal: texture_2d<f32>;
@group(0) @binding(4) var output: texture_storage_2d<rgba16float, write>;

fn kernel(i: i32) -> f32 {
    let a = abs(i);
    if (a == 0) {
        return 0.375;
    }
    if (a == 1) {
        return 0.25;
    }
    return 0.0625;
}

@compute @workgroup_size(8, 8)
fn main(@builtin(global_invocation_id) id: vec3<u32>) {
    let size = vec2<i32>(frame.size.xy);
    let p = vec2<i32>(id.xy);
    if (any(p >= size)) {
        return;
    }
    let center = textureLoad(input, p, 0);
    let nd = textureLoad(g_normal, p, 0);
    if (nd.w <= 0.0) {
        textureStore(output, p, center);
        return;
    }
    let step_px = i32(pass_step.value.x);
    // Value tolerance from the (pre-blurred) variance.
    let sigma = 4.0 * sqrt(max(center.zw, vec2<f32>(1e-6))) + 1e-3;
    var sum = vec2<f32>(0.0);
    var weights = vec2<f32>(0.0);
    var variance = vec2<f32>(0.0);
    for (var dy = -2; dy <= 2; dy = dy + 1) {
        for (var dx = -2; dx <= 2; dx = dx + 1) {
            let q = p + vec2<i32>(dx, dy) * step_px;
            if (any(q < vec2<i32>(0)) || any(q >= size)) {
                continue;
            }
            let sample_nd = textureLoad(g_normal, q, 0);
            if (sample_nd.w <= 0.0) {
                continue;
            }
            let s = textureLoad(input, q, 0);
            let w_normal = pow(max(dot(nd.xyz, sample_nd.xyz), 0.0), 64.0);
            let pixels = f32(step_px) * length(vec2<f32>(f32(dx), f32(dy)));
            let w_depth = exp(-abs(nd.w - sample_nd.w) / (nd.w * 0.004 * max(pixels, 1.0) + 1e-4));
            let w_value = exp(-abs(center.xy - s.xy) / sigma);
            let w = kernel(dx) * kernel(dy) * w_normal * w_depth * w_value;
            sum = sum + w * s.xy;
            weights = weights + w;
            variance = variance + w * w * s.zw;
        }
    }
    let safe = max(weights, vec2<f32>(1e-6));
    textureStore(output, p, vec4<f32>(sum / safe, variance / (safe * safe)));
}
