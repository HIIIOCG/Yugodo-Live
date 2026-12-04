// Generic helpers for the low-resolution chains:
// * fs_block_avg: average of factor x factor source texels (mode 1: use the
//   source alpha for every channel, i.e. the character mask);
// * fs_gauss: one direction of a separable Gaussian with a sigma per channel
//   and an optional hard radius (a.z > 0, Blender's "Gaussian" kernel);
//   mode 1: blur the red channel with every sigma; mode 2: blur the part ID
//   (scaled as in Yugo's ID groups, from `mask_id`) and the depth (`source`);
// * fs_morph: square dilate (+radius) / erode (-radius) per channel, like
//   Blender's Dilate/Erode "Steps"; with a direction (a.xy) only along it,
//   so a square can be done as two passes (mode 1: red channel, mode 3:
//   alpha channel, i.e. the mask, for every channel);
// * fs_parts_blur: ①'s and ②'s ID / depth blurs in one pass, two outputs;
// * fs_env_prefilter: ④'s "darken inside, lighten with two shifted, scaled
//   copies" step, averaged over a block, as the first step of the wide blur.

@group(0) @binding(0) var source: texture_2d<f32>;
@group(0) @binding(1) var mask_id: texture_2d<f32>;
@group(0) @binding(2) var<uniform> pass_params: BlurParams;
@group(0) @binding(3) var<uniform> yugo: YugoParams;

fn load_clamped(t: vec2<i32>) -> vec4<f32> {
    let size = vec2<i32>(textureDimensions(source));
    return textureLoad(source, clamp(t, vec2<i32>(0), size - 1), 0);
}

@fragment
fn fs_block_avg(in: VertexOutput) -> @location(0) vec4<f32> {
    let factor = i32(pass_params.a.z);
    let base = vec2<i32>(in.position.xy) * factor;
    var sum = vec4<f32>(0.0);
    for (var y = 0; y < factor; y++) {
        for (var x = 0; x < factor; x++) {
            let v = load_clamped(base + vec2<i32>(x, y));
            sum += select(v, v.aaaa, pass_params.a.w == 1.0);
        }
    }
    return sum / f32(factor * factor);
}

// Blender: RGB Curves.002 of MattleBasic_ID* (C then R/G/B; both linear).
fn id_scaled(c: vec3<f32>) -> vec3<f32> {
    return c * 0.5074 * vec3<f32>(0.1728, 0.1507, 0.6397);
}

fn gauss_tap(t: vec2<i32>) -> vec4<f32> {
    if pass_params.a.w == 2.0 {
        let size = vec2<i32>(textureDimensions(source));
        let c = clamp(t, vec2<i32>(0), size - 1);
        return vec4<f32>(id_scaled(unmasked_id(textureLoad(mask_id, c, 0))), textureLoad(source, c, 0).r);
    }
    let v = load_clamped(t);
    return select(v, v.rrrr, pass_params.a.w == 1.0);
}

@fragment
fn fs_gauss(in: VertexOutput) -> @location(0) vec4<f32> {
    let center = vec2<i32>(in.position.xy);
    let dir = vec2<i32>(pass_params.a.xy);
    let sigma = pass_params.sigma;
    let widest = max(max(sigma.x, sigma.y), max(sigma.z, sigma.w));
    var radius = min(i32(ceil(3.0 * widest)), 64);
    if pass_params.a.z > 0.0 {
        radius = min(i32(floor(pass_params.a.z)), 64);
    }
    let inv = 1.0 / (2.0 * max(sigma * sigma, vec4<f32>(1e-6)));
    let sharp = sigma < vec4<f32>(0.1);
    var sum = vec4<f32>(0.0);
    var weight = vec4<f32>(0.0);
    for (var i = -radius; i <= radius; i++) {
        let v = gauss_tap(center + dir * i);
        let x = f32(i);
        let w = select(exp(-x * x * inv), vec4<f32>(select(0.0, 1.0, i == 0)), sharp);
        sum += v * w;
        weight += w;
    }
    return sum / max(weight, vec4<f32>(1e-6));
}

fn morph_tap(t: vec2<i32>) -> vec4<f32> {
    let v = load_clamped(t);
    if pass_params.a.w == 1.0 {
        return v.rrrr;
    }
    if pass_params.a.w == 3.0 {
        return v.aaaa;
    }
    return v;
}

@fragment
fn fs_morph(in: VertexOutput) -> @location(0) vec4<f32> {
    let center = vec2<i32>(in.position.xy);
    let radius = vec4<i32>(round(pass_params.sigma));
    let reach = min(max(max(abs(radius.x), abs(radius.y)), max(abs(radius.z), abs(radius.w))), 64);
    let dir = vec2<i32>(pass_params.a.xy);
    let square = all(dir == vec2<i32>(0));
    let start = morph_tap(center);
    var hi = start;
    var lo = start;
    for (var j = -reach; j <= reach; j++) {
        // One row of the square, or the single line along `dir`.
        let row_reach = select(0, reach, square);
        for (var i = -row_reach; i <= row_reach; i++) {
            let o = select(dir * j, vec2<i32>(i, j), square);
            let v = morph_tap(center + o);
            let within = vec4<i32>(max(abs(i), abs(j))) <= abs(radius);
            hi = select(hi, max(hi, v), within);
            lo = select(lo, min(lo, v), within);
        }
    }
    return select(select(start, lo, radius < vec4<i32>(0)), hi, radius > vec4<i32>(0));
}

