// Reflections of PBR props (see reflection.rs), used by fs_pbr
// (character_pbr.wgsl): the room's reflection probe, box-projected onto the
// room, with the sky where the probe saw nothing; and screen-space
// reflections traced through the previous frame's half-resolution depth
// (`screen_gi_depth`) and colour pyramid. Everything here is already in
// display units (the probe and the colour are pictures of the scene).

struct ReflectionProbe {
    // xyz: room box (world), w unused.
    box_min: vec4<f32>,
    box_max: vec4<f32>,
    // xyz: where the probe was captured; w: 1 when it can be used.
    centre: vec4<f32>,
    // x: strength (quality card), y: last mip, z: 1 when reflections are on.
    params: vec4<f32>,
};

// (Group 2 bindings 9-12 belong to ray query and the lamps' shadows.)
@group(2) @binding(20) var reflection_cube: texture_cube<f32>;
@group(2) @binding(21) var<uniform> reflection_probe: ReflectionProbe;
// Previous frame's HDR picture, half resolution, with mips.
@group(3) @binding(3) var ssr_color: texture_2d<f32>;
@group(3) @binding(4) var ssr_sampler: sampler;

// Preset of a prop's material (texgen.rs): 0 none, 1 clear coat (glazed
// ceramic, lacquer), 2 clear glass, 3 mirror.
const REFLECT_CLEARCOAT: u32 = 1u;
const REFLECT_GLASS: u32 = 2u;
const REFLECT_MIRROR: u32 = 3u;
// 4: sheer curtain cloth (`material: "sheer"`): light passes and scatters
// (character_pbr.wgsl; its base colour alpha is 1 - transmission).
const REFLECT_SHEER: u32 = 4u;
// Of the light on a sheer of transmission T: 0.8 (1 - T) is scattered back
// (its lit side), 0.3 T comes out of the far side in every direction (the
// glow of a backlit curtain), each times the cloth's colour; T itself goes
// on into the room, spread a little (the soft patch: sun_ray.wgsl
// `sheer_wash`). The same shares as bake.wgsl.
const SHEER_BACK: f32 = 0.8;
const SHEER_GLOW: f32 = 0.3;
// Share of T that is seen straight through the weave, looking square on.
const SHEER_SEE: f32 = 0.6;

// Above this roughness screen-space reflections fade out (the probe stays).
const SSR_MAX_ROUGHNESS: f32 = 0.55;
const SSR_STEPS: i32 = 64;

fn reflections_on() -> bool {
    return reflection_probe.params.z > 0.5;
}

// Direction to look up in the probe for a reflection ray from `world`: the
// ray is cut off at the room's walls (box projection), seen from the probe.
fn probe_direction(world: vec3<f32>, r: vec3<f32>) -> vec3<f32> {
    let lo = reflection_probe.box_min.xyz;
    let hi = reflection_probe.box_max.xyz;
    if any(world < lo) || any(world > hi) {
        return r;
    }
    let safe = select(r, vec3<f32>(1e-5), abs(r) < vec3<f32>(1e-5));
    let first = (hi - world) / safe;
    let second = (lo - world) / safe;
    let far = max(first, second);
    let distance = min(min(far.x, far.y), far.z);
    return normalize(world + r * distance - reflection_probe.centre.xyz);
}

// The probe's light along `r` at `roughness`, `sky` where it saw nothing.
fn probe_reflection(world: vec3<f32>, r: vec3<f32>, roughness: f32, sky: vec3<f32>) -> vec3<f32> {
    if reflection_probe.centre.w < 0.5 {
        return sky;
    }
    let d = probe_direction(world, r);
    let s = textureSampleLevel(reflection_cube, env_sampler, d, roughness * reflection_probe.params.y);
    return s.rgb + sky * (1.0 - clamp(s.a, 0.0, 1.0));
}

// Distance along the ray to what the last `ssr_trace` found (1e9: nothing).
var<private> ssr_hit_distance: f32 = 1e9;
// Farthest the screen-space trace looks (under traced reflections: only
// up to what the ray hit, it can only add what is nearer).
var<private> ssr_max_len: f32 = 1e9;

fn ssr_noise(pixel: vec2<f32>) -> f32 {
    return fract(52.9829189 * fract(dot(pixel, vec2<f32>(0.06711056, 0.00583715))));
}

