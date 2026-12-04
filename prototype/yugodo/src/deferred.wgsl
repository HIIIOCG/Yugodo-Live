// Deferred renderer, ray-traced passes (render/deferred.rs). Run after the
// G-buffer and before the shading pass, at half resolution (half texel i
// stands for full pixel 2i). Prepended: pbr::SHADING_WGSL (Light,
// sample_light, Env, sh_eval, BRDF_PI).
//
//   cs_trace     sun: one or more rays per texel towards a point on the
//                sun's disc (a new point every frame); reflections: one
//                GGX-sampled ray (mirror direction on smooth surfaces) whose
//                hit is shaded from the hit table (rt_props.rs)
//   cs_temporal  each result blended with its own history found through the
//                G-buffer's motion vectors (depth-checked: what was hidden
//                last frame starts over), history clamped to the
//                neighbourhood (no trails), sun moments for the variance
//   cs_atrous    edge-stopping à-trous (5×5 B3 kernel, steps 1-2-4):
//                depth, normal and (sun) variance-guided luminance weights
//                (SVGF-lite); reflections blurred only as far as their
//                roughness allows

struct Frame {
    // This frame's camera as rasterised (with the TAA jitter).
    inv_view_proj: mat4x4<f32>,
    // x, y, z: camera position; w: near plane (m; reverse-Z, infinite far).
    eye: vec4<f32>,
    // xyz towards the sun, w tan(sun disc radius).
    sun: vec4<f32>,
    // full width, full height, half width, half height
    size: vec4<f32>,
    // x frame index, y sun traced (1/0), z reflections traced (1/0),
    // w sun rays per texel
    a: vec4<f32>,
    // x pre-exposure, y roughest traced reflection, z sun instance mask,
    // w sky mip count
    b: vec4<f32>,
    // x à-trous step (texels; 0 = copy), y last step (1/0), z history
    // usable (1/0), w half-resolution texels per metre at 1 m depth
    c: vec4<f32>,
    // The (up to) two brightest shadowed lamps: xyz position, w emitter
    // radius (m; 0 = no lamp).
    lamps: array<vec4<f32>, 2>,
    // x, y the lamps' ranges (m), z lamp count, w character capsule count.
    lamp_range: vec4<f32>,
    // Characters and the cat (not in the TLAS) as capsules along their
    // bones for the lamps' rays (screen_gi.rs `contact_capsules`): one end
    // and the radius, the other end.
    caps_a: array<vec4<f32>, 48>,
    caps_b: array<vec4<f32>, 48>,
    // Last frame's camera without jitter (reflections' virtual motion).
    prev_view_proj: mat4x4<f32>,
    // x: 1 when the baked GI volume lights the hits, y: roughness where
    // the traced reflection starts fading to the probe, z: 1 when nothing
    // the rays test changed since last frame (the props' TLAS, the lamps,
    // the sun): converged still texels skip their rays (static cache);
    // w: 1 when the character capsules the lamps' rays test held too (the
    // cache then keeps the lamps as well, else only the lamps are traced).
    e: vec4<f32>,
};

@group(0) @binding(0) var<uniform> frame: Frame;
@group(0) @binding(1) var depth_full: texture_depth_2d;
@group(0) @binding(2) var gnormal: texture_2d<f32>;
@group(0) @binding(3) var gmotion: texture_2d<f32>;
@group(0) @binding(4) var galbedo: texture_2d<f32>;

@group(1) @binding(0) var scene_accel: acceleration_structure;
@group(1) @binding(1) var<storage, read> rt_info: array<u32>;
@group(1) @binding(2) var<storage, read> lights: array<Light>;
@group(1) @binding(3) var<uniform> lighting: vec4<u32>;
@group(1) @binding(4) var<uniform> env: Env;
@group(1) @binding(5) var specular_cube: texture_cube<f32>;
@group(1) @binding(6) var env_sampler: sampler;
// The baked irradiance volume (gi_volume.rs; its lookup is appended from
// screen_gi_apply.wgsl), for the light already on reflection hits.
@group(1) @binding(7) var<storage, read> gi_volume: array<vec4<u32>>;
@group(1) @binding(10) var gi_volume_sh: texture_3d<f32>;
@group(1) @binding(11) var gi_volume_vis: texture_2d<f32>;
@group(1) @binding(12) var gi_volume_sampler: sampler;
// The room's reflection probe (reflection.rs), for the reflection resolve.
struct ReflectionProbe {
    box_min: vec4<f32>,
    box_max: vec4<f32>,
    centre: vec4<f32>,
    params: vec4<f32>,
};
@group(1) @binding(8) var reflection_cube: texture_cube<f32>;
@group(1) @binding(9) var<uniform> reflection_probe: ReflectionProbe;

// As `probe_direction` in reflection_apply.wgsl (box projection).
fn probe_direction(world: vec3<f32>, r: vec3<f32>) -> vec3<f32> {
    let lo = reflection_probe.box_min.xyz;
    let hi = reflection_probe.box_max.xyz;
    if any(world < lo) || any(world > hi) {
        return r;
    }
    let safe = select(r, vec3<f32>(1e-5), abs(r) < vec3<f32>(1e-5));
    let far = max((hi - world) / safe, (lo - world) / safe);
    let distance = min(min(far.x, far.y), far.z);
    return normalize(world + r * distance - reflection_probe.centre.xyz);
}

// As `probe_reflection` there: the probe along `r` at `roughness`, the
// sky (prefiltered environment, display units) where it saw nothing.
fn probe_light(world: vec3<f32>, r: vec3<f32>, roughness: f32) -> vec3<f32> {
    let sky = textureSampleLevel(specular_cube, env_sampler, r, roughness * (env.params.x - 1.0)).rgb * frame.b.x;
    if reflection_probe.centre.w < 0.5 {
        return sky;
    }
    let s = textureSampleLevel(reflection_cube, env_sampler, probe_direction(world, r), roughness * reflection_probe.params.y);
    return s.rgb + sky * (1.0 - clamp(s.a, 0.0, 1.0));
}

fn resolve_luma(c: vec3<f32>) -> f32 {
    return dot(c, vec3<f32>(0.2126, 0.7152, 0.0722));
}

// What the volume lookup reads of the mesh shaders' globals (the eye).
struct DeferredGlobals {
    eye: vec4<f32>,
};
var<private> globals: DeferredGlobals;

const TAU: f32 = 6.28318530718;

