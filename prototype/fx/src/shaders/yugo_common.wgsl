// Shared by the Yugo passes: the parameter block and small helpers.
// All lengths are output pixels (already scaled by height / 1080); offsets
// are sampling offsets in y-down pixels, so the value at p comes from p + o.

struct YugoParams {
    // W, H, 1/W, 1/H
    size: vec4<f32>,
    // ① strength (0 = off), offset x, offset y, blur
    sep_shadow: vec4<f32>,
    // ② strength (0 = off), offset x, offset y, blur
    sep_rim: vec4<f32>,
    // ③ AO strength, ④ scene blend strength, -, -
    ao_blend: vec4<f32>,
    // ⑤ colour, strength
    tint: vec4<f32>,
    // ⑥ colour, strength; offset x, offset y, blur sigma, erode (negative)
    rim_light: vec4<f32>,
    rim_light_geo: vec4<f32>,
    // ⑦ colour, strength; offset, sigma, dilate
    drop: vec4<f32>,
    drop_geo: vec4<f32>,
    // ⑧
    dark: vec4<f32>,
    dark_geo: vec4<f32>,
    // ⑨
    light: vec4<f32>,
    light_geo: vec4<f32>,
    // ④ copies: shift 1 (px), scale 1, shift 2 (px), scale 2
    env: vec4<f32>,
    // outer alpha (0/1), small-mask factor, large-mask factor, env factor
    flags: vec4<f32>,
    // Scene integration (yugo_style_post.rs `SceneMode`): x on (0/1),
    // y exposure (2^EV) when nothing is metered, z light wrap width (px),
    // w 1 = the exposure is in the grade's state texture.
    work: vec4<f32>,
    // x: share of ⑦ ⑧'s strength in scene integration, y: light wrap gain.
    work2: vec4<f32>,
}

// ---- Scene integration: the working space --------------------------------
// The effects' blends (curves, soft light, screen) are made for values in
// 0..1. The scene's HDR colour is brought there: times the exposure the
// picture is shown with, then values above 0.8 rolled off towards 1. Below
// 0.8 that is the exposed colour itself.
fn work_in(c: vec3<f32>, exposure: f32) -> vec3<f32> {
    let x = max(c, vec3<f32>(0.0)) * exposure;
    return select(x, 0.8 + 0.2 * (1.0 - exp(-(x - 0.8) / 0.2)), x > vec3<f32>(0.8));
}

// What an effect did in the working space (w0 -> w), applied to the HDR
// colour `c`: as a ratio per channel (a highlight ten times over white that
// the effect darkens by a fifth is a fifth darker, still HDR; one it leaves
// alone is the same bits), as a difference where the channel was black.
fn work_out(c: vec3<f32>, w0: vec3<f32>, w: vec3<f32>, exposure: f32) -> vec3<f32> {
    let ratio = c * (w / max(w0, vec3<f32>(1e-4)));
    let added = c + (w - w0) / exposure;
    let changed = select(added, ratio, w0 > vec3<f32>(1e-3));
    return max(select(changed, c, w == w0), vec3<f32>(0.0));
}

fn luma_of(c: vec3<f32>) -> f32 {
    return dot(c, vec3<f32>(0.2126, 0.7152, 0.0722));
}

// The dark tone of the light around a pixel (`ambient`: the blurred
// picture in the working space): its colour at about a third of full, for
// shading towards instead of black.
fn ambient_shade(ambient: vec3<f32>) -> vec3<f32> {
    let hue = clamp(ambient / max(luma_of(ambient), 1e-3), vec3<f32>(0.6), vec3<f32>(1.5));
    return clamp(hue * 0.35, vec3<f32>(0.0), vec3<f32>(0.9));
}

// Generic per-pass block for the block-average and blur passes.
struct BlurParams {
    // direction x, direction y, block factor, mode
    a: vec4<f32>,
    // sigma per channel, in texels of this pass
    sigma: vec4<f32>,
}

// The part ID of a `mask_id` texel. The colour is stored premultiplied by
// the mask (multisample edges; and what is in front of a character without
// being one - glass, a sheer curtain - scales the whole texel by
// 1 - its opacity), so a partly covered part still has its own ID.
fn unmasked_id(v: vec4<f32>) -> vec3<f32> {
    return select(v.rgb / max(v.a, 1e-4), vec3<f32>(0.0), v.a <= 0.0);
}

fn avg3(c: vec3<f32>) -> f32 {
    return (c.r + c.g + c.b) / 3.0;
}

// Blender Color Ramp with two stops (x0, black) -> (x1, grey value v1), clamped.
fn ramp2(x: f32, x0: f32, x1: f32, v1: f32) -> f32 {
    return clamp((x - x0) / (x1 - x0), 0.0, 1.0) * v1;
}

fn inside(uv: vec2<f32>) -> bool {
    return all(uv >= vec2<f32>(0.0)) && all(uv <= vec2<f32>(1.0));
}

// Rough erf (Winitzki), |error| < 4e-4.
fn erf_approx(x: f32) -> f32 {
    let a = 0.147;
    let x2 = x * x;
    let t = 1.0 - exp(-x2 * (1.2732395 + a * x2) / (1.0 + a * x2));
    return sign(x) * sqrt(max(t, 0.0));
}

fn erfinv_approx(y: f32) -> f32 {
    let a = 0.147;
    let ln = log(max(1.0 - y * y, 1e-12));
    let t = 2.0 / (3.14159265 * a) + 0.5 * ln;
    return sign(y) * sqrt(max(sqrt(t * t - ln / a) - t, 0.0));
}

// Turn "blur(mask, sigma)" into "blur(dilate(mask, n), sigma)": for a
// straight edge the blurred profile is Phi(d / sigma), and dilating by n
// moves d by n. Exact for straight edges, close for gently curved ones.
fn dilate_blurred(b: f32, n: f32, sigma: f32) -> f32 {
    if n == 0.0 {
        return b;
    }
    let s = max(sigma, 0.5);
    let p = clamp(b, 1e-5, 1.0 - 1e-5);
    let d = 1.41421356 * erfinv_approx(2.0 * p - 1.0) + n / s;
    let out = 0.5 * (1.0 + erf_approx(d / 1.41421356));
    // Fully empty / fully covered areas stay so.
    return select(out, b, b <= 1e-5 || b >= 1.0 - 1e-5);
}
