// Mipmap generation: each pass writes one mip level from the level above it.
// The source view is sRGB, so texels arrive linear and the 2x2 box filter
// averages in linear space; the sRGB render target encodes the result again.

@group(0) @binding(0) var mip_source: texture_2d<f32>;

@vertex
fn vs_fullscreen(@builtin(vertex_index) index: u32) -> @builtin(position) vec4<f32> {
    // One triangle covering the whole target.
    let x = f32((index << 1u) & 2u);
    let y = f32(index & 2u);
    return vec4<f32>(x * 2.0 - 1.0, y * 2.0 - 1.0, 0.0, 1.0);
}

struct Quad {
    a: vec4<f32>,
    b: vec4<f32>,
    c: vec4<f32>,
    d: vec4<f32>,
};

fn load_quad(pixel: vec4<f32>) -> Quad {
    let size = vec2<i32>(textureDimensions(mip_source, 0));
    let last = size - vec2<i32>(1, 1);
    let p = vec2<i32>(pixel.xy) * 2;
    var q: Quad;
    q.a = textureLoad(mip_source, min(p, last), 0);
    q.b = textureLoad(mip_source, min(p + vec2<i32>(1, 0), last), 0);
    q.c = textureLoad(mip_source, min(p + vec2<i32>(0, 1), last), 0);
    q.d = textureLoad(mip_source, min(p + vec2<i32>(1, 1), last), 0);
    return q;
}

// Plain average: for textures used by opaque materials, whose alpha channel
// carries no coverage meaning.
@fragment
fn fs_mip_plain(@builtin(position) pixel: vec4<f32>) -> @location(0) vec4<f32> {
    let q = load_quad(pixel);
    return (q.a + q.b + q.c + q.d) * 0.25;
}

// Alpha-weighted average: the colour of fully transparent texels (often black
// or white filler) must not bleed into the edges of cut-out and blended
// textures in the smaller mip levels.
@fragment
fn fs_mip_weighted(@builtin(position) pixel: vec4<f32>) -> @location(0) vec4<f32> {
    let q = load_quad(pixel);
    let weight = q.a.a + q.b.a + q.c.a + q.d.a;
    let plain = (q.a.rgb + q.b.rgb + q.c.rgb + q.d.rgb) * 0.25;
    let weighted = (q.a.rgb * q.a.a + q.b.rgb * q.b.a + q.c.rgb * q.c.a + q.d.rgb * q.d.a) / max(weight, 1e-6);
    let rgb = select(plain, weighted, weight > 1e-4);
    return vec4<f32>(rgb, weight * 0.25);
}