fn hash(v: u32) -> u32 {
    var x = v;
    x ^= x >> 16u;
    x *= 0x7feb352du;
    x ^= x >> 15u;
    x *= 0x846ca68bu;
    x ^= x >> 16u;
    return x;
}

fn unit(v: u32) -> f32 {
    return f32(v >> 8u) / 16777216.0;
}

fn octahedral(e: vec2<f32>) -> vec3<f32> {
    var n = vec3<f32>(e.x, e.y, 1.0 - abs(e.x) - abs(e.y));
    if n.z < 0.0 {
        let s = select(vec2<f32>(-1.0), vec2<f32>(1.0), n.xy >= vec2<f32>(0.0));
        n = vec3<f32>((1.0 - abs(n.yx)) * s, n.z);
    }
    return normalize(n);
}

fn f32x3(at: u32) -> vec3<f32> {
    return vec3<f32>(bitcast<f32>(rt_info[at]), bitcast<f32>(rt_info[at + 1u]), bitcast<f32>(rt_info[at + 2u]));
}

// Full pixel of half texel `p`.
fn full_of(p: vec2<i32>) -> vec2<i32> {
    return min(p * 2, vec2<i32>(frame.size.xy) - 1);
}

fn view_depth(d: f32) -> f32 {
    // Reverse-Z with an infinite far plane: d = near / z.
    return frame.eye.w / max(d, 1e-9);
}

fn world_at(pixel: vec2<i32>, d: f32) -> vec3<f32> {
    let uv = (vec2<f32>(pixel) + 0.5) / frame.size.xy;
    let ndc = vec2<f32>(uv.x * 2.0 - 1.0, 1.0 - uv.y * 2.0);
    let h = frame.inv_view_proj * vec4<f32>(ndc, d, 1.0);
    return h.xyz / h.w;
}

fn occluded(origin: vec3<f32>, dir: vec3<f32>, mask: u32) -> bool {
    return blocker(origin, dir, mask) > 0.0;
}

// Distance to the NEAREST blocker along the ray (closest hit: the
// penumbra width depends on it), 0 when free.
fn blocker(origin: vec3<f32>, dir: vec3<f32>, mask: u32) -> f32 {
    var rq: ray_query;
    rayQueryInitialize(&rq, scene_accel, RayDesc(RAY_FLAG_FORCE_OPAQUE, mask, 0.0, 10000.0, origin, dir));
    rayQueryProceed(&rq);
    let hit = rayQueryGetCommittedIntersection(&rq);
    return select(0.0, max(hit.t, 1e-4), hit.kind != RAY_QUERY_INTERSECTION_NONE);
}

fn blocker_to(origin: vec3<f32>, dir: vec3<f32>, mask: u32, tmax: f32) -> f32 {
    var rq: ray_query;
    rayQueryInitialize(&rq, scene_accel, RayDesc(RAY_FLAG_TERMINATE_ON_FIRST_HIT | RAY_FLAG_FORCE_OPAQUE, mask, 0.0, tmax, origin, dir));
    rayQueryProceed(&rq);
    let hit = rayQueryGetCommittedIntersection(&rq);
    return select(0.0, max(hit.t, 1e-4), hit.kind != RAY_QUERY_INTERSECTION_NONE);
}

// ---- Sheer cloth (`material: "sheer"`, rt_props.rs MASK_SHEER) ----------
// Its own instance mask (hit table word 3; 0: no sheer among the props).
// Direct rays count it as a caster; `sheer_through` gives the light back,
// weaker and spread: the same model as pbr sun_ray.wgsl `sheer_wash`.

// Tangent of the angle a sheer spreads the light (rt_props.rs SHEER_SPREAD).
const SHEER_SPREAD: f32 = 0.12;

fn sheer_mask() -> u32 {
    if arrayLength(&rt_info) < 4u {
        return 0u;
    }
    return rt_info[3] & 0xFFu;
}

// Nearest sheer along the ray up to `tmax`: (distance, what passes); 0, 0
// when none. The transmission is in bits 24-30 of the geometry's word 7.
fn sheer_hit(origin: vec3<f32>, dir: vec3<f32>, mask: u32, tmax: f32) -> vec2<f32> {
    var rq: ray_query;
    rayQueryInitialize(&rq, scene_accel, RayDesc(RAY_FLAG_FORCE_OPAQUE, mask, 0.0, tmax, origin, dir));
    rayQueryProceed(&rq);
    let hit = rayQueryGetCommittedIntersection(&rq);
    if hit.kind == RAY_QUERY_INTERSECTION_NONE {
        return vec2<f32>(0.0);
    }
    let at = hit.instance_custom_data + hit.geometry_index * 8u + 7u;
    var passes = 0.5;
    if at < arrayLength(&rt_info) {
        passes = f32((rt_info[at] >> 24u) & 127u) / 127.0;
    }
    return vec2<f32>(max(hit.t, 1e-4), passes);
}

// The sun `l` through the sheer along `dir` (a direction inside the
// cloth's spread around `l`): x what arrives (0 without a sheer that way,
// or when the way to it or its far side is shadowed; a second layer takes
// its share again), y the distance that sets the soft edge's width (0
// without a sheer), as a blocker distance the sun's own disc would need
// for a penumbra that wide.
fn sheer_through(origin: vec3<f32>, dir: vec3<f32>, l: vec3<f32>, casters: u32, sheers: u32) -> vec2<f32> {
    let s = sheer_hit(origin, dir, sheers, 200.0);
    if s.x <= 0.0 {
        return vec2<f32>(0.0);
    }
    let widen = SHEER_SPREAD / max(frame.sun.w, 1e-4);
    let before = blocker_to(origin, dir, casters, s.x);
    if before > 0.0 {
        return vec2<f32>(0.0, before * widen);
    }
    let beyond = origin + dir * (s.x + 0.03);
    if blocker_to(beyond, l, casters, 10000.0) > 0.0 {
        return vec2<f32>(0.0, s.x * widen);
    }
    let second = sheer_hit(beyond, l, sheers, 200.0);
    return vec2<f32>(s.y * select(1.0, second.y, second.x > 0.0), s.x * widen);
}

fn rt_octahedral(packed: u32) -> vec3<f32> {
    return octahedral(unpack2x16snorm(packed));
}

