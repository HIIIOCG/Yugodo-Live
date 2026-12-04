// The deferred renderer (deferred.rs): a key lamp's shadow traced right
// here at full resolution, for pixels on a shadow edge (the half-resolution
// result disagrees within the pixel's 2×2 footprint; deferred_apply.wgsl).
// Eight rays over the lamp's emitter disc (Vogel spiral, rotated per
// pixel) through the props' TLAS; characters are not in it (their capsule
// shadows are soft and stay half resolution). -1: no emitter size.
// Appended after sun_ray.wgsl on devices with ray query.

// One shadow ray to the lamp: 1 when nothing is in the way. Kept in its own
// function: naga's HLSL backend (the window's DX12) panics on a `ray_query`
// declared inside a loop.
fn deferred_lamp_ray_open(origin: vec3<f32>, dir: vec3<f32>, t_max: f32, mask: u32) -> f32 {
    var rq: ray_query;
    rayQueryInitialize(&rq, scene_accel, RayDesc(RAY_FLAG_TERMINATE_ON_FIRST_HIT | RAY_FLAG_FORCE_OPAQUE, mask, 0.0, t_max, origin, dir));
    rayQueryProceed(&rq);
    if rayQueryGetCommittedIntersection(&rq).kind == RAY_QUERY_INTERSECTION_NONE {
        // Through a sheer curtain the lamp arrives weaker (`shadow.sheer`,
        // pbr sun_ray.wgsl).
        if shadow.sheer.x > 0.5 && sheer_hit_to(origin, dir, t_max) > 0.0 {
            return shadow.sheer.z;
        }
        return 1.0;
    }
    return 0.0;
}

fn deferred_lamp_trace(slot: u32, world: vec3<f32>, n: vec3<f32>, pixel: vec2<f32>) -> f32 {
    let s = lamp_shadows.slots[min(slot, 3u)];
    let radius = lamp_shadows.info[min(slot, 3u)].w;
    if radius <= 0.0 {
        return -1.0;
    }
    let to = s.xyz - world;
    let dist = length(to);
    if dist < 0.02 {
        return 1.0;
    }
    let l = to / dist;
    let up = select(vec3<f32>(0.0, 1.0, 0.0), vec3<f32>(1.0, 0.0, 0.0), abs(l.y) > 0.99);
    let b0 = normalize(cross(up, l));
    let b1 = cross(l, b0);
    let origin = world + n * 0.01 + l * 0.002;
    let rotation = fract(52.9829189 * fract(dot(pixel, vec2<f32>(0.06711056, 0.00583715)))) * 6.2831853;
    let mask = max(u32(shadow.rays.z), 1u);
    var lit = 0.0;
    for (var i = 0u; i < 8u; i++) {
        let r = sqrt((f32(i) + 0.5) / 8.0) * radius;
        let a = f32(i) * 2.3999632 + rotation;
        let target_ = s.xyz + (b0 * cos(a) + b1 * sin(a)) * r;
        let ray = target_ - origin;
        let len = length(ray);
        lit += deferred_lamp_ray_open(origin, ray / max(len, 1e-4), max(len - 0.03, 0.0), mask);
    }
    return lit / 8.0;
}
