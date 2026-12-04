// Ray-traced reflections of the feature props (render/rt_props.rs), used by
// `prop_reflection` (reflection_apply.wgsl) in fs_pbr. Appended to the PBR
// prop/character shader on devices with ray query (rt_reflect_stub.wgsl
// otherwise).
//
// One ray per pixel along the mirror direction through the props' TLAS
// (group 2 binding 9, the same one the sun's rays use). The hit is shaded
// cheaply: its colour (one per draw) lit by the sun (one hard shadow ray),
// the lamps (no shadow) and the sky's irradiance, plus its emission. A miss
// sees the sky. Rough surfaces fade to the probe / SSR (no noise: the ray is
// never jittered, the blur comes from the probe's rougher mips).
//
// `rt_info` (binding 30), u32 words:
//   [0] 1 when traced reflections are on, [1] roughest traced surface (f32
//   bits), [2] instance mask of what the sun's rays test, [3] unused;
//   then one block per TLAS instance, starting at its `instance_custom_data`:
//   per geometry 8 words (albedo rgb f32 bits, offset of its triangles'
//   normals from the block start, emission rgb f32 bits, unused), then one
//   octahedral normal (2 × snorm16, prop file space) per triangle.

@group(2) @binding(30) var<storage, read> rt_info: array<u32>;

// Distance to the traced hit of the last `rt_reflection` (1e9 on a miss).
var<private> rt_hit_distance: f32 = 1e9;

fn rt_octahedral(packed: u32) -> vec3<f32> {
    let e = unpack2x16snorm(packed);
    var n = vec3<f32>(e.x, e.y, 1.0 - abs(e.x) - abs(e.y));
    if n.z < 0.0 {
        let s = select(vec2<f32>(-1.0), vec2<f32>(1.0), n.xy >= vec2<f32>(0.0));
        n = vec3<f32>((1.0 - abs(n.yx)) * s, n.z);
    }
    return normalize(n);
}

fn rt_f32x3(at: u32) -> vec3<f32> {
    return vec3<f32>(bitcast<f32>(rt_info[at]), bitcast<f32>(rt_info[at + 1u]), bitcast<f32>(rt_info[at + 2u]));
}

fn rt_blocked(origin: vec3<f32>, dir: vec3<f32>, mask: u32) -> bool {
    return rt_blocked_to(origin, dir, mask, 1000.0);
}

fn rt_blocked_to(origin: vec3<f32>, dir: vec3<f32>, mask: u32, tmax: f32) -> bool {
    var rq: ray_query;
    rayQueryInitialize(&rq, scene_accel, RayDesc(RAY_FLAG_TERMINATE_ON_FIRST_HIT | RAY_FLAG_FORCE_OPAQUE, mask, 0.0, tmax, origin, dir));
    rayQueryProceed(&rq);
    return rayQueryGetCommittedIntersection(&rq).kind != RAY_QUERY_INTERSECTION_NONE;
}

// Angular size (radians) of a pixel's reflection footprint, set by fs_pbr
// from the screen-space derivatives of the reflected direction (curved
// metal: wide, flat mirror: ~0). 0 when not set.
var<private> rt_footprint: f32 = 0.0;

// The emission in what the last `rt_shade_ray` saw (zero on a miss).
var<private> rt_hit_emission: vec3<f32> = vec3<f32>(0.0);

// What one reflection ray sees: rgb in display units, a = hit distance
// (1e9 on a miss, which sees the sky at `sky_lod`).
fn rt_shade_ray(origin: vec3<f32>, dir: vec3<f32>, sky_lod: f32) -> vec4<f32> {
    var rq: ray_query;
    rayQueryInitialize(&rq, scene_accel, RayDesc(RAY_FLAG_FORCE_OPAQUE, 0xFFu, 0.0, 500.0, origin, dir));
    rayQueryProceed(&rq);
    let hit = rayQueryGetCommittedIntersection(&rq);
    rt_hit_emission = vec3<f32>(0.0);
    if hit.kind == RAY_QUERY_INTERSECTION_NONE {
        // Out of the window: the sky.
        let sky = textureSampleLevel(specular_cube, env_sampler, dir, sky_lod).rgb * character.a.w;
        return vec4<f32>(sky * character.a.z, 1e9);
    }
    let block = hit.instance_custom_data;
    let record = block + hit.geometry_index * 8u;
    let words = arrayLength(&rt_info);
    if record + 7u >= words {
        return vec4<f32>(0.0, 0.0, 0.0, hit.t);
    }
    let albedo = rt_f32x3(record);
    let emission = rt_f32x3(record + 4u);
    // Smooth normal: the triangle's vertex normals at the hit (word 7), else
    // its face normal (word 3).
    var local = vec3<f32>(0.0, 1.0, 0.0);
    let smooth_at = block + rt_info[record + 7u] + hit.primitive_index * 3u;
    let face_at = block + rt_info[record + 3u] + hit.primitive_index;
    if rt_info[record + 7u] != 0u && smooth_at + 2u < words {
        let b = hit.barycentrics;
        local = rt_octahedral(rt_info[smooth_at]) * (1.0 - b.x - b.y) + rt_octahedral(rt_info[smooth_at + 1u]) * b.x + rt_octahedral(rt_info[smooth_at + 2u]) * b.y;
    } else if face_at < words {
        local = rt_octahedral(rt_info[face_at]);
    }
    // Normals go through the inverse transpose (row vector × world_to_object).
    var hn = normalize((local * hit.world_to_object).xyz);
    if dot(hn, dir) > 0.0 {
        hn = -hn;
    }
    let p = origin + dir * hit.t;
    var incoming = vec3<f32>(0.0);
    let count = min(lighting.x, arrayLength(&lights));
    for (var i = 0u; i < count; i++) {
        let light = sample_light(lights[i], p);
        let n_dot_l = dot(hn, light.l);
        if n_dot_l <= 0.0 {
            continue;
        }
        if i == 0u && rt_blocked(p + hn * 0.01, light.l, max(rt_info[2], 1u)) {
            continue;
        }
        // Lamps with shadows: their shadow at the hit too, as the deferred
        // renderer's `shade_ray` (deferred.wgsl) does.
        if i > 0u && lights[i].color.a > 0.5 && lights[i].position.w > 0.5 {
            let to = lights[i].position.xyz - p;
            if rt_blocked_to(p + hn * 0.01, normalize(to), max(rt_info[2], 1u), max(length(to) - 0.05, 0.0)) {
                continue;
            }
        }
        incoming += light.radiance * n_dot_l;
    }
    rt_hit_emission = emission;
    // The indirect light there: the baked volume when there is one (what
    // the camera sees on that surface). Lit by the open sky instead, every
    // wall and cabinet inside the room came out a flat light-grey block in
    // the window panes (which take this path: blended, never deferred).
    if gi_volume_on() {
        let bounced = gi_volume_irradiance(p, hn);
        return vec4<f32>(albedo * (incoming / BRDF_PI * character.a.z + bounced) + emission, hit.t);
    }
    let sky = max(sh_eval(env.sh, hn), vec3<f32>(0.0)) * character.a.w;
    let lit = albedo * (incoming + sky) / BRDF_PI;
    return vec4<f32>(lit * character.a.z + emission, hit.t);
}