// What one reflection ray sees (as rt_shade_ray in rt_reflect.wgsl, the
// props' values: ambient 1, pre-exposure `frame.b.x`): rgb display units,
// a hit distance (1e9 on a miss).
fn shade_ray(origin: vec3<f32>, dir: vec3<f32>, sky_lod: f32) -> vec4<f32> {
    let pre = frame.b.x;
    var rq: ray_query;
    rayQueryInitialize(&rq, scene_accel, RayDesc(RAY_FLAG_FORCE_OPAQUE, 0xFFu, 0.0, 500.0, origin, dir));
    rayQueryProceed(&rq);
    let hit = rayQueryGetCommittedIntersection(&rq);
    if hit.kind == RAY_QUERY_INTERSECTION_NONE {
        let sky = textureSampleLevel(specular_cube, env_sampler, dir, sky_lod).rgb;
        return vec4<f32>(sky * pre, 1e9);
    }
    let block = hit.instance_custom_data;
    let record = block + hit.geometry_index * 8u;
    let words = arrayLength(&rt_info);
    if record + 7u >= words {
        return vec4<f32>(0.0, 0.0, 0.0, hit.t);
    }
    let albedo = f32x3(record);
    let emission = f32x3(record + 4u);
    var local = vec3<f32>(0.0, 1.0, 0.0);
    let smooth_at = block + rt_info[record + 7u] + hit.primitive_index * 3u;
    let face_at = block + rt_info[record + 3u] + hit.primitive_index;
    if rt_info[record + 7u] != 0u && smooth_at + 2u < words {
        let b = hit.barycentrics;
        local = rt_octahedral(rt_info[smooth_at]) * (1.0 - b.x - b.y) + rt_octahedral(rt_info[smooth_at + 1u]) * b.x + rt_octahedral(rt_info[smooth_at + 2u]) * b.y;
    } else if face_at < words {
        local = rt_octahedral(rt_info[face_at]);
    }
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
        if i == 0u && occluded(p + hn * 0.01, light.l, max(rt_info[2], 1u)) {
            continue;
        }
        // Lamps with shadows: their shadow at the hit too (what the camera
        // would see there).
        if i > 0u && lights[i].color.a > 0.5 && lights[i].position.w > 0.5 {
            let to = lights[i].position.xyz - p;
            if blocker_to(p + hn * 0.01, normalize(to), max(rt_info[2], 1u), max(length(to) - 0.05, 0.0)) > 0.0 {
                continue;
            }
        }
        incoming += light.radiance * n_dot_l;
    }
    // The indirect light there: the baked volume when there is one (the
    // same light the camera sees on that surface), else the open sky.
    if frame.e.x > 0.5 {
        let bounced = gi_volume_irradiance(p, hn);
        return vec4<f32>(albedo * (incoming / BRDF_PI * pre + bounced) + emission, hit.t);
    }
    let sky = max(sh_eval(env.sh, hn), vec3<f32>(0.0));
    let lit = albedo * (incoming + sky) / BRDF_PI;
    return vec4<f32>(lit * pre + emission, hit.t);
}

// Distance along the segment origin + dir × [0, tmax] to the first
// character capsule it passes through (0: none). Capsules the origin is
// inside (the character's own surface) are skipped.
fn capsule_blocker(origin: vec3<f32>, dir: vec3<f32>, tmax: f32) -> f32 {
    let count = u32(frame.lamp_range.w);
    var nearest = 0.0;
    for (var i = 0u; i < min(count, 48u); i++) {
        let r = frame.caps_a[i].w;
        let pa = frame.caps_a[i].xyz;
        let pb = frame.caps_b[i].xyz;
        let d2 = pb - pa;
        let e = max(dot(d2, d2), 1e-8);
        // The origin's own distance to the axis.
        let own = clamp(dot(origin - pa, d2) / e, 0.0, 1.0);
        if distance(origin, pa + d2 * own) < r * 1.2 {
            continue;
        }
        // Closest points of the two segments.
        let d1 = dir * tmax;
        let rr = origin - pa;
        let a = max(dot(d1, d1), 1e-8);
        let f = dot(d2, rr);
        let cc = dot(d1, rr);
        let b = dot(d1, d2);
        let denom = a * e - b * b;
        var s = 0.0;
        if denom > 1e-8 {
            s = clamp((b * f - cc * e) / denom, 0.0, 1.0);
        }
        var t = (b * s + f) / e;
        if t < 0.0 {
            t = 0.0;
            s = clamp(-cc / a, 0.0, 1.0);
        } else if t > 1.0 {
            t = 1.0;
            s = clamp((b - cc) / a, 0.0, 1.0);
        }
        if distance(origin + d1 * s, pa + d2 * t) < r {
            let hit = max(s * tmax, 1e-3);
            nearest = select(hit, min(nearest, hit), nearest > 0.0);
        }
    }
    return nearest;
}

// ---- cs_trace ----------------------------------------------------------

@group(2) @binding(0) var raw_sun_out: texture_storage_2d<rgba16float, write>;
@group(2) @binding(1) var raw_reflect_out: texture_storage_2d<rgba16float, write>;
// The lamps: visibility of lamp 0, lamp 1, blocker distance 0, 1.
@group(2) @binding(13) var raw_lamp_out: texture_storage_2d<rgba16float, write>;
// Last frame's histories, for the static cache.
@group(2) @binding(20) var cache_sun: texture_2d<f32>;
@group(2) @binding(21) var cache_reflect: texture_2d<f32>;
@group(2) @binding(22) var cache_lamp: texture_2d<f32>;

