// Screen-space ambient occlusion and bounced light (see screen_gi.rs).
//
// Three compute passes at half resolution, after the scene pass:
//   cs_depth   – linear view depth of sample 0 of every other pixel
//   cs_gtao    – GTAO (Jimenez et al. 2016, as in Intel's XeGTAO) with
//                horizon-based indirect light: when a sample raises the
//                horizon, the arc it newly hides lights the pixel with that
//                sample's colour (Mayaux 2018, "HBIL")
//   cs_resolve – depth-aware 3x3 filter, then blended with last frame's
//                result reprojected (temporal accumulation)
// Output rgb: incoming light averaged over the hemisphere (cosine-weighted,
// irradiance / pi, scene-linear), a: visibility (1 = open).

struct Gi {
    inv_proj: mat4x4<f32>,
    inv_view: mat4x4<f32>,
    prev_view_proj: mat4x4<f32>,
    prev_view: mat4x4<f32>,
    // full width, full height, half width, half height
    size: vec4<f32>,
    // radius (m), frame index, history usable (1/0), bounced light on (1/0)
    a: vec4<f32>,
    // projection y scale (proj[1][1]), largest radius (half pixels),
    // bounced light's reach (m), -
    b: vec4<f32>,
    // Characters' and the pet's body parts as capsules: one end and the
    // radius (caps_a), the other end (caps_b); c.x how many; c.y 1 when the baked irradiance
    // volume is the indirect light (it holds the room-scale occlusion); c.z 1
    // when the baked AO field is in (it does too).
    caps_a: array<vec4<f32>, 48>,
    caps_b: array<vec4<f32>, 48>,
    c: vec4<f32>,
};

const PI: f32 = 3.14159265;
const SLICES: u32 = 2u;
const STEPS: u32 = 8u;

@group(0) @binding(0) var<uniform> gi: Gi;

// ---- cs_depth ---------------------------------------------------------

//DEPTH_DECL
@group(0) @binding(2) var depth_out: texture_storage_2d<r32float, write>;

fn view_ray(uv: vec2<f32>) -> vec3<f32> {
    let ndc = vec2<f32>(uv.x * 2.0 - 1.0, 1.0 - uv.y * 2.0);
    // Reverse-Z: depth 1 is the near plane.
    let r = gi.inv_proj * vec4<f32>(ndc, 1.0, 1.0);
    return r.xyz / r.w;
}

// View-space position (right-handed, looking down -z) at `uv`, `z` metres
// in front of the camera.
fn view_pos(uv: vec2<f32>, z: f32) -> vec3<f32> {
    let dir = view_ray(uv);
    return dir * (z / max(-dir.z, 1e-6));
}

@compute @workgroup_size(8, 8)
fn cs_depth(@builtin(global_invocation_id) id: vec3<u32>) {
    let hsize = vec2<u32>(gi.size.zw);
    if id.x >= hsize.x || id.y >= hsize.y {
        return;
    }
    let full = vec2<i32>(gi.size.xy);
    let at = min(vec2<i32>(id.xy) * 2, full - 1);
    let d = DEPTH_LOAD(at);
    var z = 0.0;
    if d > 0.0 {
        let uv = (vec2<f32>(at) + 0.5) / gi.size.xy;
        let ndc = vec2<f32>(uv.x * 2.0 - 1.0, 1.0 - uv.y * 2.0);
        let p = gi.inv_proj * vec4<f32>(ndc, d, 1.0);
        z = -p.z / p.w;
    }
    textureStore(depth_out, vec2<i32>(id.xy), vec4<f32>(z, 0.0, 0.0, 0.0));
}

// ---- cs_gtao ----------------------------------------------------------

@group(0) @binding(3) var depth_half: texture_2d<f32>;
@group(0) @binding(4) var hdr: texture_2d<f32>;
@group(0) @binding(5) var hdr_sampler: sampler;
@group(0) @binding(6) var raw_out: texture_storage_2d<rgba16float, write>;

fn half_uv(p: vec2<i32>) -> vec2<f32> {
    // Half pixel p holds full pixel 2p.
    return (vec2<f32>(p * 2) + 0.5) / gi.size.xy;
}

fn half_z(p: vec2<i32>) -> f32 {
    let c = clamp(p, vec2<i32>(0), vec2<i32>(gi.size.zw) - 1);
    return textureLoad(depth_half, c, 0).r;
}