// rgb: what the ray from `world` along `r` hits on the previous frame's
// picture; a: how much to trust it (0: use the probe).
fn ssr_trace(world: vec3<f32>, r: vec3<f32>, roughness: f32, pixel: vec2<f32>) -> vec4<f32> {
    let none = vec4<f32>(0.0);
    ssr_hit_distance = 1e9;
    if screen_gi.ssr.x <= 0.0 || screen_gi.params.w < 0.5 || roughness > SSR_MAX_ROUGHNESS {
        return none;
    }
    let view_start = (screen_gi.view * vec4<f32>(world, 1.0)).xyz;
    let view_dir = (screen_gi.view * vec4<f32>(r, 0.0)).xyz;
    // In front of the camera all the way (view space looks down -z).
    var len = min(screen_gi.ssr.y, ssr_max_len);
    let near = 0.06;
    if view_start.z > -near {
        return none;
    }
    if view_dir.z > 1e-4 {
        len = min(len, (-near - view_start.z) / view_dir.z);
    }
    if len < 0.02 {
        return none;
    }
    let c0 = screen_gi.view_proj * vec4<f32>(world, 1.0);
    let c1 = screen_gi.view_proj * vec4<f32>(world + r * len, 1.0);
    let k0 = 1.0 / c0.w;
    let k1 = 1.0 / c1.w;
    let n0 = c0.xy * k0;
    let n1 = c1.xy * k1;
    let s0 = vec2<f32>(n0.x * 0.5 + 0.5, 0.5 - n0.y * 0.5);
    let s1 = vec2<f32>(n1.x * 0.5 + 0.5, 0.5 - n1.y * 0.5);
    let half = screen_gi.size.zw;
    let last = vec2<i32>(half) - 1;
    let pixels = max(abs(s1.x - s0.x) * half.x, abs(s1.y - s0.y) * half.y);
    // At most one step per half-resolution pixel.
    let steps = clamp(i32(ceil(pixels)), 1, SSR_STEPS);
    // Steady steps (the per-pixel jitter showed as a dot pattern on curved
    // metal; the binary refinement below hides the step size instead).
    let jitter = 0.5;
    var previous = 0.0;
    var hit = -1.0;
    // The ray's depth at the last step: a step that crossed a surface counts
    // however far it went past it (thin parts at grazing steps are not
    // skipped), instead of relying on per-pixel jitter.
    var ray_before = 1.0 / k0;
    for (var i = 1; i <= steps; i++) {
        let t = (f32(i) - jitter) / f32(steps);
        let uv = mix(s0, s1, t);
        if uv.x < 0.0 || uv.y < 0.0 || uv.x > 1.0 || uv.y > 1.0 {
            break;
        }
        let depth = 1.0 / mix(k0, k1, t);
        let q = clamp(vec2<i32>(uv * half), vec2<i32>(0), last);
        let scene = textureLoad(screen_gi_depth, q, 0).r;
        let thickness = max(0.06 + 0.04 * scene, (depth - ray_before) * 1.5);
        ray_before = depth;
        if scene > 0.0 && depth > scene + 0.005 && depth - scene < thickness {
            // Refine between the last step in front and this one.
            var a = previous;
            var b = t;
            for (var j = 0; j < 4; j++) {
                let m = 0.5 * (a + b);
                let um = mix(s0, s1, m);
                let dm = 1.0 / mix(k0, k1, m);
                let qm = clamp(vec2<i32>(um * half), vec2<i32>(0), last);
                let zm = textureLoad(screen_gi_depth, qm, 0).r;
                if zm > 0.0 && dm > zm {
                    b = m;
                } else {
                    a = m;
                }
            }
            hit = b;
            break;
        }
        previous = t;
    }
    // Hits within a few centimetres are the surface itself seen in the
    // half-resolution depth (dark 2x2 blocks on curved metal), not a
    // reflection.
    if hit < 0.0 || hit * len < 0.04 + 0.01 * view_start.z * -1.0 {
        return none;
    }
    ssr_hit_distance = hit * len;
    let uv = mix(s0, s1, hit);
    let edge = min(min(uv.x, 1.0 - uv.x), min(uv.y, 1.0 - uv.y));
    var trust = smoothstep(0.0, 0.08, edge);
    trust *= 1.0 - smoothstep(SSR_MAX_ROUGHNESS * 0.5, SSR_MAX_ROUGHNESS, roughness);
    trust *= 1.0 - smoothstep(0.75, 1.0, hit * len / max(screen_gi.ssr.y, 1e-3));
    // Rays towards the camera see the backs of things the picture lacks.
    trust *= 1.0 - smoothstep(0.4, 0.9, normalize(view_dir).z);
    let lod = clamp(roughness / SSR_MAX_ROUGHNESS, 0.0, 1.0) * screen_gi.ssr.z;
    let color = textureSampleLevel(ssr_color, ssr_sampler, uv, lod).rgb;
    return vec4<f32>(color, clamp(trust, 0.0, 1.0));
}

// The reflected light of a prop surface: probe (or `sky`) and, where the
// trace finds something, the previous frame's picture. `visibility` (screen-
// space occlusion) only darkens the probe part.
fn prop_reflection(world: vec3<f32>, n: vec3<f32>, r: vec3<f32>, roughness: f32, sky: vec3<f32>, visibility: f32, pixel: vec2<f32>) -> vec3<f32> {
    let probe = probe_reflection(world, r, roughness, sky) * visibility;
    // Ray-traced reflection of the props (rt_reflect.wgsl, render/rt_props.rs)
    // where it is on: it replaces the probe; the screen-space trace keeps
    // only what it found nearer than the traced hit (the characters, which
    // are not in the props' acceleration structure).
    // (Deferred renderer: read from its half-resolution result.)
    let rt = deferred_rt_reflection(world, n, r, roughness, pixel);
    ssr_max_len = select(1e9, rt_hit_distance + 0.05, rt.a > 0.0);
    // Under traced reflections the screen-space trace is only used on
    // mirror-like surfaces (see below): skip it elsewhere (cheaper).
    var traced = vec4<f32>(0.0);
    if rt.a <= 0.0 || roughness < 0.06 {
        traced = ssr_trace(world + n * 0.01, r, roughness, pixel);
    }
    if rt.a > 0.0 {
        // Only on mirror-like surfaces (mirrors, glass, chrome), where the
        // characters' reflection matters most: elsewhere the half-resolution
        // trace's false hits behind thin parts showed as dark blocks.
        let mirror_like = roughness < 0.06;
        let nearer = select(0.0, traced.a, mirror_like && ssr_hit_distance > 0.15 && ssr_hit_distance < rt_hit_distance - 0.05);
        return mix(mix(probe, rt.rgb, rt.a), traced.rgb, nearer);
    }
    return mix(probe, traced.rgb, traced.a);
}