@compute @workgroup_size(8, 8)
fn cs_trace(@builtin(global_invocation_id) id: vec3<u32>) {
    let hsize = vec2<i32>(frame.size.zw);
    let p = vec2<i32>(id.xy);
    if p.x >= hsize.x || p.y >= hsize.y {
        return;
    }
    globals.eye = frame.eye;
    let fp = full_of(p);
    let d = textureLoad(depth_full, fp, 0);
    if d <= 0.0 {
        textureStore(raw_sun_out, p, vec4<f32>(1.0, 0.0, 0.0, 0.0));
        textureStore(raw_reflect_out, p, vec4<f32>(0.0));
        textureStore(raw_lamp_out, p, vec4<f32>(1.0, 1.0, 0.0, 0.0));
        return;
    }
    let z = view_depth(d);
    // Static cache: a texel that has not moved, with a long converged
    // history, while nothing the rays test changed: last frame's results
    // stand in for this frame's rays (the temporal pass then keeps them).
    // Props that move (cloth, a turned chair) change the scene key (rt
    // props' content, not only its bind group), so they never leave old rays
    // frozen here. Characters are not in the TLAS, but the lamps' rays test
    // their capsules: the lamps are kept only while those hold (e.w), else
    // traced below while the sun and reflections stay cached.
    var cached = false;
    if frame.e.z > 0.5 && frame.c.z > 0.5 && length(textureLoad(gmotion, fp, 0).xy * frame.size.xy) < 0.02 {
        let h = textureLoad(cache_sun, p, 0);
        if h.a >= 48.0 && abs(h.g - z) < 0.01 * z + 0.005 {
            textureStore(raw_sun_out, p, vec4<f32>(h.r, z, h.b, 0.0));
            textureStore(raw_reflect_out, p, textureLoad(cache_reflect, p, 0));
            if frame.e.w > 0.5 {
                textureStore(raw_lamp_out, p, textureLoad(cache_lamp, p, 0));
                return;
            }
            cached = true;
        }
    }
    let world = world_at(fp, d);
    let g = textureLoad(gnormal, fp, 0);
    let n = octahedral(g.xy);
    let roughness = g.z;
    let kind_id = textureLoad(galbedo, fp, 0).a;
    let seed = hash(u32(p.x) * 73856093u ^ u32(p.y) * 19349663u);
    let k = u32(frame.a.x);

    // The sun: points on its disc, a new set each frame (R2 sequence on a
    // per-texel offset), accumulated over frames by cs_temporal.
    var sun = 1.0;
    // Distance to the nearest blocker the rays found (0: none): the
    // penumbra's width is about twice that times the sun's angular radius,
    // which is how far the denoiser may blur (contact-hard, distance-soft).
    var nearest_blocker = 0.0;
    // Sheer cloth between here and the sun (0: none): the distance that
    // sets how wide its soft edge is, for the denoiser.
    var sheer_reach = 0.0;
    if frame.a.y > 0.5 && !cached {
        let l = normalize(frame.sun.xyz);
        if dot(n, l) < -0.3 {
            sun = 0.0;
        } else {
            let up = select(vec3<f32>(0.0, 1.0, 0.0), vec3<f32>(1.0, 0.0, 0.0), abs(l.y) > 0.99);
            let b0 = normalize(cross(up, l));
            let b1 = cross(l, b0);
            let origin = world + n * (0.01 + 0.002 * z) + l * 0.002;
            let mask = max(u32(frame.b.z + 0.5), 1u);
            // Antithetic pairs: a point on the disc and the opposite one,
            // so a texel in a penumbra almost always sees both answers.
            let pairs = u32(clamp(frame.a.w, 1.0, 4.0));
            var lit = 0.0;
            nearest_blocker = 1e9;
            let sheers = sheer_mask();
            for (var r = 0u; r < pairs; r++) {
                let j = k * pairs + r;
                let u1 = fract(unit(seed) + f32(j) * 0.7548776662);
                let u2 = fract(unit(hash(seed + 7u)) + f32(j) * 0.5698402910);
                let radial = sqrt(u1) * frame.sun.w;
                let a = TAU * u2;
                let offset = (b0 * cos(a) + b1 * sin(a)) * radial;
                for (var side = 0; side < 2; side++) {
                    let dir = normalize(l + select(offset, -offset, side == 1));
                    if dot(n, dir) <= 0.0 {
                        continue;
                    }
                    let t = blocker(origin, dir, mask | sheers);
                    if t > 0.0 {
                        nearest_blocker = min(nearest_blocker, t);
                    } else {
                        lit += 1.0;
                    }
                    if sheers != 0u {
                        // What a sheer lets through, from a direction in
                        // its spread (the same point of the disc, widened).
                        let wide = normalize(l + select(offset, -offset, side == 1) * (SHEER_SPREAD / max(frame.sun.w, 1e-4)));
                        if dot(n, wide) > 0.0 {
                            let through = sheer_through(origin, wide, l, mask, sheers);
                            lit += through.x;
                            sheer_reach = max(sheer_reach, through.y);
                        }
                    }
                }
            }
            sun = min(lit / f32(pairs * 2u), 1.0);
            if nearest_blocker > 1e8 {
                nearest_blocker = 0.0;
            }
        }
    }
    // (visibility, view depth, blocker distance)
    if !cached {
        textureStore(raw_sun_out, p, vec4<f32>(sun, z, nearest_blocker, sheer_reach));
    }

    // The key lamps: antithetic pairs over the emitter's disc (seen from
    // here), through the props' TLAS and the characters' capsules, up to
    // the lamp only. Same pairs as the sun, so the same denoiser applies.
    // Slots without a traced lamp: -1 (the shading pass uses the map).
    let lamp_count = min(u32(frame.lamp_range.z), 2u);
    var lamp_vis = select(vec2<f32>(-1.0), vec2<f32>(1.0), vec2<u32>(0u, 1u) < vec2<u32>(lamp_count));
    var lamp_t = vec2<f32>(0.0);
    for (var li = 0u; li < lamp_count; li++) {
        let lamp = frame.lamps[li];
        if lamp.w <= 0.0 {
            lamp_vis[li] = -1.0;
            continue;
        }
        let to = lamp.xyz - world;
        let dist = length(to);
        if dist < 0.02 || dist > frame.lamp_range[li] {
            continue;
        }
        let l = to / dist;
        if dot(n, l) <= 0.0 {
            continue;
        }
        let up = select(vec3<f32>(0.0, 1.0, 0.0), vec3<f32>(1.0, 0.0, 0.0), abs(l.y) > 0.99);
        let b0 = normalize(cross(up, l));
        let b1 = cross(l, b0);
        let origin = world + n * (0.01 + 0.002 * z) + l * 0.002;
        let mask = max(u32(frame.b.z + 0.5), 1u);
        let pairs = u32(clamp(frame.a.w, 1.0, 4.0));
        var lit = 0.0;
        var nearest = 1e9;
        for (var r = 0u; r < pairs; r++) {
            let j = k * pairs + r;
            let u1 = fract(unit(hash(seed + 11u + li)) + f32(j) * 0.7548776662);
            let u2 = fract(unit(hash(seed + 13u + li)) + f32(j) * 0.5698402910);
            let offset = (b0 * cos(TAU * u2) + b1 * sin(TAU * u2)) * (sqrt(u1) * lamp.w);
            for (var side = 0; side < 2; side++) {
                let target_ = lamp.xyz + select(offset, -offset, side == 1);
                let ray = target_ - origin;
                let len = length(ray);
                let dir = ray / max(len, 1e-4);
                let reach = max(len - 0.03, 0.0);
                var t = blocker_to(origin, dir, mask, reach);
                // Characters' own pixels skip the capsules: a coarse capsule
                // (a seated thigh over the shin) put a blocky self-shadow on
                // the toon skin, and the full-resolution edge rays
                // (deferred_lamp_ray.wgsl) have no capsules, so its edge came
                // out as half-resolution steps. They cast on props / floor.
                let tc = select(capsule_blocker(origin, dir, reach), 0.0, kind_id > 0.75);
                if tc > 0.0 {
                    t = select(tc, min(t, tc), t > 0.0);
                }
                if t > 0.0 {
                    nearest = min(nearest, t);
                } else if sheer_mask() != 0u {
                    // Through a sheer the lamp arrives weaker.
                    let s = sheer_hit(origin, dir, sheer_mask(), reach);
                    lit += select(1.0, s.y, s.x > 0.0);
                } else {
                    lit += 1.0;
                }
            }
        }
        lamp_vis[li] = lit / f32(pairs * 2u);
        lamp_t[li] = select(0.0, nearest, nearest < 1e8);
    }
    textureStore(raw_lamp_out, p, vec4<f32>(lamp_vis, lamp_t));

    // Reflections of props (characters keep their probe / SSR): one ray.
    var reflected = vec4<f32>(0.0);
    if cached {
        return;
    }
    let traced = frame.a.z > 0.5 && arrayLength(&rt_info) >= 4u && rt_info[0] != 0u;
    if traced && kind_id < 0.75 {
        // Clear coat: the coat's smooth layer is what traces (fs_pbr).
        let rough = select(roughness, 0.04, kind_id > 0.25);
        if rough <= frame.b.y {
            let v = normalize(frame.eye.xyz - world);
            var nn = n;
            if dot(nn, v) < 0.0 {
                nn = -nn;
            }
            let mirror = reflect(-v, nn);
            var dir = mirror;
            let alpha = rough * rough;
            if alpha > 0.002 {
                // GGX normal distribution sample (the lobe's spread around
                // the mirror direction; the denoiser and history average it).
                let u1 = fract(unit(hash(seed + 3u)) + f32(k) * 0.7548776662);
                let u2 = fract(unit(hash(seed + 5u)) + f32(k) * 0.5698402910);
                let phi = TAU * u1;
                let cos_t = sqrt((1.0 - u2) / (1.0 + (alpha * alpha - 1.0) * u2));
                let sin_t = sqrt(max(1.0 - cos_t * cos_t, 0.0));
                let up = select(vec3<f32>(0.0, 1.0, 0.0), vec3<f32>(1.0, 0.0, 0.0), abs(nn.y) > 0.9);
                let t = normalize(cross(up, nn));
                let b = cross(nn, t);
                let h = normalize(t * (sin_t * cos(phi)) + b * (sin_t * sin(phi)) + nn * cos_t);
                dir = reflect(-v, h);
                if dot(dir, nn) <= 0.0 {
                    dir = mirror;
                }
            }
            if dot(dir, nn) > 0.0 {
                let sky_lod = rough * (env.params.x - 1.0);
                let seen = shade_ray(world + nn * (0.01 + 0.001 * z), dir, sky_lod);
                // Fireflies: one ray, so cap what it brings.
                let peak = max(seen.r, max(seen.g, seen.b));
                let cap = mix(64.0, 8.0, clamp(rough * 3.0, 0.0, 1.0));
                reflected = vec4<f32>(seen.rgb * min(1.0, cap / max(peak, 1e-6)), max(seen.a, 1e-3));
            }
        }
    }
    textureStore(raw_reflect_out, p, reflected);
}