// rgb: the light reflected towards the surface at `world` along `r`
// (display units, like `prop_reflection`); a: how much of the probe / SSR
// result it replaces (0 when off or too rough). A smooth, small footprint
// takes one ray; a rough or curved one (wider than ~0.25°) four rays in a
// fixed rotated-grid cone around `r` sized by the GGX lobe and the pixel's
// footprint: the glossy blur and the anti-aliasing come out the same every
// frame (no noise, no dots, nothing to accumulate).
fn rt_reflection(world: vec3<f32>, n: vec3<f32>, r: vec3<f32>, roughness: f32) -> vec4<f32> {
    rt_hit_distance = 1e9;
    if arrayLength(&rt_info) < 4u || rt_info[0] == 0u {
        return vec4<f32>(0.0);
    }
    let roughest = bitcast<f32>(rt_info[1]);
    let weight = 1.0 - smoothstep(roughest * 0.6, roughest, roughness);
    if weight <= 0.0 || dot(r, n) <= 0.0 {
        return vec4<f32>(0.0);
    }
    let origin = world + n * 0.01;
    let sky_lod = roughness * (env.params.x - 1.0);
    let alpha = roughness * roughness;
    // GGX: the reflected lobe is about 2 alpha wide.
    let spread = max(alpha * 2.0, rt_footprint * 0.5);
    if spread < 0.004 {
        let one = rt_shade_ray(origin, r, sky_lod);
        rt_hit_distance = one.a;
        return vec4<f32>(one.rgb, weight);
    }
    // A wide lobe (roughness 0.2 and up): the normal map's fine relief is
    // what the roughness already stands for; following it pixel by pixel
    // would throw the four taps about (dots). The cone's axis turns to the
    // mirror direction of the smooth surface `n`.
    let wide = smoothstep(0.02, 0.08, alpha * 2.0);
    let axis = normalize(mix(r, reflect(normalize(world - globals.eye.xyz), n), wide));
    let up = select(vec3<f32>(0.0, 1.0, 0.0), vec3<f32>(1.0, 0.0, 0.0), abs(axis.y) > 0.9);
    let t = normalize(cross(up, axis));
    let b = cross(axis, t);
    // Rotated grid (26.6°): four taps that never line up with edges.
    var taps = array<vec2<f32>, 4>(vec2<f32>(-0.25, -0.75), vec2<f32>(0.75, -0.25), vec2<f32>(0.25, 0.75), vec2<f32>(-0.75, 0.25));
    // Four taps cannot average a small bright thing (a neon tube, an LED)
    // inside a wide lobe: where one happens to hit it the pixel would be a
    // bright dot, or a thin bright copy of the tube. The wider the lobe,
    // the less a tap may carry: the emission of what it hit at most 0.5,
    // all of it at most 2 (1 = a white surface under the main light). The
    // sky through a window (a miss) is large and stays whole.
    let narrow = 1.0 / max(smoothstep(0.02, 0.12, spread), 0.02);
    let cap = 2.0 * narrow;
    let emission_cap = 0.5 * narrow;
    var sum = vec3<f32>(0.0);
    var nearest = 1e9;
    for (var i = 0; i < 4; i++) {
        var d = normalize(axis + (t * taps[i].x + b * taps[i].y) * spread);
        if dot(d, n) <= 0.0 {
            d = axis;
        }
        let seen = rt_shade_ray(origin, d, sky_lod);
        let weights = vec3<f32>(0.2126, 0.7152, 0.0722);
        let glow = rt_hit_emission;
        let dimmed = seen.rgb - glow * (1.0 - min(1.0, emission_cap / max(dot(glow, weights), 1e-4)));
        sum += dimmed * select(1.0, min(1.0, cap / max(dot(dimmed, weights), 1e-4)), seen.a < 1e8);
        nearest = min(nearest, seen.a);
    }
    rt_hit_distance = nearest;
    return vec4<f32>(sum * 0.25, weight);
}