// Interleaved gradient noise (Jimenez 2014), 0..1.
fn ign(p: vec2<f32>) -> f32 {
    return fract(52.9829189 * fract(dot(p, vec2<f32>(0.06711056, 0.00583715))));
}

// Cosine-weighted visibility of the arc from the view vector to horizon
// angle h, in a slice whose projected normal is at angle n.
fn arc(h: f32, n: f32, cos_n: f32, sin_n: f32) -> f32 {
    return (cos_n + 2.0 * h * sin_n - cos(2.0 * h - n)) * 0.25;
}

// View-space normal at half pixel `p` from neighbours `step` texels away
// (on each axis the side closer in depth, so edges do not bend it).
fn gtao_normal(p: vec2<i32>, z: f32, pos: vec3<f32>, step: i32) -> vec3<f32> {
    let ox = vec2<i32>(step, 0);
    let oy = vec2<i32>(0, step);
    let zl = half_z(p - ox);
    let zr = half_z(p + ox);
    let zu = half_z(p - oy);
    let zd = half_z(p + oy);
    let far = 1e9;
    let dl = select(far, abs(zl - z), zl > 0.0);
    let dr = select(far, abs(zr - z), zr > 0.0);
    let du = select(far, abs(zu - z), zu > 0.0);
    let dd = select(far, abs(zd - z), zd > 0.0);
    var dx: vec3<f32>;
    if dr < dl {
        dx = view_pos(half_uv(p + ox), zr) - pos;
    } else {
        dx = pos - view_pos(half_uv(p - ox), max(zl, 1e-4));
    }
    var dy: vec3<f32>;
    if dd < du {
        dy = view_pos(half_uv(p + oy), zd) - pos;
    } else {
        dy = pos - view_pos(half_uv(p - oy), max(zu, 1e-4));
    }
    let v = normalize(-pos);
    var nrm = cross(dx, dy);
    if dot(nrm, nrm) < 1e-20 {
        return v;
    }
    nrm = normalize(nrm);
    return select(nrm, -nrm, dot(nrm, v) < 0.0);
}

// Contact occlusion reach (m): the tight term under legs, feet, books.
const CONTACT_RADIUS: f32 = 0.15;
const CONTACT_STEPS: u32 = 4u;

