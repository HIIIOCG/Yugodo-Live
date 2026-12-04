// Deferred renderer (render/deferred.rs): the shading pass reads the
// half-resolution ray-traced results made after the G-buffer, instead of
// tracing per fragment. Appended to shader.wgsl (MToon and PBR pipelines);
// group 3 bindings 20 and 21 (screen_gi.rs adds them to its layout; 1×1
// stand-ins when the deferred renderer is off, which `deferred_on` sees).
//
//   deferred_sun_tex      r: the props' TLAS visibility of the sun's disc
//                         (accumulated, denoised), g: view depth (m),
//                         b, a: the key lamps' visibility (lamp shadow
//                         slots 0 and 1; -1 where that slot is not traced)
//   deferred_reflect_tex  rgb: traced reflection (display units),
//                         a: hit distance (0 where nothing was traced)

// Disagreement (0..1) within the 4×4 half-resolution neighbourhood above
// which the sun / key lamps are traced at output resolution. The
// environment variable VRM_DEFERRED_EDGE_RAYS=0 raises them past 1 when the
// shaders are built (render.rs): measuring without the edge path.
const DEFERRED_EDGE_SUN: f32 = 0.08;
const DEFERRED_EDGE_LAMP: f32 = 0.25;

@group(3) @binding(20) var deferred_sun_tex: texture_2d<f32>;
@group(3) @binding(21) var deferred_reflect_tex: texture_2d<f32>;

// Pipeline specialisation (render.rs `build_mesh_pipelines`, per pipeline):
// SHADE_OPAQUE: the pipeline draws only opaque and cut-out materials (never
// `alpha_mode` 2); SHADE_DEFERRED: the deferred renderer's shading pass
// (its results bound). The branches a pipeline can never take (blended-only
// sheer and glass paths, the forward fallbacks of the deferred lookups) are
// then compiled out instead of costing every pixel registers.
override SHADE_OPAQUE: bool = false;
override SHADE_DEFERRED: bool = false;

// This draw is alpha-blended (`alpha_mode` 2).
fn draw_blended() -> bool {
    return !SHADE_OPAQUE && draw.alpha_mode == 2u;
}

fn deferred_on() -> bool {
    if SHADE_DEFERRED && SHADE_OPAQUE {
        return true;
    }
    return textureDimensions(deferred_sun_tex).x > 1u && draw.alpha_mode != 2u;
}

// Depth-aware upsample at fragment `pixel` (view depth `z`): the 2×2 half
// texels around it, weighted by how close their depth is; the nearest
// matching texel of the 3×3 around when none matches. Returns rgb/a of `t`
// and (w) whether anything matched.
fn deferred_upsample(t: texture_2d<f32>, pixel: vec2<f32>, z: f32) -> vec4<f32> {
    let size = vec2<i32>(textureDimensions(deferred_sun_tex));
    // Half texel i holds full pixel 2i (centre 2i + 0.5).
    let hp = (pixel - 0.5) * 0.5;
    let base = vec2<i32>(floor(hp));
    let f = hp - floor(hp);
    let tolerance = 0.03 * z + 0.02;
    var sum = vec4<f32>(0.0);
    var weights = 0.0;
    for (var k = 0; k < 4; k++) {
        let off = vec2<i32>(k & 1, k >> 1u);
        let q = clamp(base + off, vec2<i32>(0), size - 1);
        let bilinear = select(1.0 - f.x, f.x, off.x == 1) * select(1.0 - f.y, f.y, off.y == 1);
        let zq = textureLoad(deferred_sun_tex, q, 0).g;
        let w = (bilinear + 1e-3) * max(1.0 - abs(zq - z) / tolerance, 0.0);
        sum += textureLoad(t, q, 0) * w;
        weights += w;
    }
    if weights > 1e-4 {
        return sum / weights;
    }
    var best = vec4<f32>(0.0);
    var nearest = 1e9;
    for (var y = -1; y <= 2; y++) {
        for (var x = -1; x <= 2; x++) {
            let q = clamp(base + vec2<i32>(x, y), vec2<i32>(0), size - 1);
            let d = abs(textureLoad(deferred_sun_tex, q, 0).g - z);
            if d < nearest {
                nearest = d;
                best = textureLoad(t, q, 0);
            }
        }
    }
    return best;
}

// The fragment's 4×4 half-resolution neighbourhood of `deferred_sun_tex`
// (per channel min and max) and its depth-aware upsample, read once and
// shared by the sun and the key lamps (they used to read it each).
var<private> deferred_cached_at: vec2<f32> = vec2<f32>(-1.0);
var<private> deferred_lo: vec4<f32>;
var<private> deferred_hi: vec4<f32>;
var<private> deferred_up: vec4<f32>;