// ---- cs_temporal -------------------------------------------------------

@group(2) @binding(2) var raw_sun_in: texture_2d<f32>;
@group(2) @binding(3) var raw_reflect_in: texture_2d<f32>;
@group(2) @binding(4) var prev_sun: texture_2d<f32>;
@group(2) @binding(5) var prev_reflect: texture_2d<f32>;
@group(2) @binding(6) var sun_out: texture_storage_2d<rgba16float, write>;
@group(2) @binding(7) var reflect_out: texture_storage_2d<rgba16float, write>;
@group(2) @binding(14) var raw_lamp_in: texture_2d<f32>;
@group(2) @binding(15) var prev_lamp: texture_2d<f32>;
@group(2) @binding(16) var lamp_out: texture_storage_2d<rgba16float, write>;

fn luma(c: vec3<f32>) -> f32 {
    return dot(c, vec3<f32>(0.2126, 0.7152, 0.0722));
}

fn ycocg(c: vec3<f32>) -> vec3<f32> {
    return vec3<f32>(0.25 * c.r + 0.5 * c.g + 0.25 * c.b, 0.5 * c.r - 0.5 * c.b, -0.25 * c.r + 0.5 * c.g - 0.25 * c.b);
}

fn from_ycocg(c: vec3<f32>) -> vec3<f32> {
    return vec3<f32>(c.x + c.y - c.z, c.x + c.z, c.x - c.y - c.z);
}