@compute @workgroup_size(8, 8)
fn cs_gtao(@builtin(global_invocation_id) id: vec3<u32>) {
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
    let v = normalize(-pos);
    // The normal over four texels when it roughly agrees with the one over
    // one: a plank seam (3 mm) or a plank's bevel bends the short one, and a bent normal alone draws
    // a line of occlusion along every seam.
    let near_n = gtao_normal(p, z, pos, 1);
    let wide_n = gtao_normal(p, z, pos, 4);
    let nrm = select(near_n, wide_n, dot(near_n, wide_n) > 0.5);

    let radius = gi.a.x;
    let falloff_range = 0.615 * radius;
    let px_per_m = gi.b.x * gi.size.y * 0.25 / z;
    // Radius in half pixels at this depth: the room term and the contact term.
    let radius_px = clamp(radius * px_per_m, 1.0, gi.b.y);
    let contact_px = clamp(CONTACT_RADIUS * px_per_m, 1.0, gi.b.y);
    // The bounced light reaches further than the occlusion (a lit floor
    // patch lights the wall next to it): its own samples, only when on.
    let reach = max(gi.b.z, radius);
    let reach_falloff = 0.615 * reach;
    let reach_px = clamp(reach * px_per_m, 1.0, gi.b.y);
    // A fixed 4x4 interleaved pattern (no per-frame noise): every 4x4 block
    // covers 16 slice directions and step offsets, and the 5x5 filter of
    // cs_resolve averages them, so the result is stable without history.
    let cell = vec2<u32>(u32(p.x) & 3u, u32(p.y) & 3u);
    let bayer = array<f32, 16>(0.0, 8.0, 2.0, 10.0, 12.0, 4.0, 14.0, 6.0, 3.0, 11.0, 1.0, 9.0, 15.0, 7.0, 13.0, 5.0);
    // Rotated every frame (R1 sequence): the history averages many more
    // directions than one 4x4 block holds, so the spatial filters can stay
    // small and the AO keeps the geometry's detail.
    let frame_shift = fract(gi.a.y * 0.6180339887);
    let noise_slice = fract((bayer[cell.y * 4u + cell.x] + 0.5) / 16.0 + frame_shift);
    let noise_step = fract(noise_slice * 4.0 + 0.125 + gi.a.y * 0.7548776662);
    let bounce = gi.a.w > 0.5;

    var visibility = 0.0;
    var contact = 0.0;
    // What the same slices give with nothing in the way: the result is
    // divided by it, so an open surface is exactly 1 whatever its normal
    // (a normal bent by a plank seam or bevel no longer reads as occlusion).
    var open = 0.0;
    var light = vec3<f32>(0.0);
    for (var s = 0u; s < SLICES; s++) {
        let phi = (f32(s) + noise_slice) / f32(SLICES) * PI;
        let dir = vec3<f32>(cos(phi), sin(phi), 0.0);
        // Screen pixels point down; view y points up.
        let omega = vec2<f32>(dir.x, -dir.y);
        let ortho = dir - dot(dir, v) * v;
        let axis = normalize(cross(ortho, v));
        let proj_n = nrm - axis * dot(nrm, axis);
        let proj_len = length(proj_n);
        let cos_n = clamp(dot(proj_n, v) / max(proj_len, 1e-6), 0.0, 1.0);
        let n = sign(dot(ortho, proj_n)) * acos(cos_n);
        let sin_n = sin(n);
        let low0 = cos(n + PI * 0.5);
        let low1 = cos(n - PI * 0.5);
        var hc0 = low0;
        var hc1 = low1;
        var cc0 = low0;
        var cc1 = low1;
        for (var side = 0u; side < 2u; side++) {
            let towards = select(-1.0, 1.0, side == 0u);
            let low = select(low1, low0, side == 0u);
            // Room horizon (all samples) and contact horizon (the close ones).
            var hc = low;
            var cc = low;
            for (var j = 0u; j < CONTACT_STEPS + STEPS; j++) {
                let close = j < CONTACT_STEPS;
                var offset: f32;
                if close {
                    offset = max((f32(j) + noise_step) / f32(CONTACT_STEPS) * contact_px, f32(j) * 0.5 + 1.0);
                } else {
                    var t = (f32(j - CONTACT_STEPS) + noise_step) / f32(STEPS);
                    t = t * t;
                    offset = max(t * radius_px, contact_px + f32(j - CONTACT_STEPS) + 1.0);
                }
                let sp = vec2<i32>(round(vec2<f32>(p) + omega * offset * towards));
                if sp.x < 0 || sp.y < 0 || sp.x >= hsize.x || sp.y >= hsize.y {
                    break;
                }
                let zs = textureLoad(depth_half, sp, 0).r;
                if zs <= 0.0 {
                    continue;
                }
                let delta = view_pos(half_uv(sp), zs) - pos;
                let dist = length(delta);
                if dist < 1e-5 {
                    continue;
                }
                // Only steps of a few millimetres (depth noise, a bevel) are
                // not occluders. Radiator slats, books and a rug's edge are:
                // the ray-traced reference shows them (tests/ao_reference.rs;
                // the old 1-3 cm threshold left the AO 0.03 too light).
                let rise = dot(delta, nrm);
                let solid = smoothstep(0.002 + 0.0005 * z, 0.006 + 0.001 * z, rise);
                let cos_h = dot(delta, v) / dist;
                let shc = mix(low, cos_h, clamp((radius - dist) / falloff_range, 0.0, 1.0) * solid);
                hc = max(hc, shc);
                if close {
                    let scc = mix(low, cos_h, clamp((CONTACT_RADIUS * 1.5 - dist) / CONTACT_RADIUS, 0.0, 1.0) * solid);
                    cc = max(cc, scc);
                }
            }
            if bounce {
                // Bounced light over its own, longer reach.
                var hb = low;
                for (var j = 0u; j < STEPS; j++) {
                    var t = (f32(j) + noise_step) / f32(STEPS);
                    t = t * t;
                    let offset = max(t * reach_px, f32(j) + 1.0);
                    let sp = vec2<i32>(round(vec2<f32>(p) + omega * offset * towards));
                    if sp.x < 0 || sp.y < 0 || sp.x >= hsize.x || sp.y >= hsize.y {
                        break;
                    }
                    let zs = textureLoad(depth_half, sp, 0).r;
                    if zs <= 0.0 {
                        continue;
                    }
                    let delta = view_pos(half_uv(sp), zs) - pos;
                    let dist = length(delta);
                    if dist < 1e-5 {
                        continue;
                    }
                    let sb = mix(low, dot(delta, v) / dist, clamp((reach - dist) / reach_falloff, 0.0, 1.0));
                    if sb > hb {
                        // The arc this sample hides now sends its colour.
                        let h_old = towards * acos(clamp(hb, -1.0, 1.0));
                        let h_new = towards * acos(clamp(sb, -1.0, 1.0));
                        let hidden = abs(arc(h_old, n, cos_n, sin_n) - arc(h_new, n, cos_n, sin_n));
                        let uv = (vec2<f32>(sp * 2) + 1.0) / gi.size.xy;
                        let c = min(textureSampleLevel(hdr, hdr_sampler, uv, 0.0).rgb, vec3<f32>(16.0));
                        light += c * hidden * proj_len;
                        hb = sb;
                    }
                }
            }
            if side == 0u {
                hc0 = hc;
                cc0 = cc;
            } else {
                hc1 = hc;
                cc1 = cc;
            }
        }
        visibility += proj_len * (arc(-acos(clamp(hc1, -1.0, 1.0)), n, cos_n, sin_n) + arc(acos(clamp(hc0, -1.0, 1.0)), n, cos_n, sin_n));
        open += proj_len * (arc(-acos(clamp(low1, -1.0, 1.0)), n, cos_n, sin_n) + arc(acos(clamp(low0, -1.0, 1.0)), n, cos_n, sin_n));
        contact += proj_len * (arc(-acos(clamp(cc1, -1.0, 1.0)), n, cos_n, sin_n) + arc(acos(clamp(cc0, -1.0, 1.0)), n, cos_n, sin_n));
    }
    visibility = clamp(visibility / max(open, 1e-4), 0.0, 1.0);
    contact = clamp(contact / max(open, 1e-4), 0.0, 1.0);
    // The room term and the contact term at full strength (a softer room
    // term and a 20 % weaker contact term left the AO 0.03 lighter than the
    // ray-traced reference): under a chair leg, at a book's foot, where the
    // floor meets the sofa.
    let contact_term = contact;
    if gi.c.y > 0.5 || gi.c.z > 0.5 {
        // The baked irradiance volume (c.y) or the baked AO field (c.z,
        // bake::ao_field) already holds the room-scale occlusion (furniture,
        // corners): only what they cannot resolve, the contact term (a
        // room term on top darkened twice: -0.05 against the reference).
        visibility = contact_term;
    } else {
        visibility = min(visibility, contact_term);
    }
    light = light / f32(SLICES);
    textureStore(raw_out, p, vec4<f32>(light, visibility));
}

