// Light baking with ray queries. Three entry points share the bindings:
//
// - direct: sun and punctual lights with soft shadows, per lightmap texel;
// - gather: cosine-distributed rays per texel; a ray that leaves the scene
//   sees the sky, one that hits a front face sees that point's albedo x
//   current lightmap + emission (one more bounce per pass), a back face
//   counts as dark and is reported (texels inside walls);
// - probes: the same incoming light projected onto order-2 SH per probe,
//   plus sun visibility.
//
// Must match `cpu.rs`, the CPU reference. `enable wgpu_ray_query;` is
// prepended by the Rust side.

struct Params {
    // x first item of this dispatch, y item count, z samples, w pass index.
    range: vec4<u32>,
    // x atlas width, y atlas height, z light count, w flags (1 sun, 2 emissive).
    atlas: vec4<u32>,
    // xyz towards the sun, w cos(angular radius).
    sun_dir: vec4<f32>,
    // rgb sun colour x illuminance, w longest ray length the probes'
    // visibility moments record (m).
    sun_color: vec4<f32>,
};

struct Light {
    position: vec4<f32>,
    direction: vec4<f32>,
    color: vec4<f32>,
    cone: vec4<f32>,
};

@group(0) @binding(0) var<uniform> P: Params;
@group(0) @binding(1) var acc: acceleration_structure;
// Per item (texel or probe): position.
@group(0) @binding(2) var<storage, read> item_pos: array<vec4<f32>>;
@group(0) @binding(3) var<storage, read> item_normal: array<vec4<f32>>;
@group(0) @binding(4) var<storage, read> item_face: array<vec4<f32>>;
// Per traced triangle: atlas texel coordinates of its corners, oriented face normal.
@group(0) @binding(5) var<storage, read> tri_uv: array<vec2<f32>>;
@group(0) @binding(6) var<storage, read> tri_face: array<vec4<f32>>;
// Per atlas texel: albedo (rgba8 unorm), emission and light (2 x f16 pairs).
@group(0) @binding(7) var<storage, read> albedo: array<u32>;
@group(0) @binding(8) var<storage, read> emission: array<vec2<u32>>;
@group(0) @binding(9) var<storage, read> light: array<vec2<u32>>;
@group(0) @binding(10) var<storage, read> sky: array<vec4<f32>>;
@group(0) @binding(11) var<storage, read> lights: array<Light>;
@group(0) @binding(12) var<storage, read_write> out: array<vec4<f32>>;

const SKY_W: u32 = 256u;
const SKY_H: u32 = 128u;
const PI: f32 = 3.14159265;
const TAU: f32 = 6.28318531;

fn pcg(v: u32) -> u32 {
    let state = v * 747796405u + 2891336453u;
    let word = ((state >> ((state >> 28u) + 4u)) ^ state) * 277803737u;
    return (word >> 22u) ^ word;
}

fn next(state: ptr<function, u32>) -> f32 {
    *state = pcg(*state);
    return f32(*state >> 8u) / 16777216.0;
}

fn orthonormal(n: vec3<f32>) -> mat2x3<f32> {
    var t = vec3<f32>(1.0, 0.0, 0.0);
    if (abs(n.x) >= 0.9) {
        t = vec3<f32>(0.0, 1.0, 0.0);
    }
    let u = normalize(cross(n, t));
    return mat2x3<f32>(u, cross(n, u));
}

fn cosine_direction(n: vec3<f32>, u: vec2<f32>) -> vec3<f32> {
    let b = orthonormal(n);
    let r = sqrt(u.x);
    let phi = TAU * u.y;
    return normalize(b[0] * (r * cos(phi)) + b[1] * (r * sin(phi)) + n * sqrt(max(0.0, 1.0 - u.x)));
}

