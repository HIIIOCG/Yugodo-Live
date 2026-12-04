// Copies sample 0 of the multisampled view-distance target into the
// single-sample distance map the post-processing reads. Averaging the
// samples (an ordinary resolve) would mix a silhouette's distance with the
// background's 1e4 on edge pixels; the fx crate wants one real sample.

@group(0) @binding(0) var source: texture_multisampled_2d<f32>;

@vertex
fn vs_fullscreen(@builtin(vertex_index) index: u32) -> @builtin(position) vec4<f32> {
    let u = f32((index << 1u) & 2u);
    let v = f32(index & 2u);
    return vec4<f32>(u * 2.0 - 1.0, 1.0 - v * 2.0, 0.0, 1.0);
}

@fragment
fn fs_sample0(@builtin(position) position: vec4<f32>) -> @location(0) vec4<f32> {
    return textureLoad(source, vec2<i32>(position.xy), 0);
}
