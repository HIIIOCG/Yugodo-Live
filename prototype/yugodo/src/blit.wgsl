// Copies a finished image onto a window surface with one full-screen triangle.
//
// The source is the renderer's resolve texture (sRGB, so sampling returns
// linear colour). `fs_copy` is for an sRGB surface, which encodes on write and
// therefore reproduces the source bytes. `fs_copy_encode` is for a surface that
// only offers a non-sRGB format: it applies the sRGB transfer function itself.
// Both write alpha 1 (an opaque window). The `_alpha` versions keep the
// source's alpha for transparent mode: the source is drawn on alpha 0 with
// ordinary blending, so its colour is already premultiplied, which is what a
// premultiplied window surface wants.

@group(0) @binding(0) var source: texture_2d<f32>;
@group(0) @binding(1) var source_sampler: sampler;

struct VertexOutput {
    @builtin(position) position: vec4<f32>,
    @location(0) uv: vec2<f32>,
}

@vertex
fn vs_fullscreen(@builtin(vertex_index) index: u32) -> VertexOutput {
    // Vertices (0,0), (2,0), (0,2) in UV space: a triangle that covers the
    // unit square. UV (0,0) is the top-left corner of both source and target.
    let u = f32((index << 1u) & 2u);
    let v = f32(index & 2u);
    var out: VertexOutput;
    out.position = vec4<f32>(u * 2.0 - 1.0, 1.0 - v * 2.0, 0.0, 1.0);
    out.uv = vec2<f32>(u, v);
    return out;
}

// One source texel per target pixel (the usual case) is read directly, so
// the copy is exact even if the interpolated UV is a little off; only a
// scaled copy (a window larger than the largest image) is filtered.
fn source_texel(uv: vec2<f32>) -> vec4<f32> {
    let size = vec2<f32>(textureDimensions(source));
    let step = fwidth(uv) * size;
    if (all(abs(step - vec2<f32>(1.0)) < vec2<f32>(0.001))) {
        let texel = clamp(vec2<i32>(floor(uv * size)), vec2<i32>(0), vec2<i32>(size) - vec2<i32>(1));
        return textureLoad(source, texel, 0);
    }
    return textureSampleLevel(source, source_sampler, uv, 0.0);
}

fn source_colour(uv: vec2<f32>) -> vec3<f32> {
    return source_texel(uv).rgb;
}

fn encode(colour: vec3<f32>) -> vec3<f32> {
    let toe = colour * 12.92;
    let curve = 1.055 * pow(max(colour, vec3<f32>(0.0)), vec3<f32>(1.0 / 2.4)) - 0.055;
    return select(curve, toe, colour <= vec3<f32>(0.0031308));
}

@fragment
fn fs_copy(in: VertexOutput) -> @location(0) vec4<f32> {
    return vec4<f32>(source_colour(in.uv), 1.0);
}

@fragment
fn fs_copy_encode(in: VertexOutput) -> @location(0) vec4<f32> {
    return vec4<f32>(encode(source_colour(in.uv)), 1.0);
}

@fragment
fn fs_copy_alpha(in: VertexOutput) -> @location(0) vec4<f32> {
    return source_texel(in.uv);
}

@fragment
fn fs_copy_encode_alpha(in: VertexOutput) -> @location(0) vec4<f32> {
    let texel = source_texel(in.uv);
    return vec4<f32>(encode(texel.rgb), texel.a);
}