@compute @workgroup_size(8, 8)
fn cs_temporal(@builtin(global_invocation_id) id: vec3<u32>) {
    let hsize = vec2<i32>(frame.size.zw);
    let p = vec2<i32>(id.xy);
    if p.x >= hsize.x || p.y >= hsize.y {
        return;
    }
    let raw = textureLoad(raw_sun_in, p, 0);
    let rr = textureLoad(raw_reflect_in, p, 0);
    let z = raw.g;
    if z <= 0.0 {
        textureStore(sun_out, p, vec4<f32>(1.0, 0.0, 1.0, 0.0));
        textureStore(reflect_out, p, vec4<f32>(0.0));
        textureStore(lamp_out, p, vec4<f32>(1.0, 1.0, 0.0, 0.0));
        return;
    }
    let fp = full_of(p);
    let roughness = textureLoad(gnormal, fp, 0).z;
    let raw_lamp = textureLoad(raw_lamp_in, p, 0);
    var lamp_min = raw_lamp.xy;
    var lamp_max = raw_lamp.xy;
    // Neighbourhood of this frame's rays (3×3): range of the sun, mean and
    // spread of the reflection (YCoCg) to clamp the histories with.
    var sun_min = raw.r;
    var sun_max = raw.r;
    // Sheer cloth towards the sun anywhere in the 3×3 (raw a, cs_trace).
    var sheer_reach = raw.a;
    var m1 = vec3<f32>(0.0);
    var m2 = vec3<f32>(0.0);
    var count = 0.0;
    for (var y = -1; y <= 1; y++) {
        for (var x = -1; x <= 1; x++) {
            let q = clamp(p + vec2<i32>(x, y), vec2<i32>(0), hsize - 1);
            let s = textureLoad(raw_sun_in, q, 0);
            if s.g <= 0.0 || abs(s.g - z) > 0.05 * z + 0.03 {
                continue;
            }
            sun_min = min(sun_min, s.r);
            sun_max = max(sun_max, s.r);
            sheer_reach = max(sheer_reach, s.a);
            let lq = textureLoad(raw_lamp_in, q, 0).xy;
            lamp_min = min(lamp_min, lq);
            lamp_max = max(lamp_max, lq);
            let c = ycocg(textureLoad(raw_reflect_in, q, 0).rgb);
            m1 += c;
            m2 += c * c;
            count += 1.0;
        }
    }
    // Where this texel was last frame (the G-buffer's motion vector).
    let motion = textureLoad(gmotion, fp, 0).xy;
    let uv = (vec2<f32>(fp) + 0.5) / frame.size.xy - motion;
    var hist_sun = vec4<f32>(0.0);
    var hist_reflect = vec4<f32>(0.0);
    var hist_lamp = vec4<f32>(0.0);
    var hw = 0.0;
    if frame.c.z > 0.5 && all(uv >= vec2<f32>(0.0)) && all(uv <= vec2<f32>(1.0)) {
        let hp = uv * frame.size.xy * 0.5 - 0.25;
        let base = vec2<i32>(floor(hp));
        let f = hp - floor(hp);
        for (var k = 0; k < 4; k++) {
            let off = vec2<i32>(k & 1, k >> 1u);
            let q = base + off;
            if q.x < 0 || q.y < 0 || q.x >= hsize.x || q.y >= hsize.y {
                continue;
            }
            let bw = select(1.0 - f.x, f.x, off.x == 1) * select(1.0 - f.y, f.y, off.y == 1);
            let h = textureLoad(prev_sun, q, 0);
            // Same surface: about the same view depth (a moving character
            // in front of a window rejects the window's history and back).
            if h.g > 0.0 && abs(h.g - z) < 0.06 * z + 0.03 {
                hist_sun += h * (bw + 1e-3);
                hist_reflect += textureLoad(prev_reflect, q, 0) * (bw + 1e-3);
                hist_lamp += textureLoad(prev_lamp, q, 0) * (bw + 1e-3);
                hw += bw + 1e-3;
            }
        }
    }
    // Nothing matched among the four (a silhouette under the sub-pixel
    // jitter: this texel's pixel lands on the other side of the edge every
    // other frame): the closest-depth texel of the 3×3 around, with a looser
    // test, instead of restarting the history.
    if hw <= 0.05 && frame.c.z > 0.5 && all(uv >= vec2<f32>(0.0)) && all(uv <= vec2<f32>(1.0)) {
        let centre = vec2<i32>(uv * frame.size.zw);
        var best = 1e9;
        var best_q = vec2<i32>(-1);
        for (var y = -1; y <= 1; y++) {
            for (var x = -1; x <= 1; x++) {
                let q = clamp(centre + vec2<i32>(x, y), vec2<i32>(0), hsize - 1);
                let dz = abs(textureLoad(prev_sun, q, 0).g - z);
                if textureLoad(prev_sun, q, 0).g > 0.0 && dz < best {
                    best = dz;
                    best_q = q;
                }
            }
        }
        if best_q.x >= 0 && best < 0.12 * z + 0.05 {
            hist_sun = textureLoad(prev_sun, best_q, 0);
            hist_reflect = textureLoad(prev_reflect, best_q, 0);
            hist_lamp = textureLoad(prev_lamp, best_q, 0);
            hw = 1.0;
        }
    }
    // History: visibility, view depth, blocker distance, length.
    // (Blocker distance below 0: light through a sheer, `sheer_reach`.)
    var sun = vec4<f32>(raw.r, z, select(raw.b, -sheer_reach, sheer_reach > 0.0), 1.0);
    var reflected = rr;
    var lamps = raw_lamp;
    if hw > 0.05 {
        hist_sun /= hw;
        hist_reflect /= hw;
        hist_lamp /= hw;
        // Frames of history (shared by the sun, lamps and reflections; the
        // reflections use up to 48 of them, the sun up to ~17).
        // Still texels (no motion) accumulate up to 128 frames.
        let still_texel = length(motion * frame.size.xy) < 0.02;
        let len = min(hist_sun.a + 1.0, select(48.0, 128.0, still_texel));
        // Sun: running mean over up to ~24 frames, kept inside this
        // frame's 3×3 range (no slack): a shadow that moves (people
        // walking past the windows) follows at once and old, softer
        // history cannot widen a sharp edge.
        let a = max(1.0 / len, select(0.06, 1.0 / 128.0, still_texel));
        let held = clamp(hist_sun.r, sun_min, sun_max);
        let mean = mix(held, raw.r, a);
        // Blocker distance: averaged where rays hit; forgotten where the
        // neighbourhood is fully lit.
        var t = hist_sun.b;
        if raw.b > 0.0 {
            // Nearest wins at once; a farther one only slowly (so an
            // average never widens the penumbra past the nearest caster).
            t = select(raw.b, min(raw.b, mix(hist_sun.b, raw.b, 0.15)), hist_sun.b > 0.0);
        } else if sun_min > 0.99 {
            t = 0.0;
        }
        // Light through a sheer: kept as a negative distance (the wide
        // blur wins over the casters' own); it fades over a few frames
        // where no ray finds the cloth any more.
        if sheer_reach > 0.0 {
            t = -select(sheer_reach, mix(-hist_sun.b, sheer_reach, 0.3), hist_sun.b < 0.0);
        } else if hist_sun.b < 0.0 {
            t = select(hist_sun.b * 0.8, 0.0, hist_sun.b > -0.05);
        }
        sun = vec4<f32>(mean, z, t, len);
        // The lamps: the same, per lamp.
        let held_lamp = clamp(hist_lamp.xy, lamp_min, lamp_max);
        var lamp_t = hist_lamp.zw;
        for (var li = 0; li < 2; li++) {
            if raw_lamp[2 + li] > 0.0 {
                lamp_t[li] = select(raw_lamp[2 + li], mix(hist_lamp[2 + li], raw_lamp[2 + li], 0.3), hist_lamp[2 + li] > 0.0);
            } else if lamp_min[li] > 0.99 {
                lamp_t[li] = 0.0;
            }
        }
        lamps = vec4<f32>(mix(held_lamp, raw_lamp.xy, a), lamp_t);
        // Reflections: on smooth surfaces the reflected picture moves with
        // the reflected point (virtual motion: as far behind the surface as
        // the ray travelled), not with the surface; rougher ones blend
        // towards the surface's motion.
        if rr.a > 0.0 && roughness < 0.35 {
            let d = textureLoad(depth_full, fp, 0);
            let world = world_at(fp, d);
            let virtual_point = world + normalize(world - frame.eye.xyz) * min(rr.a, 100.0);
            let clip = frame.prev_view_proj * vec4<f32>(virtual_point, 1.0);
            if clip.w > 1e-4 {
                let ndc = clip.xy / clip.w;
                let vuv = mix(vec2<f32>(ndc.x * 0.5 + 0.5, 0.5 - ndc.y * 0.5), uv, smoothstep(0.1, 0.35, roughness));
                let q = vec2<i32>(vuv * frame.size.zw);
                if all(vuv >= vec2<f32>(0.0)) && all(vuv <= vec2<f32>(1.0)) && q.x < hsize.x && q.y < hsize.y {
                    let h = textureLoad(prev_sun, q, 0);
                    // (Not found there: keep the surface's history rather
                    // than restarting from one noisy ray.)
                    if h.g > 0.0 && abs(h.g - z) < 0.1 * z + 0.05 {
                        hist_reflect = textureLoad(prev_reflect, q, 0);
                    }
                }
            }
        }
        // Mirror rays are exact (no noise): short history; glossy ones
        // average up to 48 frames. The history is kept inside the
        // neighbourhood's box (YCoCg), wider on glossy surfaces (one noisy
        // ray per texel: a tight box made the history as noisy as the rays,
        // the flicker in motion). The new ray is clamped against the
        // history instead (anti-firefly): a single bright ray cannot flash.
        if rr.a > 0.0 && hist_reflect.a > 0.0 && count > 0.0 {
            let mean_c = m1 / count;
            let sigma = sqrt(max(m2 / count - mean_c * mean_c, vec3<f32>(0.0)));
            let gamma = mix(1.25, 3.0, smoothstep(0.05, 0.3, roughness));
            let clamped = from_ycocg(clamp(ycocg(hist_reflect.rgb), mean_c - sigma * gamma, mean_c + sigma * gamma));
            var incoming = rr.rgb;
            if hist_sun.a > 3.0 {
                let limit = 2.0 * luma(clamped) + 0.05;
                incoming *= min(1.0, limit / max(luma(incoming), 1e-4));
            }
            let ra = mix(0.6, max(1.0 / len, select(1.0 / 48.0, 1.0 / 128.0, still_texel)), smoothstep(0.03, 0.3, roughness));
            reflected = vec4<f32>(mix(clamped, incoming, ra), mix(hist_reflect.a, rr.a, ra));
        }
    }
    textureStore(sun_out, p, sun);
    textureStore(reflect_out, p, reflected);
    textureStore(lamp_out, p, lamps);
}

