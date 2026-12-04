@group(0) @binding(0) var<uniform> frame: Frame;
@group(0) @binding(1) var acc: acceleration_structure;
@group(0) @binding(2) var g_normal: texture_2d<f32>;
@group(0) @binding(3) var g_position: texture_2d<f32>;
@group(0) @binding(4) var out_raw: texture_storage_2d<rgba16float, write>;

fn occluded(origin: vec3<f32>, dir: vec3<f32>, t_max: f32) -> bool {
    var rq: ray_query;
    rayQueryInitialize(&rq, acc, RayDesc(RAY_FLAG_TERMINATE_ON_FIRST_HIT | RAY_FLAG_FORCE_OPAQUE, 0xFFu, 0.0, t_max, origin, dir));
    rayQueryProceed(&rq);
    return rayQueryGetCommittedIntersection(&rq).kind != RAY_QUERY_INTERSECTION_NONE;
}

// Random point on the sphere light, as a disk facing p.
fn light_sample(p: vec3<f32>, u: vec2<f32>) -> vec3<f32> {
    let b = basis(normalize(frame.light.xyz - p));
    let r = sqrt(u.x) * frame.light.w;
    let phi = 6.2831853 * u.y;
    return frame.light.xyz + b[0] * (r * cos(phi)) + b[1] * (r * sin(phi));
}

// One shadow ray towards a random point of the sphere light and one cosine
// AO ray per pixel. r = light visibility, g = ambient visibility.
@compute @workgroup_size(8, 8)
fn main(@builtin(global_invocation_id) id: vec3<u32>) {
    let size = vec2<u32>(frame.size.xy);
    if (any(id.xy >= size)) {
        return;
    }
    let nd = textureLoad(g_normal, id.xy, 0);
    if (nd.w <= 0.0) {
        textureStore(out_raw, id.xy, vec4<f32>(1.0, 1.0, 0.0, 0.0));
        return;
    }
    let n = nd.xyz;
    let p = textureLoad(g_position, id.xy, 0).xyz;
    let origin = p + n * (0.002 + 0.0005 * nd.w);
    let f = u32(frame.eye.w);

    var shadow = 0.0;
    let to_light = light_sample(p, rand2(id.xy, f, 0u)) - origin;
    let dist = length(to_light);
    if (dot(n, to_light) > 0.0) {
        shadow = select(1.0, 0.0, occluded(origin, to_light / dist, dist));
    }
    let ao = select(1.0, 0.0, occluded(origin, cosine_dir(n, rand2(id.xy, f, 1u)), frame.params.x));
    textureStore(out_raw, id.xy, vec4<f32>(shadow, ao, 0.0, 0.0));
}
