// Bloom as a mip chain, after Jorge Jimenez, "Next Generation Post Processing
// in Call of Duty: Advanced Warfare" (SIGGRAPH 2014):
//
// * down: 13 taps (four overlapping 2x2 boxes plus the centre box) per output
//   texel; the first pass weights each box by 1 / (1 + luma) (Karis average)
//   so a single very bright pixel cannot flicker, and applies the threshold;
// * up: 3x3 tent filter of the smaller mip, added onto the larger one.
//
// The source is always a single-mip view, so its size comes from
// textureDimensions and no per-pass uniforms are needed.

struct BloomParams {
    // Scene multiplier (2^EV), so the threshold works on exposed values.
    exposure: f32,
    threshold: f32,
    // Soft knee width below the threshold.
    knee: f32,
    // Tent radius in source texels.
    radius: f32,
}

@group(0) @binding(0) var source: texture_2d<f32>;
@group(0) @binding(1) var linear_clamp: sampler;
@group(0) @binding(2) var<uniform> params: BloomParams;

fn tap(uv: vec2<f32>, offset: vec2<f32>, texel: vec2<f32>) -> vec3<f32> {
    return textureSampleLevel(source, linear_clamp, uv + offset * texel, 0.0).rgb;
}

fn karis_weight(c: vec3<f32>) -> f32 {
    return 1.0 / (1.0 + luminance(c));
}

// Unity-style soft threshold on the brightest channel.
fn soft_threshold(c: vec3<f32>) -> vec3<f32> {
    let brightness = max3(c);
    let knee = max(params.knee, 1e-5);
    var soft = clamp(brightness - params.threshold + knee, 0.0, 2.0 * knee);
    soft = soft * soft / (4.0 * knee + 1e-5);
    let contribution = max(soft, brightness - params.threshold) / max(brightness, 1e-5);
    return c * max(contribution, 0.0);
}

struct Taps {
    a: vec3<f32>, b: vec3<f32>, c: vec3<f32>,
    d: vec3<f32>, e: vec3<f32>, f: vec3<f32>,
    g: vec3<f32>, h: vec3<f32>, i: vec3<f32>,
    j: vec3<f32>, k: vec3<f32>, l: vec3<f32>, m: vec3<f32>,
}

fn thirteen_taps(uv: vec2<f32>) -> Taps {
    let texel = 1.0 / vec2<f32>(textureDimensions(source));
    var t: Taps;
    t.a = tap(uv, vec2<f32>(-2.0, -2.0), texel);
    t.b = tap(uv, vec2<f32>(0.0, -2.0), texel);
    t.c = tap(uv, vec2<f32>(2.0, -2.0), texel);
    t.d = tap(uv, vec2<f32>(-2.0, 0.0), texel);
    t.e = tap(uv, vec2<f32>(0.0, 0.0), texel);
    t.f = tap(uv, vec2<f32>(2.0, 0.0), texel);
    t.g = tap(uv, vec2<f32>(-2.0, 2.0), texel);
    t.h = tap(uv, vec2<f32>(0.0, 2.0), texel);
    t.i = tap(uv, vec2<f32>(2.0, 2.0), texel);
    t.j = tap(uv, vec2<f32>(-1.0, -1.0), texel);
    t.k = tap(uv, vec2<f32>(1.0, -1.0), texel);
    t.l = tap(uv, vec2<f32>(-1.0, 1.0), texel);
    t.m = tap(uv, vec2<f32>(1.0, 1.0), texel);
    return t;
}

// The metering's result (grade_meter.wgsl); texel 2's alpha is the exposure
// when it is automatic. Only `fs_down_first_metered` reads it.
@group(0) @binding(3) var grade_state: texture_2d<f32>;

// First pass: scene -> mip 0, with exposure, Karis average and threshold.
@fragment
fn fs_down_first(in: VertexOutput) -> @location(0) vec4<f32> {
    return down_first(in, params.exposure);
}

// The same with the metered exposure.
@fragment
fn fs_down_first_metered(in: VertexOutput) -> @location(0) vec4<f32> {
    return down_first(in, textureLoad(grade_state, vec2<i32>(2, 0), 0).a);
}

fn down_first(in: VertexOutput, s: f32) -> vec4<f32> {
    let t = thirteen_taps(in.uv);
    let box0 = (t.a + t.b + t.d + t.e) * (0.25 * s);
    let box1 = (t.b + t.c + t.e + t.f) * (0.25 * s);
    let box2 = (t.d + t.e + t.g + t.h) * (0.25 * s);
    let box3 = (t.e + t.f + t.h + t.i) * (0.25 * s);
    let box4 = (t.j + t.k + t.l + t.m) * (0.25 * s);
    let w0 = 0.125 * karis_weight(box0);
    let w1 = 0.125 * karis_weight(box1);
    let w2 = 0.125 * karis_weight(box2);
    let w3 = 0.125 * karis_weight(box3);
    let w4 = 0.5 * karis_weight(box4);
    let sum = box0 * w0 + box1 * w1 + box2 * w2 + box3 * w3 + box4 * w4;
    let color = sum / (w0 + w1 + w2 + w3 + w4);
    return vec4<f32>(soft_threshold(color), 1.0);
}

// Further passes: mip n-1 -> mip n, plain 13-tap weights.
@fragment
fn fs_down(in: VertexOutput) -> @location(0) vec4<f32> {
    let t = thirteen_taps(in.uv);
    var color = t.e * 0.125;
    color += (t.a + t.c + t.g + t.i) * 0.03125;
    color += (t.b + t.d + t.f + t.h) * 0.0625;
    color += (t.j + t.k + t.l + t.m) * 0.125;
    return vec4<f32>(color, 1.0);
}

// mip n+1 -> mip n, added by the pipeline's blend state.
@fragment
fn fs_up(in: VertexOutput) -> @location(0) vec4<f32> {
    let texel = params.radius / vec2<f32>(textureDimensions(source));
    var color = tap(in.uv, vec2<f32>(0.0, 0.0), texel) * 4.0;
    color += (tap(in.uv, vec2<f32>(0.0, -1.0), texel) + tap(in.uv, vec2<f32>(-1.0, 0.0), texel)
        + tap(in.uv, vec2<f32>(1.0, 0.0), texel) + tap(in.uv, vec2<f32>(0.0, 1.0), texel)) * 2.0;
    color += tap(in.uv, vec2<f32>(-1.0, -1.0), texel) + tap(in.uv, vec2<f32>(1.0, -1.0), texel)
        + tap(in.uv, vec2<f32>(-1.0, 1.0), texel) + tap(in.uv, vec2<f32>(1.0, 1.0), texel);
    return vec4<f32>(color / 16.0, 1.0);
}
