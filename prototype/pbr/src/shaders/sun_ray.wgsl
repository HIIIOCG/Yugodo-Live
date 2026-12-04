// The main light's visibility with ray-traced scene shadows: two rays per
// pixel towards the sun's disc, many more only in penumbras against the scene's
// acceleration structure (soft edges from the disc's size), and the
// characters' shadow map for the characters (they are skinned every frame
// and not in the acceleration structure). With `shadow.rays.x == 0` it is
// the shadow maps, as in sun_map.wgsl.
//
// Sheer cloth (`shadow.sheer`, yugodo's `material: "sheer"`; its own
// instance mask) stops the sun's own rays like any caster, and gives the
// light back spread out: `sheer_wash` looks through the cloth in a cone
// `shadow.sheer.y` wide around the sun and adds what passes where the cloth
// is lit on its far side. So the patch behind a sheer curtain is weaker
// (x transmission) and has a wide soft edge, as if the cloth were the lamp.

fn scene_occluded(origin: vec3<f32>, dir: vec3<f32>) -> bool {
    var rq: ray_query;
    // (With sheers: they stop the direct rays too.)
    let mask = u32(shadow.rays.z) | u32(shadow.sheer.x);
    rayQueryInitialize(&rq, scene_accel, RayDesc(RAY_FLAG_TERMINATE_ON_FIRST_HIT | RAY_FLAG_FORCE_OPAQUE, mask, 0.0, 10000.0, origin, dir));
    rayQueryProceed(&rq);
    return rayQueryGetCommittedIntersection(&rq).kind != RAY_QUERY_INTERSECTION_NONE;
}

// Opaque casters only, up to `t_max` (the sheers are tested apart).
fn scene_occluded_to(origin: vec3<f32>, dir: vec3<f32>, t_max: f32) -> bool {
    var rq: ray_query;
    rayQueryInitialize(&rq, scene_accel, RayDesc(RAY_FLAG_TERMINATE_ON_FIRST_HIT | RAY_FLAG_FORCE_OPAQUE, u32(shadow.rays.z), 0.0, t_max, origin, dir));
    rayQueryProceed(&rq);
    return rayQueryGetCommittedIntersection(&rq).kind != RAY_QUERY_INTERSECTION_NONE;
}

// Distance to the nearest sheer along the ray (0: none).
fn sheer_hit(origin: vec3<f32>, dir: vec3<f32>) -> f32 {
    return sheer_hit_to(origin, dir, 200.0);
}

fn sheer_hit_to(origin: vec3<f32>, dir: vec3<f32>, t_max: f32) -> f32 {
    var rq: ray_query;
    rayQueryInitialize(&rq, scene_accel, RayDesc(RAY_FLAG_FORCE_OPAQUE, u32(shadow.sheer.x), 0.0, t_max, origin, dir));
    rayQueryProceed(&rq);
    let hit = rayQueryGetCommittedIntersection(&rq);
    return select(0.0, max(hit.t, 1e-4), hit.kind != RAY_QUERY_INTERSECTION_NONE);
}

// The sun through one direction `dir` of the cloth's spread: 0 when no
// sheer is that way, else what passes (the cloth must be reachable from
// here and lit by the sun `l` on its far side; a second layer behind it
// takes its share again).
fn sheer_passes(origin: vec3<f32>, dir: vec3<f32>, l: vec3<f32>) -> f32 {
    let t = sheer_hit(origin, dir);
    if t <= 0.0 {
        return 0.0;
    }
    if scene_occluded_to(origin, dir, t) {
        return 0.0;
    }
    // (Past the cloth's own thickness: a sheer part is a thin box.)
    let beyond = origin + dir * (t + 0.03);
    if scene_occluded_to(beyond, l, 10000.0) {
        return 0.0;
    }
    return shadow.sheer.z * select(1.0, shadow.sheer.z, sheer_hit(beyond, l) > 0.0);
}