// ---- cs_atrous ---------------------------------------------------------

@group(2) @binding(8) var sun_in: texture_2d<f32>;
@group(2) @binding(9) var reflect_in: texture_2d<f32>;
@group(2) @binding(10) var history_sun: texture_2d<f32>;
@group(2) @binding(11) var sun_filtered: texture_storage_2d<rgba16float, write>;
@group(2) @binding(12) var reflect_filtered: texture_storage_2d<rgba16float, write>;
@group(2) @binding(17) var lamp_in: texture_2d<f32>;
@group(2) @binding(18) var history_lamp: texture_2d<f32>;
@group(2) @binding(19) var lamp_filtered: texture_storage_2d<rgba16float, write>;

@compute @workgroup_size(8, 8)
fn cs_atrous(@builtin(global_invocation_id) id: vec3<u32>) {
    let hsize = vec2<i32>(frame.size.zw);
    let p = vec2<i32>(id.xy);
    if p.x >= hsize.x || p.y >= hsize.y {
        return;
    }
    let centre = textureLoad(sun_in, p, 0);
    let centre_r = textureLoad(reflect_in, p, 0);
    let step = i32(frame.c.x);
    let z = centre.g;
    let centre_l = textureLoad(lamp_in, p, 0);
    if step == 0 || z <= 0.0 {
        textureStore(sun_filtered, p, vec4<f32>(centre.r, z, centre_l.x, centre_l.y));
        textureStore(reflect_filtered, p, resolve_reflection(p, centre_r, z));
        textureStore(lamp_filtered, p, centre_l);
        return;
    }
    let fp = full_of(p);
    let g = textureLoad(gnormal, fp, 0);
    let n = octahedral(g.xy);
    let roughness = g.z;
    // How far the sun may be blurred: half the penumbra width (blocker
    // distance × the sun's angular diameter) in half-resolution texels.
    // Fully lit or a near blocker (a mullion 2 m up: ~2 cm): no blur at
    // all. Young history (just uncovered) a little more.
    let h = textureLoad(history_sun, p, 0);
    // The nearest caster around (3×3 of the history): a texel on the lit
    // side of an edge does not see the blocker itself.
    var nearest_t = max(h.b, 0.0);
    var sheer_t = 0.0;
    for (var y = -1; y <= 1; y++) {
        for (var x = -1; x <= 1; x++) {
            let q = clamp(p + vec2<i32>(x, y), vec2<i32>(0), hsize - 1);
            let tq = textureLoad(history_sun, q, 0).b;
            if tq > 0.0 {
                nearest_t = select(tq, min(nearest_t, tq), nearest_t > 0.0);
            }
            // (Below 0: light through a sheer, cs_temporal.)
            sheer_t = max(sheer_t, -tq);
        }
    }
    var reach = max(nearest_t, sheer_t) * frame.sun.w * frame.c.w / max(z, 1e-3);
    if h.a < 4.0 && h.b > 0.0 {
        reach = max(reach, 1.5);
    }
    let sigma_l = select(0.35, 1.0, h.a < 4.0);
    // The lamps' penumbrae: blocker distance × emitter radius / (distance
    // from the blocker to the lamp), in texels.
    let hl = textureLoad(history_lamp, p, 0);
    let world = world_at(fp, textureLoad(depth_full, fp, 0));
    var lamp_reach = vec2<f32>(0.0);
    for (var li = 0; li < 2; li++) {
        let lamp = frame.lamps[li];
        let t = hl[2 + li];
        if lamp.w > 0.0 && t > 0.0 {
            let rest = max(distance(world, lamp.xyz) - t, 0.05);
            lamp_reach[li] = t * lamp.w / rest * frame.c.w / max(z, 1e-3);
            if h.a < 4.0 {
                lamp_reach[li] = max(lamp_reach[li], 1.5);
            }
        }
    }
    var sum_l = vec2<f32>(0.0);
    var wl = vec2<f32>(0.0);
    // Reflections: no blur on mirrors, up to the full kernel when rough;
    // and only as far as the lobe spreads at the ray's length (a nearby
    // reflected chair leg stays sharp, a far window may blur).
    let reflect_spread = select(smoothstep(0.04, 0.35, roughness), 1.0, h.a < 6.0 && roughness > 0.02);
    var reflect_reach = max(centre_r.a, 0.0) * roughness * roughness * 2.0 * frame.c.w / max(z, 1e-3) + 0.5;
    // Young history (just uncovered: behind a walking character, the cat,
    // the chair): a wide, calm blur of the few rays there instead of a
    // sharp noisy patch that settles over the next frames.
    if h.a < 6.0 {
        reflect_reach = max(reflect_reach, 3.0);
    }
    var kernel = array<f32, 3>(0.375, 0.25, 0.0625);
    var sum_s = vec2<f32>(0.0);
    var sum_r = vec4<f32>(0.0);
    var ws = 0.0;
    var wr = 0.0;
    for (var y = -2; y <= 2; y++) {
        for (var x = -2; x <= 2; x++) {
            let q = p + vec2<i32>(x, y) * step;
            if q.x < 0 || q.y < 0 || q.x >= hsize.x || q.y >= hsize.y {
                continue;
            }
            let s = textureLoad(sun_in, q, 0);
            if s.g <= 0.0 {
                continue;
            }
            let k = kernel[abs(x)] * kernel[abs(y)];
            let gq = textureLoad(gnormal, full_of(q), 0);
            let inside = f32(max(abs(x), abs(y)) * step) <= reach;
            let w_z = exp(-abs(s.g - z) / (0.02 * z * f32(step) + 0.01));
            let w_n = pow(max(dot(n, octahedral(gq.xy)), 0.0), 64.0);
            let w_l = exp(-abs(s.r - centre.r) / sigma_l);
            let w = k * w_z * w_n;
            if inside || (x == 0 && y == 0) {
                sum_s += vec2<f32>(s.r, 1.0) * w * w_l;
                ws += w * w_l;
            }
            let lq = textureLoad(lamp_in, q, 0).xy;
            let taps = f32(max(abs(x), abs(y)) * step);
            for (var li = 0; li < 2; li++) {
                if taps <= lamp_reach[li] || (x == 0 && y == 0) {
                    let wli = w * exp(-abs(lq[li] - centre_l[li]) / sigma_l);
                    sum_l[li] += lq[li] * wli;
                    wl[li] += wli;
                }
            }
            if (reflect_spread > 0.0 && f32(max(abs(x), abs(y)) * step) <= reflect_reach) || (x == 0 && y == 0) {
                let rq = textureLoad(reflect_in, q, 0);
                let w_rough = exp(-abs(gq.z - roughness) * 8.0);
                let wq = select(w * w_rough * reflect_spread, 1.0, x == 0 && y == 0);
                if rq.a > 0.0 || (x == 0 && y == 0) {
                    sum_r += rq * wq;
                    wr += wq;
                }
            }
        }
    }
    let sun = sum_s.x / max(ws, 1e-5);
    let lamps_out = sum_l / max(wl, vec2<f32>(1e-5));
    // b, a: the key lamps, for the shading pass (the next step reads r, g).
    textureStore(sun_filtered, p, vec4<f32>(sun, z, lamps_out));
    var reflected = centre_r;
    if centre_r.a > 0.0 && wr > 1e-5 {
        reflected = sum_r / wr;
    }
    textureStore(reflect_filtered, p, resolve_reflection(p, reflected, z));
    textureStore(lamp_filtered, p, vec4<f32>(lamps_out, centre_l.zw));
}