// ---- cs_resolve -------------------------------------------------------

// View-space normal of the surface at half pixel `p` from its neighbours
// (on each axis the side closer in depth, so edges do not bend it).
fn gi_plane_normal(p: vec2<i32>, z: f32, pos: vec3<f32>) -> vec3<f32> {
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
        return v;
    }
    nrm = normalize(nrm);
    return select(nrm, -nrm, dot(nrm, v) < 0.0);
}

@group(0) @binding(7) var raw_in: texture_2d<f32>;
@group(0) @binding(8) var prev_depth: texture_2d<f32>;
@group(0) @binding(9) var history_in: texture_2d<f32>;
@group(0) @binding(10) var history_out: texture_storage_2d<rgba16float, write>;

// Share of last frame's result kept where it is still valid.
const HISTORY: f32 = 0.88;

// YCoCg (rgb) and visibility (a), for the history clamp.
fn gi_ycocg(c: vec4<f32>) -> vec4<f32> {
    return vec4<f32>(
        0.25 * c.r + 0.5 * c.g + 0.25 * c.b,
        0.5 * c.r - 0.5 * c.b,
        -0.25 * c.r + 0.5 * c.g - 0.25 * c.b,
        c.a,
    );
}

fn gi_from_ycocg(c: vec4<f32>) -> vec4<f32> {
    return vec4<f32>(c.x + c.y - c.z, c.x + c.z, c.x - c.y - c.z, c.w);
}

