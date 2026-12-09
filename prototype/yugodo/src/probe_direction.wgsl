// Box-projected reflection lookup, shared by reflection_apply.wgsl (PBR
// props) and deferred.wgsl: each declares `reflection_probe` itself (its own
// group and binding) and gets this file appended.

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
