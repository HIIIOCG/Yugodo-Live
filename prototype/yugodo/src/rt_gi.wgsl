// Ray-traced diffuse light, one bounce (see rt_gi.rs). Replaces cs_gtao of
// screen_gi.wgsl when the device has ray query: same half-resolution depth
// in, same `raw` out (rgb: incoming light averaged over the cosine-weighted
// hemisphere = irradiance / pi in display units, a: visibility), same
// resolve after it (filter + temporal accumulation).
//
// Per half-resolution pixel: the surface from the depth (normal from the
// neighbours), `rays` cosine-weighted rays through the props' TLAS (room,
// furniture, the city outside; clear glass is not in it, so rays leave
// through the windows). A hit is shaded with its colour and normal from the
// hit table (`rt_info`, render/rt_props.rs): the sun (one shadow ray), the
// lamps (no shadow), its emission, and the light already on it, which is
// last frame's result where the hit is on screen (light keeps bouncing,
// frame after frame) or, off screen, a second ray from the hit. A miss
// sees the sky (the prefiltered environment: blue above, warm towards the
// sun). Prepended: pbr::SHADING_WGSL (Light, sample_light, Env, sh_eval).

struct Gi {
    inv_proj: mat4x4<f32>,
    inv_view: mat4x4<f32>,
    prev_view_proj: mat4x4<f32>,
    prev_view: mat4x4<f32>,
    size: vec4<f32>,
    // radius (m), frame index, history usable (1/0), bounced light on (1/0)
    a: vec4<f32>,
    b: vec4<f32>,
};

struct RtGi {
    // x pre-exposure, y rays per pixel, z sun's instance mask, w sky mip
    a: vec4<f32>,
    // x share of the sky's irradiance on hits off screen, y largest radiance
    // a ray brings (fireflies), z hits seen at all (1/0), w -
    b: vec4<f32>,
};

@group(0) @binding(0) var<uniform> gi: Gi;
@group(0) @binding(3) var depth_half: texture_2d<f32>;
@group(0) @binding(6) var raw_out: texture_storage_2d<rgba16float, write>;
@group(0) @binding(8) var prev_depth: texture_2d<f32>;
@group(0) @binding(9) var history_in: texture_2d<f32>;

@group(1) @binding(0) var scene_accel: acceleration_structure;
@group(1) @binding(1) var<storage, read> rt_info: array<u32>;
@group(1) @binding(2) var<storage, read> lights: array<Light>;
@group(1) @binding(3) var<uniform> lighting: vec4<u32>;
@group(1) @binding(4) var<uniform> env: Env;
@group(1) @binding(5) var specular_cube: texture_cube<f32>;
@group(1) @binding(6) var env_sampler: sampler;
@group(1) @binding(7) var<uniform> rtgi: RtGi;

const TAU: f32 = 6.28318530718;

fn view_ray(uv: vec2<f32>) -> vec3<f32> {
    let ndc = vec2<f32>(uv.x * 2.0 - 1.0, 1.0 - uv.y * 2.0);
    let r = gi.inv_proj * vec4<f32>(ndc, 1.0, 1.0);
    return r.xyz / r.w;
}

fn view_pos(uv: vec2<f32>, z: f32) -> vec3<f32> {
    let dir = view_ray(uv);
    return dir * (z / max(-dir.z, 1e-6));
}

fn half_uv(p: vec2<i32>) -> vec2<f32> {
    return (vec2<f32>(p * 2) + 0.5) / gi.size.xy;
}

fn half_z(p: vec2<i32>) -> f32 {
    let c = clamp(p, vec2<i32>(0), vec2<i32>(gi.size.zw) - 1);
    return textureLoad(depth_half, c, 0).r;
}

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