@compute @workgroup_size(8, 8)
fn cs_resolve(@builtin(global_invocation_id) id: vec3<u32>) {
    let hsize = vec2<i32>(gi.size.zw);
    let p = vec2<i32>(id.xy);
    if p.x >= hsize.x || p.y >= hsize.y {
        return;
    }
    let z = half_z(p);
    if z <= 0.0 {
        textureStore(history_out, p, vec4<f32>(0.0, 0.0, 0.0, 1.0));
        return;
    }
    // Plane-aware 3x3 (ray-traced, one noisy ray per pixel: 5x5): a
    // neighbour counts by how far it is from this pixel's surface plane, so
    // a floor seen at a grazing angle is not cut into bands by its own depth
    // slope, and light does not bleed round a corner (floor into wall).
    let traced = gi.b.w > 0.5;
    let reach = 2;
    let stride = 1;
    let centre = view_pos(half_uv(p), z);
    let plane_n = gi_plane_normal(p, z, centre);
    // Fireflies: no sample brighter than 4x the neighbourhood's mean.
    var lum_sum = 0.0;
    for (var y = -reach; y <= reach; y++) {
        for (var x = -reach; x <= reach; x++) {
            let q = clamp(p + vec2<i32>(x, y), vec2<i32>(0), hsize - 1);
            lum_sum += dot(textureLoad(raw_in, q, 0).rgb, vec3<f32>(0.2126, 0.7152, 0.0722));
        }
    }
    let lum_cap = 4.0 * lum_sum / 25.0 + 1e-4;
    var sum = vec4<f32>(0.0);
    var weights = 0.0;
    // Mean and spread of the neighbourhood (YCoCg + visibility), to clamp
    // the history: a lit spot that moved away (a character walking past the
    // window) is not kept for dozens of frames (no trails).
    var m1 = vec4<f32>(0.0);
    var m2 = vec4<f32>(0.0);
    // The traced occlusion over the inner 3x3 only: its rays rotate every
    // frame, so the history averages them; the 5x5 blurred contact lines
    // away (tests/ao_reference.rs: no spatial filter at all measured best,
    // 3x3 keeps the moving camera from crawling).
    var vis_near = 0.0;
    var w_near = 0.0;
    let tolerance = 0.01 * z + 0.02;
    for (var y = -reach; y <= reach; y++) {
        for (var x = -reach; x <= reach; x++) {
            let q = clamp(p + vec2<i32>(x, y) * stride, vec2<i32>(0), hsize - 1);
            let zq = textureLoad(depth_half, q, 0).r;
            let off_plane = abs(dot(view_pos(half_uv(q), max(zq, 1e-4)) - centre, plane_n));
            let w = select(0.0, max(1.0 - off_plane / tolerance, 0.0), zq > 0.0);
            var raw = textureLoad(raw_in, q, 0);
            let lum = dot(raw.rgb, vec3<f32>(0.2126, 0.7152, 0.0722));
            raw = vec4<f32>(raw.rgb * min(1.0, lum_cap / max(lum, 1e-6)), raw.a);
            sum += raw * w;
            weights += w;
            if abs(x) <= 1 && abs(y) <= 1 {
                vis_near += raw.a * w;
                w_near += w;
            }
            let c = gi_ycocg(raw);
            m1 += c * w;
            m2 += c * c * w;
        }
    }
    var current = sum / max(weights, 1e-5);
    if traced && w_near > 1e-5 {
        current.a = vis_near / w_near;
    }
    if gi.a.z > 0.5 {
        // Where this point was last frame.
        let world = gi.inv_view * vec4<f32>(view_pos(half_uv(p), z), 1.0);
        let clip = gi.prev_view_proj * world;
        if clip.w > 1e-4 {
            let ndc = clip.xy / clip.w;
            let uv = vec2<f32>(ndc.x * 0.5 + 0.5, 0.5 - ndc.y * 0.5);
            let expected = -(gi.prev_view * world).z;
            let hp = uv * gi.size.xy * 0.5 - 0.25;
            let base = floor(hp);
            let f = hp - base;
            // Within a third of a texel of one (a still camera, the TAA's
            // sub-pixel jitter): that texel alone. Bilinear every frame
            // blurred the history a little more each time, until contact
            // lines were gone (tests/ao_reference.rs).
            let nearest = vec2<i32>(round(hp));
            let snap = all(abs(hp - round(hp)) < vec2<f32>(0.35));
            var hist = vec4<f32>(0.0);
            var hw = 0.0;
            for (var k = 0; k < 4; k++) {
                let off = vec2<i32>(k & 1, k >> 1u);
                let q = vec2<i32>(base) + off;
                if q.x < 0 || q.y < 0 || q.x >= hsize.x || q.y >= hsize.y {
                    continue;
                }
                var bw = select(1.0 - f.x, f.x, off.x == 1) * select(1.0 - f.y, f.y, off.y == 1);
                if snap {
                    bw = select(0.0, 1.0, all(q == nearest));
                }
                let zq = textureLoad(prev_depth, q, 0).r;
                if zq > 0.0 && abs(zq - expected) < 0.03 * expected + 0.02 {
                    hist += textureLoad(history_in, q, 0) * (bw + 1e-3);
                    hw += bw + 1e-3;
                }
            }
            if hw > 0.05 {
                var keep = HISTORY;
                if traced {
                    // Longer history where it is dim (window bounce in the
                    // room's depth), shorter where it is bright.
                    let bright = dot(current.rgb, vec3<f32>(0.2126, 0.7152, 0.0722));
                    keep = mix(0.97, 0.92, clamp(bright * 4.0, 0.0, 1.0));
                }
                // Still (this point is where it was, within a tenth of a
                // pixel): keep averaging, about the last 64 frames.
                let moved = length(hp - (vec2<f32>(p) + 0.0));
                if moved < 0.1 {
                    keep = max(keep, 1.0 - 1.0 / 64.0);
                }
                // Variance clamp (1.5 sigma; a little more when traced: one
                // noisy ray per pixel).
                let mean = m1 / max(weights, 1e-5);
                let sigma = sqrt(max(m2 / max(weights, 1e-5) - mean * mean, vec4<f32>(0.0)));
                let k = select(1.5, 2.5, traced);
                let held = gi_from_ycocg(clamp(gi_ycocg(hist / hw), mean - sigma * k, mean + sigma * k));
                current = mix(current, held, keep);
            }
        }
    }
    textureStore(history_out, p, current);
}