fn cone_direction(axis: vec3<f32>, cos_max: f32, u: vec2<f32>) -> vec3<f32> {
    let c = 1.0 - u.x * (1.0 - cos_max);
    let s = sqrt(max(0.0, 1.0 - c * c));
    let phi = TAU * u.y;
    let b = orthonormal(axis);
    return normalize(b[0] * (s * cos(phi)) + b[1] * (s * sin(phi)) + axis * c);
}

fn offset(p: vec3<f32>, face: vec3<f32>) -> vec3<f32> {
    let a = abs(p);
    return p + face * (1e-3 + 2e-5 * max(a.x, max(a.y, a.z)));
}

fn sky_radiance(d: vec3<f32>) -> vec3<f32> {
    let theta = acos(clamp(d.y, -1.0, 1.0));
    var phi = atan2(d.z, d.x);
    if (phi < 0.0) {
        phi += TAU;
    }
    let x = min(u32(phi / TAU * f32(SKY_W)), SKY_W - 1u);
    let y = min(u32(theta / PI * f32(SKY_H)), SKY_H - 1u);
    return sky[y * SKY_W + x].xyz;
}

fn occluded(origin: vec3<f32>, dir: vec3<f32>, t_max: f32) -> bool {
    var rq: ray_query;
    // Mask 1: only what casts shadows (gpu.rs; cast_shadow: false parts let
    // the sun and the lights through, as in yugodo).
    rayQueryInitialize(&rq, acc, RayDesc(RAY_FLAG_TERMINATE_ON_FIRST_HIT | RAY_FLAG_FORCE_OPAQUE, 1u, 0.0, t_max, origin, dir));
    rayQueryProceed(&rq);
    return rayQueryGetCommittedIntersection(&rq).kind != RAY_QUERY_INTERSECTION_NONE;
}

fn unpack_rgb(v: vec2<u32>) -> vec3<f32> {
    return vec3<f32>(unpack2x16float(v.x), unpack2x16float(v.y).x);
}

// Sheer curtain cloth (raster.rs `sheer`; instance mask 4, tri_face w = 2 +
// transmission T): shadow rays pass it with the share T x its colour
// (`transmit`), bounce rays see its own light and, weaker, what is behind
// it (`incoming`), and its own texels take the light of both sides
// (`sheer_at`): SHEER_BACK (1 - T) of this side's, SHEER_GLOW T of the far
// side's, so a backlit curtain lights the room. Two layers at most.
const SHEER_BACK: f32 = 0.8;
const SHEER_GLOW: f32 = 0.3;
const SHEER_SKIP: f32 = 0.03;
const SHEER_THICKNESS: f32 = 0.012;

// What a ray finds: kind 0 nothing, 1 a surface (rgb its light; `through`
// what a sheer lets pass, zero for anything else), 2 a back face.
struct Seen {
    kind: u32,
    t: f32,
    light: vec3<f32>,
    through: vec3<f32>,
};

// Atlas texel index of a hit.
fn hit_texel(t: u32, b: vec2<f32>) -> u32 {
    let uv = tri_uv[3u * t] * (1.0 - b.x - b.y) + tri_uv[3u * t + 1u] * b.x + tri_uv[3u * t + 2u] * b.y;
    let x = min(u32(max(uv.x, 0.0)), P.atlas.x - 1u);
    let y = min(u32(max(uv.y, 0.0)), P.atlas.y - 1u);
    return y * P.atlas.x + x;
}

