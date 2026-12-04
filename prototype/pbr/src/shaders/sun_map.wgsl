// The main light's visibility from the shadow maps (shadow.rs).
fn sun_visibility(world: vec3<f32>, n: vec3<f32>, pixel: vec2<f32>) -> f32 {
    return shadow_visibility(shadow, shadow_static, shadow_dynamic, shadow_sampler, world, n, pixel);
}