fn octahedral(packed: u32) -> vec3<f32> {
    let e = unpack2x16snorm(packed);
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

fn blocked(origin: vec3<f32>, dir: vec3<f32>, mask: u32) -> bool {
    var rq: ray_query;
    rayQueryInitialize(&rq, scene_accel, RayDesc(RAY_FLAG_TERMINATE_ON_FIRST_HIT | RAY_FLAG_FORCE_OPAQUE, mask, 0.0, 2000.0, origin, dir));
    rayQueryProceed(&rq);
    return rayQueryGetCommittedIntersection(&rq).kind != RAY_QUERY_INTERSECTION_NONE;
}

// The light already on a surface point (irradiance / pi, display units):
// last frame's result where the point was on screen, else None (-1).
fn previous_light(world: vec3<f32>) -> vec4<f32> {
    if gi.a.z < 0.5 {
        return vec4<f32>(-1.0);
    }
    let clip = gi.prev_view_proj * vec4<f32>(world, 1.0);
    if clip.w <= 1e-4 {
        return vec4<f32>(-1.0);
    }
    let ndc = clip.xy / clip.w;
    let uv = vec2<f32>(ndc.x * 0.5 + 0.5, 0.5 - ndc.y * 0.5);
    if any(uv < vec2<f32>(0.0)) || any(uv > vec2<f32>(1.0)) {
        return vec4<f32>(-1.0);
    }
    let q = clamp(vec2<i32>(uv * gi.size.zw), vec2<i32>(0), vec2<i32>(gi.size.zw) - 1);
    let expected = -(gi.prev_view * vec4<f32>(world, 1.0)).z;
    let zq = textureLoad(prev_depth, q, 0).r;
    if zq <= 0.0 || abs(zq - expected) > 0.05 * expected + 0.05 {
        return vec4<f32>(-1.0);
    }
    return textureLoad(history_in, q, 0);
}

// What a ray found: `kind` 0 the sky, 1 a surface (front), 2 the back of
// one (inside a wall: dark).
struct Hit {
    kind: u32,
    t: f32,
    p: vec3<f32>,
    n: vec3<f32>,
    albedo: vec3<f32>,
    emission: vec3<f32>,
};

fn cast_ray(origin: vec3<f32>, dir: vec3<f32>) -> Hit {
    var out: Hit;
    out.kind = 0u;
    out.t = 1e9;
    out.p = origin;
    out.n = -dir;
    out.albedo = vec3<f32>(0.5);
    out.emission = vec3<f32>(0.0);
    var rq: ray_query;
    // (0xF7: not the sheer curtains, rt_props.rs MASK_SHEER; the sky's light passes them.)
    rayQueryInitialize(&rq, scene_accel, RayDesc(RAY_FLAG_FORCE_OPAQUE, 0xF7u, 0.0, 400.0, origin, dir));
    rayQueryProceed(&rq);
    let hit = rayQueryGetCommittedIntersection(&rq);
    if hit.kind == RAY_QUERY_INTERSECTION_NONE {
        return out;
    }
    out.kind = 1u;
    out.t = hit.t;
    let words = arrayLength(&rt_info);
    let block = hit.instance_custom_data;
    let record = block + hit.geometry_index * 8u;
    if rtgi.b.z > 0.5 && block > 0u && record + 7u < words {
        out.albedo = min(f32x3(record), vec3<f32>(1.0));
        out.emission = f32x3(record + 4u);
        let normal_at = block + rt_info[record + 3u] + hit.primitive_index;
        if normal_at < words {
            out.n = normalize((hit.object_to_world * vec4<f32>(octahedral(rt_info[normal_at]), 0.0)).xyz);
        }
    }
    if dot(out.n, dir) > 0.0 {
        if !hit.front_face {
            out.kind = 2u;
            return out;
        }
        out.n = -out.n;
    }
    out.p = origin + dir * hit.t + out.n * 0.01;
    return out;
}

fn sky(dir: vec3<f32>) -> vec3<f32> {
    return textureSampleLevel(specular_cube, env_sampler, dir, rtgi.a.w).rgb * rtgi.a.x;
}

// Direct light on a surface point (sun with a shadow ray, lamps in reach),
// as irradiance / pi in display units.
fn direct_at(p: vec3<f32>, n: vec3<f32>) -> vec3<f32> {
    var incoming = vec3<f32>(0.0);
    let count = min(lighting.x, arrayLength(&lights));
    for (var i = 0u; i < count; i++) {
        let light = lights[i];
        // Lamps out of reach: skipped early.
        if i > 0u && light.direction.w > 0.0 {
            let reach = light.direction.w + length(light.spot.xyz) * select(0.0, 1.0, light.position.w > 2.5);
            let away = p - light.position.xyz;
            if dot(away, away) > reach * reach {
                continue;
            }
        }
        let s = sample_light(light, p);
        let n_dot_l = dot(n, s.l);
        if n_dot_l <= 0.0 || max(s.radiance.r, max(s.radiance.g, s.radiance.b)) < 1e-4 {
            continue;
        }
        if i == 0u && blocked(p, s.l, u32(rtgi.a.z + 0.5)) {
            continue;
        }
        incoming += s.radiance * n_dot_l;
    }
    return incoming / BRDF_PI * rtgi.a.x;
}

fn cosine_dir(n: vec3<f32>, u1: f32, u2: f32) -> vec3<f32> {
    let up = select(vec3<f32>(0.0, 1.0, 0.0), vec3<f32>(1.0, 0.0, 0.0), abs(n.y) > 0.9);
    let t = normalize(cross(up, n));
    let b = cross(n, t);
    let radial = sqrt(u1);
    let phi = TAU * u2;
    return normalize(t * (radial * cos(phi)) + b * (radial * sin(phi)) + n * sqrt(max(1.0 - u1, 0.0)));
}

// Display-unit radiance arriving at `origin` along `dir`; w: hit distance
// (1e9 for the sky). The light already on the hit is last frame's result
// where it is on screen (light keeps bouncing frame after frame); off
// screen (the ceiling above the picture, the wall behind the camera) one
// more ray from the hit finds it: the sunlit patch, a window, or the dark
// back of the room. Never a flat share of the sky (that is a constant
// ambient). `u`: two random numbers for that second ray.
// Distance to the first hit within `radius` (-1: none). Its own function:
// a `ray_query` declared inside a loop makes naga's HLSL backend panic
// (zero-initialising it each iteration, `hlsl_type_id` unreachable) on DX12.
fn ao_ray(origin: vec3<f32>, dir: vec3<f32>, radius: f32) -> f32 {
    var rq: ray_query;
    rayQueryInitialize(&rq, scene_accel, RayDesc(RAY_FLAG_FORCE_OPAQUE, 0xF7u, 0.0, radius, origin, dir));
    rayQueryProceed(&rq);
    let hit = rayQueryGetCommittedIntersection(&rq);
    return select(-1.0, hit.t, hit.kind != RAY_QUERY_INTERSECTION_NONE);
}

fn trace(origin: vec3<f32>, dir: vec3<f32>, u: vec2<f32>) -> vec4<f32> {
    let first = cast_ray(origin, dir);
    if first.kind == 0u {
        return vec4<f32>(sky(dir), 1e9);
    }
    if first.kind == 2u {
        return vec4<f32>(0.0, 0.0, 0.0, first.t);
    }
    var bounced = previous_light(first.p).rgb;
    if bounced.r < 0.0 {
        let dir2 = cosine_dir(first.n, u.x, u.y);
        let second = cast_ray(first.p, dir2);
        if second.kind == 0u {
            bounced = sky(dir2);
        } else if second.kind == 1u {
            var further = previous_light(second.p).rgb;
            if further.r < 0.0 {
                // A third bounce only as a small share of the open sky.
                further = max(sh_eval(env.sh, second.n), vec3<f32>(0.0)) / BRDF_PI * rtgi.a.x * rtgi.b.x;
            }
            bounced = second.albedo * (direct_at(second.p, second.n) + further) + second.emission;
        } else {
            bounced = vec3<f32>(0.0);
        }
    }
    let lit = first.albedo * (direct_at(first.p, first.n) + bounced) + first.emission;
    return vec4<f32>(lit, first.t);
}

@compute @workgroup_size(8, 8)
fn cs_rtgi(@builtin(global_invocation_id) id: vec3<u32>) {
    let hsize = vec2<i32>(gi.size.zw);
    let p = vec2<i32>(id.xy);
    if p.x >= hsize.x || p.y >= hsize.y {
        return;
    }
    let z = half_z(p);
    if z <= 0.0 {
        textureStore(raw_out, p, vec4<f32>(0.0, 0.0, 0.0, 1.0));
        return;
    }
    let pos = view_pos(half_uv(p), z);
    // Normal from the neighbours (the side closer in depth on each axis).
    let zl = half_z(p - vec2<i32>(1, 0));
    let zr = half_z(p + vec2<i32>(1, 0));
    let zu = half_z(p - vec2<i32>(0, 1));
    let zd = half_z(p + vec2<i32>(0, 1));
    let far = 1e9;
    let dl = select(far, abs(zl - z), zl > 0.0);
    let dr = select(far, abs(zr - z), zr > 0.0);
    let du = select(far, abs(zu - z), zu > 0.0);
    let dd = select(far, abs(zd - z), zd > 0.0);
    var dx: vec3<f32>;
    if dr < dl {
        dx = view_pos(half_uv(p + vec2<i32>(1, 0)), zr) - pos;
    } else {
        dx = pos - view_pos(half_uv(p - vec2<i32>(1, 0)), max(zl, 1e-4));
    }
    var dy: vec3<f32>;
    if dd < du {
        dy = view_pos(half_uv(p + vec2<i32>(0, 1)), zd) - pos;
    } else {
        dy = pos - view_pos(half_uv(p - vec2<i32>(0, 1)), max(zu, 1e-4));
    }
    let v = normalize(-pos);
    var nrm = cross(dx, dy);
    if dot(nrm, nrm) < 1e-20 {
        nrm = v;
    }
    nrm = normalize(nrm);
    if dot(nrm, v) < 0.0 {
        nrm = -nrm;
    }
    // To world space.
    let world = (gi.inv_view * vec4<f32>(pos, 1.0)).xyz;
    let n = normalize((gi.inv_view * vec4<f32>(nrm, 0.0)).xyz);
    let origin = world + n * (0.02 + 0.004 * z);
    // A frame of the normal.
    let up = select(vec3<f32>(0.0, 1.0, 0.0), vec3<f32>(1.0, 0.0, 0.0), abs(n.y) > 0.9);
    let t = normalize(cross(up, n));
    let b = cross(n, t);

    let rays = u32(clamp(rtgi.a.y, 1.0, 4.0));
    let frame = u32(gi.a.y);
    let seed = hash(u32(p.x) * 73856093u ^ u32(p.y) * 19349663u);
    let radius = gi.a.x;
    let cap = rtgi.b.y;
    var light = vec3<f32>(0.0);
    var visibility = 0.0;
    for (var r = 0u; r < rays; r++) {
        // Per pixel a fixed random offset, per frame the R2 sequence:
        // well spread over the frames the history averages.
        let k = frame * rays + r;
        let u1 = fract(unit(seed) + f32(k) * 0.7548776662);
        let u2 = fract(unit(hash(seed + 1u)) + f32(k) * 0.5698402910);
        // Cosine-weighted direction.
        let radial = sqrt(u1);
        let phi = TAU * u2;
        let dir = normalize(t * (radial * cos(phi)) + b * (radial * sin(phi)) + n * sqrt(max(1.0 - u1, 0.0)));
        let u3 = fract(unit(hash(seed + 2u)) + f32(k) * 0.6180339887);
        let u4 = fract(unit(hash(seed + 3u)) + f32(k) * 0.4142135624);
        let got = trace(origin, dir, vec2<f32>(u3, u4));
        let c = got.rgb;
        let peak = max(c.r, max(c.g, c.b));
        light += c * min(1.0, cap / max(peak, 1e-6));
    }
    // Occlusion: four short rays in fixed directions from a 4x4 interleaved
    // pattern (no per-frame noise, so it is stable without history; the
    // resolve's 5x5 filter averages the 16 directions of a block). Only
    // what rises a few centimetres above the surface occludes (a plank seam
    // or a rug's edge met at a grazing angle does not).
    let cell = vec2<u32>(u32(p.x) & 3u, u32(p.y) & 3u);
    let bayer = array<f32, 16>(0.0, 8.0, 2.0, 10.0, 12.0, 4.0, 14.0, 6.0, 3.0, 11.0, 1.0, 9.0, 15.0, 7.0, 13.0, 5.0);
    let order = bayer[cell.y * 4u + cell.x];
    // The rays leave from just above the surface (a short lift: crevices and
    // contact lines stay in), rotated every frame (R2 sequence) so the
    // history averages many directions; an occluder counts fully up to
    // 0.385 x radius and not at all from the radius (as GTAO and the
    // reference, tests/ao_reference.rs).
    let ao_origin = world + n * (0.003 + 0.0015 * z);
    for (var a = 0u; a < 4u; a++) {
        let u1 = fract((order + 0.5) / 16.0 + f32(a) * 0.25 + f32(frame) * 0.7548776662);
        let u2 = fract(order * 0.6180339887 + f32(a) * 0.381966 + f32(frame) * 0.5698402910);
        let dir = cosine_dir(n, u1, u2);
        let hit_t = ao_ray(ao_origin, dir, radius);
        var occluded = 0.0;
        if hit_t >= 0.0 {
            occluded = clamp((radius - hit_t) / (0.615 * radius), 0.0, 1.0);
        }
        visibility += (1.0 - occluded) * 0.25;
    }
    let inv = 1.0 / f32(rays);
    textureStore(raw_out, p, vec4<f32>(light * inv, visibility));
}

// ---- cs_rtao ----------------------------------------------------------
// Ambient occlusion alone, ray traced (rt_gi.rs `ao_pipeline`): where the
// bounced light comes from elsewhere (the baked volume) or the ray-traced
// bounce is off, the screen-space occlusion (cs_gtao) is replaced by rays
// through the props' TLAS, the same estimate as the reference
// (tests/ao_reference.rs): cosine-weighted, an occluder counting fully up to
// 0.385 x radius and not at all from the radius, directions rotated every
// frame so the resolve's history converges to it. No light (rgb 0).
const RTAO_RAYS: u32 = 4u;

@compute @workgroup_size(8, 8)
fn cs_rtao(@builtin(global_invocation_id) id: vec3<u32>) {
    let hsize = vec2<i32>(gi.size.zw);
    let p = vec2<i32>(id.xy);
    if p.x >= hsize.x || p.y >= hsize.y {
        return;
    }
    let z = half_z(p);
    if z <= 0.0 {
        textureStore(raw_out, p, vec4<f32>(0.0, 0.0, 0.0, 1.0));
        return;
    }
    let pos = view_pos(half_uv(p), z);
    // Normal from the neighbours (the side closer in depth on each axis).
    let zl = half_z(p - vec2<i32>(1, 0));
    let zr = half_z(p + vec2<i32>(1, 0));
    let zu = half_z(p - vec2<i32>(0, 1));
    let zd = half_z(p + vec2<i32>(0, 1));
    let far = 1e9;
    let dl = select(far, abs(zl - z), zl > 0.0);
    let dr = select(far, abs(zr - z), zr > 0.0);
    let du = select(far, abs(zu - z), zu > 0.0);
    let dd = select(far, abs(zd - z), zd > 0.0);
    var dx: vec3<f32>;
    if dr < dl {
        dx = view_pos(half_uv(p + vec2<i32>(1, 0)), zr) - pos;
    } else {
        dx = pos - view_pos(half_uv(p - vec2<i32>(1, 0)), max(zl, 1e-4));
    }
    var dy: vec3<f32>;
    if dd < du {
        dy = view_pos(half_uv(p + vec2<i32>(0, 1)), zd) - pos;
    } else {
        dy = pos - view_pos(half_uv(p - vec2<i32>(0, 1)), max(zu, 1e-4));
    }
    let v = normalize(-pos);
    var nrm = cross(dx, dy);
    if dot(nrm, nrm) < 1e-20 {
        nrm = v;
    }
    nrm = normalize(nrm);
    if dot(nrm, v) < 0.0 {
        nrm = -nrm;
    }
    let world = (gi.inv_view * vec4<f32>(pos, 1.0)).xyz;
    let n = normalize((gi.inv_view * vec4<f32>(nrm, 0.0)).xyz);
    let origin = world + n * (0.003 + 0.0015 * z);
    let radius = gi.a.x;
    let frame = u32(gi.a.y);
    // A random offset per pixel plus the frame's R2 step: neighbours and
    // frames cover different directions, and what noise is left has no
    // pattern (a 4x4 ordered one showed as a dot grid through the 3x3
    // resolve).
    let seed = hash(u32(p.x) * 73856093u ^ u32(p.y) * 19349663u);
    let o1 = unit(seed);
    let o2 = unit(hash(seed + 1u));
    var visibility = 0.0;
    for (var a = 0u; a < RTAO_RAYS; a++) {
        let u1 = fract(o1 + f32(a) / f32(RTAO_RAYS) + f32(frame) * 0.7548776662);
        let u2 = fract(o2 + f32(a) * 0.381966 + f32(frame) * 0.5698402910);
        let dir = cosine_dir(n, u1, u2);
        let hit_t = ao_ray(origin, dir, radius);
        var occluded = 0.0;
        if hit_t >= 0.0 {
            occluded = clamp((radius - hit_t) / (0.615 * radius), 0.0, 1.0);
        }
        visibility += (1.0 - occluded) / f32(RTAO_RAYS);
    }
    textureStore(raw_out, p, vec4<f32>(0.0, 0.0, 0.0, visibility));
}

// ---- cs_rtao_full -----------------------------------------------------
// The same occlusion as cs_rtao at full resolution (screen_gi.wgsl
// "full-resolution traced occlusion"): binding 3 holds the full-resolution
// linear depth, the visibility goes to `raw_out` (a), four rays a pixel and
// frame (as many per area as sixteen at half resolution).
const RTAO_FULL_RAYS: u32 = 4u;

fn full_uv(p: vec2<i32>) -> vec2<f32> {
    return (vec2<f32>(p) + 0.5) / gi.size.xy;
}

fn full_z(p: vec2<i32>) -> f32 {
    let c = clamp(p, vec2<i32>(0), vec2<i32>(gi.size.xy) - 1);
    return textureLoad(depth_half, c, 0).r;
}

@compute @workgroup_size(8, 8)
fn cs_rtao_full(@builtin(global_invocation_id) id: vec3<u32>) {
    let size = vec2<i32>(gi.size.xy);
    let p = vec2<i32>(id.xy);
    if p.x >= size.x || p.y >= size.y {
        return;
    }
    let z = full_z(p);
    if z <= 0.0 {
        textureStore(raw_out, p, vec4<f32>(0.0, 0.0, 0.0, 1.0));
        return;
    }
    let pos = view_pos(full_uv(p), z);
    let zl = full_z(p - vec2<i32>(1, 0));
    let zr = full_z(p + vec2<i32>(1, 0));
    let zu = full_z(p - vec2<i32>(0, 1));
    let zd = full_z(p + vec2<i32>(0, 1));
    let far = 1e9;
    var dx: vec3<f32>;
    if select(far, abs(zr - z), zr > 0.0) < select(far, abs(zl - z), zl > 0.0) {
        dx = view_pos(full_uv(p + vec2<i32>(1, 0)), zr) - pos;
    } else {
        dx = pos - view_pos(full_uv(p - vec2<i32>(1, 0)), max(zl, 1e-4));
    }
    var dy: vec3<f32>;
    if select(far, abs(zd - z), zd > 0.0) < select(far, abs(zu - z), zu > 0.0) {
        dy = view_pos(full_uv(p + vec2<i32>(0, 1)), zd) - pos;
    } else {
        dy = pos - view_pos(full_uv(p - vec2<i32>(0, 1)), max(zu, 1e-4));
    }
    let v = normalize(-pos);
    var nrm = cross(dx, dy);
    if dot(nrm, nrm) < 1e-20 {
        nrm = v;
    }
    nrm = normalize(nrm);
    if dot(nrm, v) < 0.0 {
        nrm = -nrm;
    }
    let world = (gi.inv_view * vec4<f32>(pos, 1.0)).xyz;
    let n = normalize((gi.inv_view * vec4<f32>(nrm, 0.0)).xyz);
    // A small lift: rays from the bottom of a 3 mm plank gap or a tight
    // corner must still meet its walls (5 mm let them start above). More
    // where the surface is seen at a grazing angle: a pixel spans more of
    // it there, and the depth (one MSAA sample, not the pixel centre) puts
    // the point a little under it (the floor went black).
    let facing = max(dot(nrm, v), 0.15);
    let origin = world + n * (0.0005 + 0.0004 * z / facing);
    let radius = gi.a.x;
    let frame = u32(gi.a.y);
    let seed = hash(u32(p.x) * 73856093u ^ u32(p.y) * 19349663u);
    let o1 = unit(seed);
    let o2 = unit(hash(seed + 1u));
    var visibility = 0.0;
    for (var a = 0u; a < RTAO_FULL_RAYS; a++) {
        let u1 = fract(o1 + f32(a) / f32(RTAO_FULL_RAYS) + f32(frame) * 0.7548776662);
        let u2 = fract(o2 + f32(a) * 0.381966 + f32(frame) * 0.5698402910);
        let hit_t = ao_ray(origin, cosine_dir(n, u1, u2), radius);
        var occluded = 0.0;
        if hit_t >= 0.0 {
            occluded = clamp((radius - hit_t) / (0.615 * radius), 0.0, 1.0);
        }
        visibility += (1.0 - occluded) / f32(RTAO_FULL_RAYS);
    }
    textureStore(raw_out, p, vec4<f32>(0.0, 0.0, 0.0, visibility));
}