// ---- cs_atrous* -------------------------------------------------------
// Edge-stopping wavelet filter (a-trous, B3 spline 5x5, steps 1, 2, 4) on
// the accumulated light after cs_resolve: bounced light is low-frequency,
// so it is blurred wide, but only along the surface (a neighbour counts by
// its distance from this pixel's plane: no bleeding round corners or onto
// a chair in front of the wall). The light is irradiance, not yet times
// the albedo, so textures stay sharp. Visibility (a) is kept as it is.

@group(0) @binding(14) var atrous_in: texture_2d<f32>;
@group(0) @binding(15) var atrous_out: texture_storage_2d<rgba16float, write>;

fn atrous(p: vec2<i32>, step: i32) {
    let hsize = vec2<i32>(gi.size.zw);
    if p.x >= hsize.x || p.y >= hsize.y {
        return;
    }
    let mid = textureLoad(atrous_in, p, 0);
    let z = half_z(p);
    if z <= 0.0 {
        textureStore(atrous_out, p, mid);
        return;
    }
    let centre = view_pos(half_uv(p), z);
    let plane_n = gi_plane_normal(p, z, centre);
    let tolerance = 0.01 * z + 0.02 + 0.01 * f32(step);
    let kernel = array<f32, 3>(0.375, 0.25, 0.0625);
    var sum = vec3<f32>(0.0);
    var weights = 0.0;
    // Visibility only in the first, finest pass (it carries contact detail).
    var vis = 0.0;
    for (var y = -2; y <= 2; y++) {
        for (var x = -2; x <= 2; x++) {
            let q = p + vec2<i32>(x, y) * step;
            if q.x < 0 || q.y < 0 || q.x >= hsize.x || q.y >= hsize.y {
                continue;
            }
            let zq = textureLoad(depth_half, q, 0).r;
            if zq <= 0.0 {
                continue;
            }
            let off_plane = abs(dot(view_pos(half_uv(q), zq) - centre, plane_n));
            let w = kernel[abs(x)] * kernel[abs(y)] * max(1.0 - off_plane / tolerance, 0.0);
            let t = textureLoad(atrous_in, q, 0);
            sum += t.rgb * w;
            vis += t.a * w;
            weights += w;
        }
    }
    // Visibility is not blurred again here: cs_resolve's 5x5 already
    // averages the sample pattern, and a second pass erased the contact
    // detail (tests/ao_reference.rs).
    var a = mid.a;
    _ = vis;
    if step == 4 {
        // The characters' contact occlusion, analytic (no noise): each
        // capsule as the sphere at its nearest point (cosine-weighted solid
        // angle), so feet darken the floor and a seated character the sofa.
        let world = (gi.inv_view * vec4<f32>(centre, 1.0)).xyz;
        let wn = normalize((gi.inv_view * vec4<f32>(plane_n, 0.0)).xyz);
        a = min(a, capsule_visibility(world, wn));
    }
    textureStore(atrous_out, p, vec4<f32>(select(mid.rgb, sum / weights, weights > 1e-5), a));
}