fn look(origin: vec3<f32>, dir: vec3<f32>, mask: u32) -> Seen {
    var rq: ray_query;
    rayQueryInitialize(&rq, acc, RayDesc(RAY_FLAG_FORCE_OPAQUE, mask, 0.0, 1e30, origin, dir));
    rayQueryProceed(&rq);
    let hit = rayQueryGetCommittedIntersection(&rq);
    var s: Seen;
    s.kind = 0u;
    s.t = 1e30;
    s.light = vec3<f32>(0.0);
    s.through = vec3<f32>(0.0);
    if (hit.kind == RAY_QUERY_INTERSECTION_NONE) {
        return s;
    }
    s.t = hit.t;
    // Per-triangle arrays are in instance order (gpu.rs).
    let t = hit.primitive_index + hit.instance_custom_data;
    let face = tri_face[t];
    let sheer = face.w >= 1.5;
    if (!sheer && dot(face.xyz, dir) > 0.0) {
        s.kind = 2u;
        return s;
    }
    s.kind = 1u;
    let i = hit_texel(t, hit.barycentrics);
    let a = unpack4x8unorm(albedo[i]).rgb;
    s.light = a * unpack_rgb(light[i]);
    if ((P.atlas.w & 2u) != 0u) {
        s.light += unpack_rgb(emission[i]);
    }
    if (sheer) {
        s.through = a * clamp(face.w - 2.0, 0.0, 1.0);
    }
    return s;
}

// Nearest sheer up to `t_max`: (distance, 0 none) and what it lets pass.
fn sheer_pass(origin: vec3<f32>, dir: vec3<f32>, t_max: f32) -> vec4<f32> {
    var rq: ray_query;
    rayQueryInitialize(&rq, acc, RayDesc(RAY_FLAG_FORCE_OPAQUE, 4u, 0.0, t_max, origin, dir));
    rayQueryProceed(&rq);
    let hit = rayQueryGetCommittedIntersection(&rq);
    if (hit.kind == RAY_QUERY_INTERSECTION_NONE) {
        return vec4<f32>(1.0, 1.0, 1.0, 0.0);
    }
    let t = hit.primitive_index + hit.instance_custom_data;
    let a = unpack4x8unorm(albedo[hit_texel(t, hit.barycentrics)]).rgb;
    return vec4<f32>(a * clamp(tri_face[t].w - 2.0, 0.0, 1.0), max(hit.t, 1e-6));
}

// How much of a light arrives along a shadow ray: nothing behind a caster,
// each sheer's share through sheer cloth.
fn transmit(origin: vec3<f32>, dir: vec3<f32>, t_max: f32) -> vec3<f32> {
    if (occluded(origin, dir, t_max)) {
        return vec3<f32>(0.0);
    }
    let first = sheer_pass(origin, dir, t_max);
    if (first.w <= 0.0) {
        return vec3<f32>(1.0);
    }
    let skip = first.w + SHEER_SKIP;
    let second = sheer_pass(origin + dir * skip, dir, max(t_max - skip, 0.0));
    return first.rgb * second.rgb;
}

// The transmission of the sheer the surface point `p` (facing `face`) is
// on; below 0 on anything else.
fn sheer_at(p: vec3<f32>, face: vec3<f32>) -> f32 {
    let origin = offset(p, face);
    var rq: ray_query;
    rayQueryInitialize(&rq, acc, RayDesc(RAY_FLAG_FORCE_OPAQUE, 4u, 0.0, length(origin - p) * 3.0, origin, -face));
    rayQueryProceed(&rq);
    let hit = rayQueryGetCommittedIntersection(&rq);
    if (hit.kind == RAY_QUERY_INTERSECTION_NONE) {
        return -1.0;
    }
    return clamp(tri_face[hit.primitive_index + hit.instance_custom_data].w - 2.0, 0.0, 1.0);
}

// How far the last `incoming` ray went (1e30 when it left the scene).
var<private> incoming_t: f32 = 1e30;