// The last à-trous step resolves the whole specular light here, at half
// resolution, so the shading pass fetches one texel: the traced (denoised)
// reflection below the traced roughness, fading over its last 0.3 into the
// room probe, whose brightness is first brought to the diffuse light at
// this point (the baked volume, when on). a: the traced hit distance (1e6
// probe only). Rougher than 0.85, characters, sky: 0 (shading skips it).
fn resolve_reflection(p: vec2<i32>, traced: vec4<f32>, z: f32) -> vec4<f32> {
    if frame.c.y < 0.5 || frame.a.z < 0.5 || z <= 0.0 {
        return traced;
    }
    let fp = full_of(p);
    let g = textureLoad(gnormal, fp, 0);
    let kind_id = textureLoad(galbedo, fp, 0).a;
    let rough = select(g.z, 0.04, kind_id > 0.25 && kind_id < 0.75);
    if kind_id > 0.75 || rough > 0.85 {
        return vec4<f32>(0.0);
    }
    let world = world_at(fp, textureLoad(depth_full, fp, 0));
    var n = octahedral(g.xy);
    let v = normalize(frame.eye.xyz - world);
    if dot(n, v) < 0.0 {
        n = -n;
    }
    let r = reflect(-v, n);
    var probe = probe_light(world, r, rough);
    if frame.e.x > 0.5 {
        let here = resolve_luma(gi_volume_irradiance(world, n));
        let around = resolve_luma(probe_light(world, n, 1.0));
        probe *= clamp(here / max(around, 1e-4), 0.0, 1.0);
    }
    let roughest = frame.b.y;
    let weight = select(0.0, 1.0 - smoothstep(max(roughest - 0.3, 0.0), roughest, rough), traced.a > 0.0);
    return vec4<f32>(mix(probe, traced.rgb, weight), select(1e6, traced.a, traced.a > 0.0));
}