// How much of the sky the characters' capsules leave to `p` (normal `n`).
fn capsule_visibility(p: vec3<f32>, n: vec3<f32>) -> f32 {
    var vis = 1.0;
    let count = min(u32(gi.c.x + 0.5), 48u);
    for (var i = 0u; i < count; i++) {
        let a = gi.caps_a[i].xyz;
        let r = gi.caps_a[i].w;
        let ab = gi.caps_b[i].xyz - a;
        // The nearest point of the segment (oriented: a lying cat, a thigh
        // on a seat).
        let t = clamp(dot(p - a, ab) / max(dot(ab, ab), 1e-8), 0.0, 1.0);
        let d = a + ab * t - p;
        let dist = length(d);
        if dist > r * 6.0 {
            // Too far to darken anything (the term is below 5 %).
            continue;
        }
        if dist <= r * 1.02 {
            // Inside it: the character's own pixels (not darkened here).
            continue;
        }
        let towards = dot(n, d / dist);
        // Cosine-weighted solid angle of a sphere (r / dist)^2 * cos,
        // a little wider so a foot's shadow reaches past its sole.
        let k = r / dist;
        // Faded out between 3 and 6 radii (no ring where the term is cut).
        let occ = clamp(towards * 0.5 + 0.5, 0.0, 1.0) * clamp(towards + 0.25, 0.0, 1.25) * k * k * 1.6
            * (1.0 - smoothstep(r * 3.0, r * 6.0, dist));
        // The strongest part counts (overlapping parts of one body would
        // darken twice as a product).
        vis = min(vis, 1.0 - clamp(occ, 0.0, 0.85));
    }
    return vis;
}

@compute @workgroup_size(8, 8)
fn cs_atrous1(@builtin(global_invocation_id) id: vec3<u32>) {
    atrous(vec2<i32>(id.xy), 1);
}

@compute @workgroup_size(8, 8)
fn cs_atrous2(@builtin(global_invocation_id) id: vec3<u32>) {
    atrous(vec2<i32>(id.xy), 2);
}

@compute @workgroup_size(8, 8)
fn cs_atrous4(@builtin(global_invocation_id) id: vec3<u32>) {
    atrous(vec2<i32>(id.xy), 4);
}


// ---- full-resolution traced occlusion ----------------------------------
// With ray query and the occlusion traced alone (rt_gi.wgsl `cs_rtao_full`),
// the occlusion runs at full resolution: at half, a contact line one pixel
// wide could not exist, and the edges were half of the error against the
// reference (tests/ao_reference.rs). These passes use the layouts above
// with full-size textures bound: `depth_out` / `depth_half` hold the full
// resolution linear depth, `raw_in` the traced visibility, the history its
// accumulation (r: visibility, g: linear depth, for the lookup's depth test).

@compute @workgroup_size(8, 8)
fn cs_depth_full(@builtin(global_invocation_id) id: vec3<u32>) {
    let full = vec2<i32>(gi.size.xy);
    let at = vec2<i32>(id.xy);
    if at.x >= full.x || at.y >= full.y {
        return;
    }
    let d = DEPTH_LOAD(at);
    var z = 0.0;
    if d > 0.0 {
        let uv = (vec2<f32>(at) + 0.5) / gi.size.xy;
        let ndc = vec2<f32>(uv.x * 2.0 - 1.0, 1.0 - uv.y * 2.0);
        let p = gi.inv_proj * vec4<f32>(ndc, d, 1.0);
        z = -p.z / p.w;
    }
    textureStore(depth_out, at, vec4<f32>(z, 0.0, 0.0, 0.0));
}