// Incoming radiance along a ray; w = 1 when it hit a back face.
fn incoming(origin: vec3<f32>, dir: vec3<f32>) -> vec4<f32> {
    let first = look(origin, dir, 0xFFu);
    incoming_t = first.t;
    if (first.kind == 0u) {
        return vec4<f32>(sky_radiance(dir), 0.0);
    }
    if (first.kind == 2u) {
        return vec4<f32>(0.0, 0.0, 0.0, 1.0);
    }
    var total = first.light;
    if (max(first.through.r, max(first.through.g, first.through.b)) <= 0.0) {
        return vec4<f32>(total, 0.0);
    }
    // Sheer cloth: its own light, and what is behind it.
    var through = first.through;
    var start = origin + dir * (first.t + SHEER_SKIP);
    let second = look(start, dir, 0xFFu);
    if (second.kind == 0u) {
        return vec4<f32>(total + through * sky_radiance(dir), 0.0);
    }
    total += through * second.light;
    if (second.kind == 1u && max(second.through.r, max(second.through.g, second.through.b)) > 0.0) {
        through *= second.through;
        start += dir * (second.t + SHEER_SKIP);
        // (Not a third sheer.)
        let third = look(start, dir, 3u);
        if (third.kind == 0u) {
            total += through * sky_radiance(dir);
        } else {
            total += through * third.light;
        }
    }
    return vec4<f32>(total, 0.0);
}

fn falloff(l: Light, p: vec3<f32>, d: f32) -> f32 {
    var f = 1.0 / max(d * d, 1e-4);
    if (l.direction.w > 0.0) {
        let r = d / l.direction.w;
        let w = clamp(1.0 - r * r * r * r, 0.0, 1.0);
        f *= w * w;
    }
    if (l.position.w > 0.5) {
        let c = dot(normalize(p - l.position.xyz), l.direction.xyz);
        let t = clamp((c - l.cone.y) / max(l.cone.x - l.cone.y, 1e-4), 0.0, 1.0);
        f *= t * t;
    }
    return f;
}

@compute @workgroup_size(64)
fn direct(@builtin(global_invocation_id) id: vec3<u32>) {
    if (id.x >= P.range.y) {
        return;
    }
    let k = P.range.x + id.x;
    var p = item_pos[k].xyz;
    var n = item_normal[k].xyz;
    var face = item_face[k].xyz;
    var rng = pcg(k ^ pcg(0x5eedu ^ pcg(1u)));
    // Sheer cloth: this side (what it scatters back), then the far side
    // (what comes through), in a second round of the loop.
    let sheer = sheer_at(p, face);
    var rounds = P.range.z;
    var weight = 1.0;
    if (sheer >= 0.0) {
        rounds = 2u * P.range.z;
        weight = SHEER_BACK * (1.0 - sheer);
    }
    var origin = offset(p, face);
    var sum = vec3<f32>(0.0);
    for (var s = 0u; s < rounds; s++) {
        if (s == P.range.z) {
            p -= face * SHEER_THICKNESS;
            n = -n;
            face = -face;
            origin = offset(p, face);
            weight = SHEER_GLOW * sheer;
        }
        if ((P.atlas.w & 1u) != 0u) {
            let d = cone_direction(P.sun_dir.xyz, P.sun_dir.w, vec2<f32>(next(&rng), next(&rng)));
            let ndl = dot(n, d);
            if (ndl > 0.0 && dot(face, d) > 0.0) {
                sum += P.sun_color.rgb * (ndl * weight) * transmit(origin, d, 1e30);
            }
        }
        for (var li = 0u; li < P.atlas.z; li++) {
            let l = lights[li];
            let j = cone_direction(vec3<f32>(0.0, 1.0, 0.0), -1.0, vec2<f32>(next(&rng), next(&rng))) * l.color.w * pow(next(&rng), 1.0 / 3.0);
            let to = l.position.xyz + j - origin;
            let dist = length(to);
            if (dist < 1e-4) {
                continue;
            }
            let d = to / dist;
            let ndl = dot(n, d);
            if (ndl > 0.0 && dot(face, d) > 0.0) {
                sum += l.color.rgb * (falloff(l, p, dist) * ndl * weight) * transmit(origin, d, max(dist - l.cone.z, 0.0));
            }
        }
    }
    out[k] = vec4<f32>(sum / (f32(max(P.range.z, 1u)) * PI), 1.0);
}