fn deferred_neighbourhood(pixel: vec2<f32>, world: vec3<f32>) {
    if all(pixel == deferred_cached_at) {
        return;
    }
    deferred_cached_at = pixel;
    let size = vec2<i32>(textureDimensions(deferred_sun_tex));
    let base = vec2<i32>(floor((pixel - 0.5) * 0.5));
    var lo = vec4<f32>(1.0);
    var hi = vec4<f32>(0.0);
    for (var k = 0; k < 16; k++) {
        let q = clamp(base + vec2<i32>((k & 3) - 1, (k >> 2u) - 1), vec2<i32>(0), size - 1);
        let t = textureLoad(deferred_sun_tex, q, 0);
        lo = min(lo, t);
        hi = max(hi, t);
    }
    deferred_lo = lo;
    deferred_hi = hi;
    deferred_up = deferred_upsample(deferred_sun_tex, pixel, deferred_view_depth(world));
}

fn deferred_view_depth(world: vec3<f32>) -> f32 {
    // w of the clip position: the view depth (the TAA jitter moves x, y only).
    return (globals.view_proj * vec4<f32>(world, 1.0)).w;
}

// Smallest filter (m) of the characters' shadow map (see deferred_sun).
const CHARACTER_SHADOW_SOFT: f32 = 0.012;

// `sun_visibility` (pbr sun_ray.wgsl) with the scene's rays taken from the
// deferred result; the characters' shadow map as there.
fn deferred_sun(world: vec3<f32>, n: vec3<f32>, pixel: vec2<f32>) -> f32 {
    if !deferred_on() || shadow.rays.x < 0.5 || shadow.params.w < 0.5 {
        return sun_visibility(world, n, pixel);
    }
    let l = normalize(shadow.towards_light.xyz);
    if dot(n, l) < -0.3 {
        return 0.0;
    }
    let grazing = 1.0 + 2.0 * clamp(1.0 - dot(n, l), 0.0, 1.0);
    // The characters' map is fitted around all of them: spread over a room
    // its texels grow to millimetres, and a one-texel filter drew a hair's
    // shadow on a face as stair-stepped blocks. At least CHARACTER_SHADOW_SOFT
    // metres of filter, whatever the fit.
    let soft = max(shadow.params.z, CHARACTER_SHADOW_SOFT / max(shadow.params.y, 1e-5));
    let characters = shadow_map_pcss(shadow_dynamic, shadow_sampler, shadow.dynamic_view_proj, world + n * (shadow.params.y * grazing), soft, shadow.params.y, 0.012, shadow_map_rotation(pixel));
    // A shadow edge inside this pixel's 2×2 half-resolution footprint
    // (lit next to shadowed): trace here at full resolution instead, so
    // window-grid shadows stay crisp (only edge pixels pay for it).
    // Edge class: any disagreement among the 4×4 half-resolution texels
    // around (the 2×2 footprint dilated by one texel): the sun is traced
    // here at output resolution (two rays on the disc's rim, more only
    // inside a penumbra), so window-grid edges and thin casters (rug
    // fringe, chair legs) are as sharp as their physics. Lit and shadowed
    // interiors read the half-resolution result.
    deferred_neighbourhood(pixel, world);
    let lo = deferred_lo.r;
    let hi = deferred_hi.r;
    if hi - lo > DEFERRED_EDGE_SUN {
        // The rays' per-pixel rotation also turns with the TAA jitter (a
        // per-frame value of the jittered camera), so the accumulation
        // averages the penumbra instead of freezing one noisy pattern.
        let turn = fract(globals.view_proj[2][0] * 4096.0 + globals.view_proj[2][1] * 8192.0) * 61.0;
        return sun_visibility(world, n, pixel + vec2<f32>(turn, turn * 0.618));
    }
    let traced = deferred_up.r;
    return min(clamp(traced, 0.0, 1.0), characters);
}

// `lamp_shadow` (shader.wgsl) for the deferred renderer's traced key lamps
// (the brightest shadowed ones, through the props' TLAS and the
// characters' capsules, denoised by penumbra width); other lamps as before.
fn deferred_lamp_shadow(light: Light, world: vec3<f32>, n: vec3<f32>, pixel: vec2<f32>) -> f32 {
    // Shadow slot + 1 in color.a (lamp_fx.rs); the traced ones are 0, 1.
    if !deferred_on() || light.color.a < 0.5 || light.color.a > 2.5 || lamp_shadows.params.x < 0.5 {
        return lamp_shadow(light, world, n, pixel);
    }
    let first = light.color.a < 1.5;
    deferred_neighbourhood(pixel, world);
    let seen = select(deferred_up.a, deferred_up.b, first);
    if seen < -0.5 {
        return lamp_shadow(light, world, n, pixel);
    }
    // A shadow edge inside the pixel's 2×2 half-resolution footprint: traced
    // here at full resolution (contact-hard edges under furniture).
    let lo = select(deferred_lo.a, deferred_lo.b, first);
    let hi = select(deferred_hi.a, deferred_hi.b, first);
    // (The same edge class as the sun, a little looser: lamp penumbrae are
    // wide and need no full-resolution rays.)
    if hi - lo > DEFERRED_EDGE_LAMP {
        let traced = deferred_lamp_trace(select(1u, 0u, first), world, n, pixel);
        if traced >= 0.0 {
            return traced;
        }
    }
    return clamp(seen, 0.0, 1.0);
}
