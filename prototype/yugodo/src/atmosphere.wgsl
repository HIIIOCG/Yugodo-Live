// Sky, distance haze and light shafts (atmosphere.rs). A fullscreen pass
// after the scene: blended as picture * alpha + rgb, alpha being the haze's
// transmittance and rgb the light scattered towards the camera. Where
// nothing was drawn (reverse-Z depth 0) it can paint the sky instead.
// `depth_map` and `load_depth` are appended by atmosphere.rs (single or
// multisampled depth).

struct Atmosphere {
    inv_view_proj: mat4x4<f32>,
    // xyz camera, w haze density at the ground (1/m).
    eye: vec4<f32>,
    // xyz towards the sun, w light shaft strength.
    sun_dir: vec4<f32>,
    // rgb sun colour, w 1 = paint the sky.
    sun_color: vec4<f32>,
    // width, height, warmth, 1 = the static shadow map is the city's.
    size: vec4<f32>,
    // x haze start (m), y shaft density, z 1 = debug view (red: share of
    // the ray that is sunlit, green: share in shadow; replaces the picture).
    extra: vec4<f32>,
}

// Same layout as pbr's `Shadow` (shadow.rs).
struct Shadow {
    static_view_proj: mat4x4<f32>,
    dynamic_view_proj: mat4x4<f32>,
    params: vec4<f32>,
    towards_light: vec4<f32>,
    rays: vec4<f32>,
}

@group(0) @binding(0) var<uniform> atmos: Atmosphere;
@group(0) @binding(2) var shadow_map: texture_depth_2d;
@group(0) @binding(3) var shadow_sampler: sampler_comparison;
@group(0) @binding(4) var<uniform> shadow: Shadow;

// Height of the haze's exponential falloff, metres.
const HAZE_HEIGHT: f32 = 28.0;
// Henyey-Greenstein asymmetry: light scatters mostly forward.
const PHASE_G: f32 = 0.68;
// The march: steps up to NEAR_END metres (the room), then to the surface.
const NEAR_STEPS: i32 = 16;
const FAR_STEPS: i32 = 12;
const NEAR_END: f32 = 12.0;
// Light shafts: sunlit dust, additive only (light where the sun passes,
// nothing elsewhere, so blacks stay black), per metre at density 1.
const DUST: f32 = 0.04;
// Beyond the room the air holds much less dust (else the whole street
// would glow): this share of DUST past NEAR_END.
const DUST_FAR: f32 = 0.05;
// The most the shafts may add (linear, before exposure).
const SHAFT_MAX: f32 = 0.6;
// How far a sky pixel's ray goes.
const SKY_DISTANCE: f32 = 220.0;

@vertex
fn vs_main(@builtin(vertex_index) vertex: u32) -> @builtin(position) vec4<f32> {
    let uv = vec2<f32>(f32((vertex << 1u) & 2u), f32(vertex & 2u));
    return vec4<f32>(uv * 2.0 - 1.0, 0.0, 1.0);
}

fn unproject(ndc: vec2<f32>, depth: f32) -> vec3<f32> {
    let p = atmos.inv_view_proj * vec4<f32>(ndc, depth, 1.0);
    return p.xyz / p.w;
}

// The sky towards `dir`: zenith blue, a horizon warmed by the low sun,
// a glow and the sun's disc.
fn sky_color(dir: vec3<f32>) -> vec3<f32> {
    let sun = atmos.sun_dir.xyz;
    let warmth = atmos.size.z;
    let h = dir.y;
    let zenith = vec3<f32>(0.14, 0.27, 0.55);
    let towards_sun = max(dot(dir, sun), 0.0);
    // Blue away from the sun, golden under it (never a blue-orange grey).
    let flat_dir = normalize(vec3<f32>(dir.x, 0.0, dir.z) + vec3<f32>(0.0, 1e-4, 0.0));
    let flat_sun = normalize(vec3<f32>(sun.x, 0.0, sun.z) + vec3<f32>(0.0, 1e-4, 0.0));
    let sunward = smoothstep(-0.3, 1.0, dot(flat_dir, flat_sun));
    let cool = vec3<f32>(0.42, 0.58, 0.86);
    let warm = vec3<f32>(0.98, 0.66, 0.38);
    let side = mix(cool, warm, warmth * sunward * sunward);
    var c = mix(side, zenith, pow(clamp(h, 0.0, 1.0), 0.45));
    c += atmos.sun_color.rgb * (0.30 * pow(towards_sun, 8.0) + 0.6 * pow(towards_sun, 120.0));
    c += atmos.sun_color.rgb * smoothstep(0.99985, 0.99993, towards_sun) * 24.0;
    // Below the horizon: a darker haze.
    c = mix(c, side * 0.5, smoothstep(0.0, -0.15, h));
    return c;
}

fn haze_density(y: f32) -> f32 {
    return atmos.eye.w * exp(-max(y, 0.0) / HAZE_HEIGHT);
}