@compute @workgroup_size(64)
fn gather(@builtin(global_invocation_id) id: vec3<u32>) {
    if (id.x >= P.range.y) {
        return;
    }
    let k = P.range.x + id.x;
    var p = item_pos[k].xyz;
    var n = item_normal[k].xyz;
    var face = item_face[k].xyz;
    var rng = pcg(k ^ pcg(P.range.w ^ pcg(2u)));
    // Sheer cloth: both sides, as in `direct`.
    let sheer = sheer_at(p, face);
    var rounds = P.range.z;
    var weight = 1.0;
    if (sheer >= 0.0) {
        rounds = 2u * P.range.z;
        weight = SHEER_BACK * (1.0 - sheer);
    }
    var origin = offset(p, face);
    var sum = vec3<f32>(0.0);
    var back = 0.0;
    for (var s = 0u; s < rounds; s++) {
        if (s == P.range.z) {
            p -= face * SHEER_THICKNESS;
            n = -n;
            face = -face;
            origin = offset(p, face);
            weight = SHEER_GLOW * sheer;
        }
        var d = cosine_direction(n, vec2<f32>(next(&rng), next(&rng)));
        if (dot(d, face) <= 0.0) {
            d = normalize(d - face * (2.0 * dot(d, face)));
        }
        let l = incoming(origin, d);
        sum += l.rgb * weight;
        if (s < P.range.z) {
            back += l.w;
        }
    }
    let count = f32(max(P.range.z, 1u));
    out[k] = vec4<f32>(sum / count, back / count);
}

fn sh_basis(d: vec3<f32>) -> array<f32, 9> {
    return array<f32, 9>(
        0.282095,
        0.488603 * d.y,
        0.488603 * d.z,
        0.488603 * d.x,
        1.092548 * d.x * d.y,
        1.092548 * d.y * d.z,
        0.315392 * (3.0 * d.z * d.z - 1.0),
        1.092548 * d.x * d.z,
        0.546274 * (d.x * d.x - d.y * d.y),
    );
}

fn quat_rotate(q: vec4<f32>, v: vec3<f32>) -> vec3<f32> {
    let t = 2.0 * cross(q.xyz, v);
    return v + q.w * t + cross(q.xyz, t);
}

// Vec4 per probe in `out`: 9 SH, 1 visibility, 32 depth map.
const PROBE_STRIDE: u32 = 42u;

// Octahedral texel of a unit direction (probes.rs `oct_texel`).
fn oct_texel(d: vec3<f32>) -> u32 {
    var p = d.xy / max(abs(d.x) + abs(d.y) + abs(d.z), 1e-12);
    if (d.z < 0.0) {
        p = (vec2<f32>(1.0) - abs(p.yx)) * select(vec2<f32>(-1.0), vec2<f32>(1.0), p >= vec2<f32>(0.0));
    }
    let t = (p * 0.5 + 0.5) * 8.0;
    let x = min(u32(max(t.x, 0.0)), 7u);
    let y = min(u32(max(t.y, 0.0)), 7u);
    return y * 8u + x;
}