struct PartsBlurOut {
    @location(0) shadow: vec4<f32>,
    @location(1) rim: vec4<f32>,
}

fn kernel_weight(i: i32, radius: i32, sigma: f32) -> f32 {
    if abs(i) > radius {
        return 0.0;
    }
    if sigma < 0.1 {
        return select(0.0, 1.0, i == 0);
    }
    return exp(-f32(i * i) / (2.0 * sigma * sigma));
}

// a.xy direction, a.z / a.w radius for ① / ②, sigma.x / .y their sigmas,
// sigma.z = 1 for the first (horizontal) pass, which reads the part ID from
// `mask_id` and the depth from `source`; the second pass reads ①'s partial
// result from `source` and ②'s from `mask_id`.
@fragment
fn fs_parts_blur(in: VertexOutput) -> PartsBlurOut {
    let center = vec2<i32>(in.position.xy);
    let dir = vec2<i32>(pass_params.a.xy);
    let rs = min(i32(pass_params.a.z), 64);
    let rr = min(i32(pass_params.a.w), 64);
    let first = pass_params.sigma.z == 1.0;
    let size = vec2<i32>(textureDimensions(source));
    var sum_s = vec4<f32>(0.0);
    var sum_r = vec4<f32>(0.0);
    var w_s = 0.0;
    var w_r = 0.0;
    for (var i = -max(rs, rr); i <= max(rs, rr); i++) {
        let t = clamp(center + dir * i, vec2<i32>(0), size - 1);
        var vs: vec4<f32>;
        var vr: vec4<f32>;
        if first {
            vs = vec4<f32>(id_scaled(unmasked_id(textureLoad(mask_id, t, 0))), textureLoad(source, t, 0).r);
            vr = vs;
        } else {
            vs = textureLoad(source, t, 0);
            vr = textureLoad(mask_id, t, 0);
        }
        let ws = kernel_weight(i, rs, pass_params.sigma.x);
        let wr = kernel_weight(i, rr, pass_params.sigma.y);
        sum_s += vs * ws;
        sum_r += vr * wr;
        w_s += ws;
        w_r += wr;
    }
    var out: PartsBlurOut;
    out.shadow = sum_s / max(w_s, 1e-6);
    out.rim = sum_r / max(w_r, 1e-6);
    return out;
}

// Mx of ④ at full-resolution pixel q (0 outside the image).
fn mx_at(q: vec2<f32>) -> vec3<f32> {
    let size = vec2<f32>(textureDimensions(source));
    if any(q < vec2<f32>(0.0)) || any(q >= size) {
        return vec3<f32>(0.0);
    }
    let t = vec2<i32>(q);
    let k = textureLoad(mask_id, t, 0).a * yugo.ao_blend.y;
    return mix(textureLoad(source, t, 0).rgb, vec3<f32>(0.011), k);
}

// Blender Transform: scale about the image centre, then translate along x.
fn transformed_from(p: vec2<f32>, shift: f32, scale: f32) -> vec2<f32> {
    let centre = vec2<f32>(textureDimensions(source)) * 0.5;
    return centre + (p - vec2<f32>(shift, 0.0) - centre) / scale;
}

@fragment
fn fs_env_prefilter(in: VertexOutput) -> @location(0) vec4<f32> {
    let factor = i32(pass_params.a.z);
    let base = vec2<i32>(in.position.xy) * factor;
    let size = vec2<i32>(textureDimensions(source));
    // At most 4 x 4 samples per texel: a 300 px blur follows, so skipping
    // pixels at 4K changes nothing visible and saves three quarters.
    let stride = max(factor / 4, 1);
    let count = factor / stride;
    var sum = vec3<f32>(0.0);
    for (var y = 0; y < count; y++) {
        for (var x = 0; x < count; x++) {
            let t = min(base + vec2<i32>(x, y) * stride, size - 1);
            let p = vec2<f32>(t) + 0.5;
            let k = textureLoad(mask_id, t, 0).a * yugo.ao_blend.y;
            let mx = mx_at(p);
            let a = mx_at(transformed_from(p, yugo.env.x, yugo.env.y));
            let l1 = mix(mx, max(mx, a), k);
            let b = mx_at(transformed_from(p, yugo.env.z, yugo.env.w));
            sum += mix(l1, max(l1, b), k);
        }
    }
    return vec4<f32>(sum / f32(count * count), 1.0);
}