fn full_uv(p: vec2<i32>) -> vec2<f32> {
    return (vec2<f32>(p) + 0.5) / gi.size.xy;
}

fn full_z(p: vec2<i32>) -> f32 {
    let c = clamp(p, vec2<i32>(0), vec2<i32>(gi.size.xy) - 1);
    return textureLoad(depth_half, c, 0).r;
}

// Surface normal (view space) at full-resolution pixel `p` from the
// neighbours closer in depth.
fn full_plane_normal(p: vec2<i32>, z: f32, pos: vec3<f32>) -> vec3<f32> {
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
        return v;
    }
    nrm = normalize(nrm);
    return select(nrm, -nrm, dot(nrm, v) < 0.0);
}

// Plane-aware 3x3 of the traced visibility, then this point's history
// (nearest texel, no bilinear: it blurred a little more every frame),
// clamped to the neighbourhood's spread.
@compute @workgroup_size(8, 8)
fn cs_resolve_ao(@builtin(global_invocation_id) id: vec3<u32>) {
    let size = vec2<i32>(gi.size.xy);
    let p = vec2<i32>(id.xy);
    if p.x >= size.x || p.y >= size.y {
        return;
    }
    let z = full_z(p);
    if z <= 0.0 {
        textureStore(history_out, p, vec4<f32>(1.0, 0.0, 1.0, 1.0));
        return;
    }
    let centre = view_pos(full_uv(p), z);
    let plane_n = full_plane_normal(p, z, centre);
    let tolerance = 0.005 * z + 0.01;
    var sum = 0.0;
    var weights = 0.0;
    var m1 = 0.0;
    var m2 = 0.0;
    for (var y = -1; y <= 1; y++) {
        for (var x = -1; x <= 1; x++) {
            let q = clamp(p + vec2<i32>(x, y), vec2<i32>(0), size - 1);
            let zq = textureLoad(depth_half, q, 0).r;
            let off_plane = abs(dot(view_pos(full_uv(q), max(zq, 1e-4)) - centre, plane_n));
            let w = select(0.0, max(1.0 - off_plane / tolerance, 0.0), zq > 0.0);
            let a = textureLoad(raw_in, q, 0).a;
            sum += a * w;
            weights += w;
            m1 += a * w;
            m2 += a * a * w;
        }
    }
    var current = sum / max(weights, 1e-5);
    if gi.a.z > 0.5 {
        let world = gi.inv_view * vec4<f32>(centre, 1.0);
        let clip = gi.prev_view_proj * world;
        if clip.w > 1e-4 {
            let ndc = clip.xy / clip.w;
            let uv = vec2<f32>(ndc.x * 0.5 + 0.5, 0.5 - ndc.y * 0.5);
            let expected = -(gi.prev_view * world).z;
            let hp = uv * gi.size.xy - 0.5;
            let q = vec2<i32>(round(hp));
            if q.x >= 0 && q.y >= 0 && q.x < size.x && q.y < size.y {
                let zq = textureLoad(prev_depth, q, 0).r;
                if zq > 0.0 && abs(zq - expected) < 0.02 * expected + 0.01 {
                    let mean = m1 / max(weights, 1e-5);
                    let sigma = sqrt(max(m2 / max(weights, 1e-5) - mean * mean, 0.0));
                    let held = clamp(textureLoad(history_in, q, 0).r, mean - 2.5 * sigma - 0.05, mean + 2.5 * sigma + 0.05);
                    // About ten frames: the deferred renderer jitters the
                    // camera (TAA), so the nearest texel of last frame lies
                    // up to half a pixel off, and a long history walks
                    // sideways (64 frames measured worse than 16).
                    var keep = 0.9;
                    current = mix(current, held, keep);
                }
            }
        }
    }
    // The characters' capsules on top, for the lookup only (b): kept out of
    // the history (r), so a walking character leaves no trail.
    let world_p = (gi.inv_view * vec4<f32>(centre, 1.0)).xyz;
    let world_n = normalize((gi.inv_view * vec4<f32>(plane_n, 0.0)).xyz);
    let shown = min(current, capsule_visibility(world_p, world_n));
    textureStore(history_out, p, vec4<f32>(current, z, shown, 1.0));
}