// The sun's light that reaches `origin` through sheer cloth (0-1, to add to
// the direct visibility). Three probes first (most pixels have no sheer
// between them and the sun); 16 directions over the spread where one does.
fn sheer_wash(origin: vec3<f32>, n: vec3<f32>, l: vec3<f32>, b0: vec3<f32>, b1: vec3<f32>, rotation: f32) -> f32 {
    if shadow.sheer.x < 0.5 {
        return 0.0;
    }
    let spread = shadow.sheer.y;
    let side = (b0 * cos(rotation) + b1 * sin(rotation)) * spread;
    if sheer_hit(origin, l) <= 0.0 && sheer_hit(origin, normalize(l + side)) <= 0.0 && sheer_hit(origin, normalize(l - side)) <= 0.0 {
        return 0.0;
    }
    var sum = 0.0;
    for (var i = 0u; i < 16u; i++) {
        let r = sqrt((f32(i) + 0.5) / 16.0);
        let a = f32(i) * 2.3999632 + rotation;
        let dir = normalize(l + (b0 * cos(a) + b1 * sin(a)) * (r * spread));
        if dot(n, dir) > 0.0 {
            sum += sheer_passes(origin, dir, l);
        }
    }
    return sum / 16.0;
}

fn sun_visibility(world: vec3<f32>, n: vec3<f32>, pixel: vec2<f32>) -> f32 {
    if shadow.rays.x < 0.5 {
        return shadow_visibility(shadow, shadow_static, shadow_dynamic, shadow_sampler, world, n, pixel);
    }
    if shadow.params.w < 0.5 {
        return 1.0;
    }
    let rotation = fract(52.9829189 * fract(dot(pixel, vec2<f32>(0.06711056, 0.00583715)))) * 6.2831853;
    let l = normalize(shadow.towards_light.xyz);
    // The characters: their map, as in shadow_visibility.
    let grazing = 1.0 + 2.0 * clamp(1.0 - dot(n, l), 0.0, 1.0);
    // (Contact-hardening like shadow_visibility: the rays below get theirs
    // from the sun's disc.)
    let characters = shadow_map_pcss(shadow_dynamic, shadow_sampler, shadow.dynamic_view_proj, world + n * (shadow.params.y * grazing), shadow.params.z, shadow.params.y, 0.012, shadow_map_rotation(pixel));
    // Facing away from the sun (beyond the disc): nothing to trace.
    if dot(n, l) < -0.3 {
        return 0.0;
    }
    let up = select(vec3<f32>(0.0, 1.0, 0.0), vec3<f32>(1.0, 0.0, 0.0), abs(l.y) > 0.99);
    let b0 = normalize(cross(up, l));
    let b1 = cross(l, b0);
    let origin = world + n * 0.01 + l * 0.002;
    let direct = sun_disc_visibility(origin, n, l, b0, b1, rotation);
    return min(clamp(direct + sheer_wash(origin, n, l, b0, b1, rotation), 0.0, 1.0), characters);
}

// The scene's share of `sun_visibility`: how much of the sun's disc is
// free of casters (sheers included) from `origin`.
fn sun_disc_visibility(origin: vec3<f32>, n: vec3<f32>, l: vec3<f32>, b0: vec3<f32>, b1: vec3<f32>, rotation: f32) -> f32 {
    // The scene: first two rays at opposite edges of the sun's disc. When
    // they agree (fully lit or fully shadowed: most pixels) that is the
    // answer; in a penumbra, 4 × `rays` rays on a Vogel spiral over the
    // disc, rotated per pixel, give a smooth edge (adaptive: few rays where
    // nothing changes, many where the edge is). The origin is lifted off
    // the surface by a centimetre.
    let edge = 0.8 * shadow.rays.y;
    let probe_a = normalize(l + (b0 * cos(rotation) + b1 * sin(rotation)) * edge);
    let probe_b = normalize(l - (b0 * cos(rotation) + b1 * sin(rotation)) * edge);
    let lit_a = dot(n, probe_a) > 0.0 && !scene_occluded(origin, probe_a);
    let lit_b = dot(n, probe_b) > 0.0 && !scene_occluded(origin, probe_b);
    if lit_a == lit_b {
        return select(0.0, 1.0, lit_a);
    }
    let rays = u32(shadow.rays.x) * 4u;
    var lit = 0.0;
    for (var i = 0u; i < rays; i++) {
        let r = sqrt((f32(i) + 0.5) / f32(rays));
        let a = f32(i) * 2.3999632 + rotation;
        let dir = normalize(l + (b0 * cos(a) + b1 * sin(a)) * (r * shadow.rays.y));
        if dot(n, dir) > 0.0 && !scene_occluded(origin, dir) {
            lit += 1.0;
        }
    }
    return lit / f32(max(rays, 1u));
}
