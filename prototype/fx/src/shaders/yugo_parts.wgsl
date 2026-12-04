// ① separated shadow and ② separated rim: where the part ID changes between
// a pixel and its offset neighbour, and which of the two is nearer.
// Output: r = S (shadow factor), g = R (rim factor), strengths applied.
//
// The neighbour's ID and depth come pre-blurred with Blender's "Gaussian"
// kernel (`shadow_blur` / `rim_blur`: rgb = scaled ID, a = depth), sampled
// bilinearly at the offset, like Yugo's Transform (bilinear, Extend) + Blur.

@group(0) @binding(0) var mask_id: texture_2d<f32>;
@group(0) @binding(1) var depth: texture_2d<f32>;
@group(0) @binding(2) var shadow_blur: texture_2d<f32>;
@group(0) @binding(3) var rim_blur: texture_2d<f32>;
@group(0) @binding(4) var linear_clamp: sampler;
@group(0) @binding(5) var<uniform> yugo: YugoParams;

// Blender: RGB Curves.002 of MattleBasic_ID* (C then R/G/B; both linear).
fn id_scaled(c: vec3<f32>) -> vec3<f32> {
    return c * 0.5074 * vec3<f32>(0.1728, 0.1507, 0.6397);
}

@fragment
fn fs_parts(in: VertexOutput) -> @location(0) vec4<f32> {
    let p = in.position.xy;
    let texel = vec2<i32>(p);
    let here = textureLoad(mask_id, texel, 0);
    let m = here.a;
    let id = id_scaled(unmasked_id(here));
    let d = textureLoad(depth, texel, 0).r;
    var s = 0.0;
    var r = 0.0;
    if yugo.sep_shadow.x > 0.0 && m > 0.0 {
        let uv = (p + yugo.sep_shadow.yz) * yugo.size.zw;
        let n = textureSampleLevel(shadow_blur, linear_clamp, uv, 0.0);
        let diff = distance(id, n.rgb);
        let occluded = select(0.0, 1.0, d > n.a);
        // The shifted mask uses Extend at the image border, like Yugo.
        let shifted = textureSampleLevel(mask_id, linear_clamp, uv, 0.0).a;
        s = ramp2(occluded * diff, 0.0, 0.0959, 1.0) * m * shifted * yugo.sep_shadow.x;
    }
    if yugo.sep_rim.x > 0.0 && m > 0.0 {
        let uv = (p + yugo.sep_rim.yz) * yugo.size.zw;
        let n = textureSampleLevel(rim_blur, linear_clamp, uv, 0.0);
        let diff = distance(id, n.rgb);
        let front = select(0.0, 1.0, n.a > d);
        r = ramp2(front * diff, 0.0, 0.0959, 1.0) * m * yugo.sep_rim.x;
    }
    return vec4<f32>(s, r, 0.0, 1.0);
}