// One probe per invocation; out holds PROBE_STRIDE vec4 per probe: 9 radiance SH
// coefficients (rgb), then (sun visibility, back-face fraction, -, -),
// then the visibility map (probes.rs `RawProbe::depth`): 64 octahedral
// texels of (mean, mean square) ray length, two per vec4. Flag 4 of
// P.atlas.w leaves out the lights' direct light.
@compute @workgroup_size(64)
fn probes(@builtin(global_invocation_id) id: vec3<u32>) {
    if (id.x >= P.range.y) {
        return;
    }
    let k = P.range.x + id.x;
    let p = item_pos[k].xyz;
    // Random rotation of the Fibonacci sphere, passed in item_normal.
    let rot = item_normal[k];
    let rays = P.range.z;
    var c: array<vec3<f32>, 9>;
    for (var i = 0u; i < 9u; i++) {
        c[i] = vec3<f32>(0.0);
    }
    var back = 0.0;
    // Visibility: per octahedral texel (8 x 8, probes.rs `oct_texel`) the
    // ray count here, the sums of t and t² in the output (then averaged).
    let base = PROBE_STRIDE * k + 10u;
    var count: array<f32, 64>;
    for (var a = 0u; a < 64u; a++) {
        count[a] = 0.0;
    }
    for (var a = 0u; a < 32u; a++) {
        out[base + a] = vec4<f32>(0.0);
    }
    let far = max(P.sun_color.w, 1e-3);
    let w = 4.0 * PI / f32(max(rays, 1u));
    for (var r = 0u; r < rays; r++) {
        let z = 1.0 - (2.0 * f32(r) + 1.0) / f32(rays);
        let rad = sqrt(max(0.0, 1.0 - z * z));
        let phi = 2.3999632 * f32(r);
        let d = quat_rotate(rot, vec3<f32>(rad * cos(phi), z, rad * sin(phi)));
        let l = incoming(p, d);
        back += l.w;
        // Firefly clamp (BakeSettings::probe_ray_clamp, bits in range.w).
        var lr = l.rgb;
        let cap = bitcast<f32>(P.range.w);
        let peak = max(lr.r, max(lr.g, lr.b));
        if (cap > 0.0 && peak > cap) {
            lr *= cap / peak;
        }
        let b = sh_basis(d);
        for (var i = 0u; i < 9u; i++) {
            c[i] += lr * (b[i] * w);
        }
        let t = min(incoming_t, far);
        let texel = oct_texel(d);
        count[texel] += 1.0;
        let at = base + texel / 2u;
        if ((texel & 1u) == 0u) {
            out[at] += vec4<f32>(t, t * t, 0.0, 0.0);
        } else {
            out[at] += vec4<f32>(0.0, 0.0, t, t * t);
        }
    }
    // Means; -1 where no ray went (probes.rs `fill_depth` fills them).
    for (var a = 0u; a < 32u; a++) {
        let s = out[base + a];
        let n0 = count[2u * a];
        let n1 = count[2u * a + 1u];
        out[base + a] = vec4<f32>(
            select(vec2<f32>(-1.0), s.xy / max(n0, 1.0), n0 > 0.0),
            select(vec2<f32>(-1.0), s.zw / max(n1, 1.0), n1 > 0.0),
        );
    }    let light_count = select(P.atlas.z, 0u, (P.atlas.w & 4u) != 0u);
    for (var li = 0u; li < light_count; li++) {
        let l = lights[li];
        let to = l.position.xyz - p;
        let dist = length(to);
        if (dist < 1e-4) {
            continue;
        }
        let d = to / dist;
        let passes = transmit(p, d, max(dist - l.cone.z, 0.0));
        if (max(passes.r, max(passes.g, passes.b)) > 0.0) {
            let e = l.color.rgb * falloff(l, p, dist) * passes;
            let b = sh_basis(d);
            for (var i = 0u; i < 9u; i++) {
                c[i] += e * b[i];
            }
        }
    }
    var vis = 0.0;
    if ((P.atlas.w & 1u) != 0u) {
        var rng = pcg(k ^ pcg(0x9e37u ^ pcg(3u)));
        for (var s = 0u; s < 64u; s++) {
            let d = cone_direction(P.sun_dir.xyz, P.sun_dir.w, vec2<f32>(next(&rng), next(&rng)));
            vis += dot(transmit(p, d, 1e30), vec3<f32>(0.2126, 0.7152, 0.0722));
        }
        vis /= 64.0;
    }
    for (var i = 0u; i < 9u; i++) {
        out[PROBE_STRIDE * k + i] = vec4<f32>(c[i], 0.0);
    }
    out[PROBE_STRIDE * k + 9u] = vec4<f32>(vis, back / f32(max(rays, 1u)), 0.0, 0.0);
}