// 1 where the sun reaches `p` (city shadow map), 0 in shadow.
fn sunlit(p: vec3<f32>) -> f32 {
    if atmos.size.w < 0.5 || shadow.params.w < 0.5 {
        return 1.0;
    }
    let clip = shadow.static_view_proj * vec4<f32>(p, 1.0);
    let ndc = clip.xyz / clip.w;
    let uv = vec2<f32>(ndc.x * 0.5 + 0.5, 0.5 - ndc.y * 0.5);
    if any(uv < vec2<f32>(0.0)) || any(uv > vec2<f32>(1.0)) || ndc.z < 0.0 || ndc.z > 1.0 {
        return 1.0;
    }
    return textureSampleCompareLevel(shadow_map, shadow_sampler, uv, ndc.z - 0.0005);
}

@fragment
fn fs_main(@builtin(position) position: vec4<f32>) -> @location(0) vec4<f32> {
    let pixel = vec2<i32>(position.xy);
    let depth = load_depth(pixel);
    let uv = position.xy / atmos.size.xy;
    let ndc = vec2<f32>(uv.x * 2.0 - 1.0, 1.0 - uv.y * 2.0);
    let eye = atmos.eye.xyz;
    let dir = normalize(unproject(ndc, 0.01) - unproject(ndc, 1.0));
    let sky = depth <= 0.0;
    var distance = SKY_DISTANCE;
    if !sky {
        distance = min(length(unproject(ndc, depth) - eye), SKY_DISTANCE);
    }
    let haze_start = atmos.extra.x;
    // Two separate terms:
    // - haze (extinction + the sky's light) only past `haze_start`, tinted
    //   by the sky towards the view (blue away from the sun, golden under
    //   it), so the room and the characters are untouched;
    // - shafts: the sun scattered towards the camera where the air is
    //   sunlit (city shadow map per step), Henyey-Greenstein g = 0.68
    //   (strong towards the sun, faint elsewhere), purely additive.
    let cos_theta = dot(dir, atmos.sun_dir.xyz);
    let g2 = PHASE_G * PHASE_G;
    let phase = (1.0 - g2) / pow(max(1.0 + g2 - 2.0 * PHASE_G * cos_theta, 1e-4), 1.5);
    let ambient = sky_color(normalize(vec3<f32>(dir.x, 0.04, dir.z)));
    let beam = atmos.sun_color.rgb * phase * DUST * atmos.extra.y * atmos.sun_dir.w;
    // Per-pixel jitter (interleaved gradient noise, rotated by step) keeps
    // the steps from banding; many steps keep it fine-grained.
    let jitter = fract(52.9829189 * fract(dot(position.xy, vec2<f32>(0.06711056, 0.00583715))));
    var transmittance = 1.0;
    var haze_light = vec3<f32>(0.0);
    var shafts = vec3<f32>(0.0);
    // Beams only count once the ray has been in shadow (inside the room,
    // between buildings): air that is sunlit all the way from the camera
    // (open street, the space in front of the building) adds nothing, so
    // only shafts bounded by shadow show and the rest stays as it was.
    var shadowed = 0.0;
    var lit_sum = 0.0;
    var dark_sum = 0.0;
    let near_end = min(distance, NEAR_END);
    for (var i = 0; i < NEAR_STEPS + FAR_STEPS; i++) {
        var t0: f32;
        var t1: f32;
        if i < NEAR_STEPS {
            t0 = near_end * f32(i) / f32(NEAR_STEPS);
            t1 = near_end * f32(i + 1) / f32(NEAR_STEPS);
        } else {
            let k = i - NEAR_STEPS;
            t0 = mix(near_end, distance, f32(k) / f32(FAR_STEPS));
            t1 = mix(near_end, distance, f32(k + 1) / f32(FAR_STEPS));
        }
        let dt = t1 - t0;
        if dt <= 0.0 {
            continue;
        }
        let t = mix(t0, t1, jitter);
        let p = eye + dir * t;
        let lit = sunlit(p);
        let falloff = exp(-max(p.y, 0.0) / HAZE_HEIGHT);
        let dust = mix(DUST_FAR, 1.0, 1.0 - smoothstep(NEAR_END * 0.6, NEAR_END, t));
        shadowed = max(shadowed, 1.0 - lit);
        lit_sum += lit * dt;
        dark_sum += (1.0 - lit) * dt;
        shafts += transmittance * beam * (lit * shadowed * falloff * dust * dt);
        let sigma = atmos.eye.w * falloff * smoothstep(haze_start, haze_start * 2.0 + 1.0, t);
        let step_t = exp(-sigma * dt);
        haze_light += transmittance * (1.0 - step_t) * ambient;
        transmittance *= step_t;
    }
    if atmos.extra.z > 0.5 {
        let total = max(lit_sum + dark_sum, 1e-3);
        return vec4<f32>(lit_sum / total, dark_sum / total, 0.0, 0.0);
    }
    let light = haze_light + min(shafts, vec3<f32>(SHAFT_MAX));
    if sky && atmos.sun_color.w > 0.5 {
        // Nothing drawn here: the sky, seen through the haze.
        return vec4<f32>(sky_color(dir) * transmittance + light, 0.0);
    }
    return vec4<f32>(light, transmittance);
}