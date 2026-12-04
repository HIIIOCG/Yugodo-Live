// Local exposure (grade.rs, "人眼適應"): the eye adapts to each part of
// the view, not to one level for the whole picture. Two tiny passes at
// 1/16 of the picture, read by the composite (`local_exposure` there):
//
// fs_local_log: per 16 x 16 block, the mean of log2 luminance of the HDR
//   picture (16 bilinear taps, each the mean of 2 x 2 pixels).
// fs_local_base: the base layer, an edge-aware (bilateral) blur of that in
//   a 9 x 9 neighbourhood: blocks more than about a stop away count
//   little, so a window's brightness does not leak onto the wall beside
//   it. rg = (base, the block's own mean): the composite's upsampling
//   compares each pixel's own log luminance with the blocks' means.
//
// The composite then compresses the base's distance from the global
// adaptation level (highlights and shadows each by their own factor) and
// keeps the detail (log L - base) as it is: the window, the street and
// the room's shadows all keep their texture.

@group(0) @binding(0) var source: texture_2d<f32>;
@group(0) @binding(1) var linear_clamp: sampler;

const LOCAL_LOG_MIN: f32 = -16.0;
// Range sigma of the bilateral base, stops.
const LOCAL_RANGE: f32 = 1.0;

@fragment
fn fs_local_log(in: VertexOutput) -> @location(0) vec4<f32> {
    let size = vec2<f32>(textureDimensions(source));
    let block = floor(in.position.xy) * 16.0;
    var sum = 0.0;
    for (var j = 0; j < 4; j++) {
        for (var i = 0; i < 4; i++) {
            // Centre of a 2 x 2 pixel quad inside the 16 x 16 block.
            let p = block + vec2<f32>(f32(i), f32(j)) * 4.0 + 2.0;
            let c = textureSampleLevel(source, linear_clamp, min(p, size - 1.0) / size, 0.0).rgb;
            let l = luminance(min(max(c, vec3<f32>(0.0)), vec3<f32>(65000.0)));
            sum += max(log2(max(l, 1e-6)), LOCAL_LOG_MIN);
        }
    }
    return vec4<f32>(sum / 16.0, 0.0, 0.0, 1.0);
}

@fragment
fn fs_local_base(in: VertexOutput) -> @location(0) vec4<f32> {
    let size = vec2<i32>(textureDimensions(source));
    let at = vec2<i32>(in.position.xy);
    let centre = textureLoad(source, at, 0).r;
    var sum = 0.0;
    var weight = 0.0;
    for (var j = -4; j <= 4; j++) {
        for (var i = -4; i <= 4; i++) {
            let q = clamp(at + vec2<i32>(i, j), vec2<i32>(0), size - 1);
            let l = textureLoad(source, q, 0).r;
            let d = l - centre;
            let w = exp(-f32(i * i + j * j) / (2.0 * 2.5 * 2.5)) * exp(-d * d / (2.0 * LOCAL_RANGE * LOCAL_RANGE));
            sum += l * w;
            weight += w;
        }
    }
    return vec4<f32>(sum / max(weight, 1e-6), centre, 0.0, 1.0);
}
