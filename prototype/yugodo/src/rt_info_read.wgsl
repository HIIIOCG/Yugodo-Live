// Reads from the ray-tracing hit table `rt_info` (see rt_props.rs), shared
// by rt_gi.wgsl, rt_reflect.wgsl and deferred.wgsl: each declares `rt_info`
// itself (its own group and binding) and gets this file appended.

// Octahedral normal, 2 x snorm16.
fn rt_octahedral(packed: u32) -> vec3<f32> {
    let e = unpack2x16snorm(packed);
    var n = vec3<f32>(e.x, e.y, 1.0 - abs(e.x) - abs(e.y));
    if n.z < 0.0 {
        let s = select(vec2<f32>(-1.0), vec2<f32>(1.0), n.xy >= vec2<f32>(0.0));
        n = vec3<f32>((1.0 - abs(n.yx)) * s, n.z);
    }
    return normalize(n);
}

// Three f32 stored as bits from word `at`.
fn rt_f32x3(at: u32) -> vec3<f32> {
    return vec3<f32>(bitcast<f32>(rt_info[at]), bitcast<f32>(rt_info[at + 1u]), bitcast<f32>(rt_info[at + 2u]));
}
