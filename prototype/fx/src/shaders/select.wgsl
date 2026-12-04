// Keep only the characters one shader group is for: the part-ID / mask
// texture with every other character cleared. The character's slot is in
// blue, (slot + 1) / CODES (premultiplied by the mask, so divide by alpha).

@group(0) @binding(0) var source: texture_2d<f32>;
@group(0) @binding(1) var<uniform> chosen: vec4<u32>;

const CODES: f32 = 16.0;

@fragment
fn fs_select(in: VertexOutput) -> @location(0) vec4<f32> {
    let v = textureLoad(source, vec2<i32>(in.position.xy), 0);
    if v.a <= 0.0 {
        return vec4<f32>(0.0);
    }
    let slot = u32(clamp(round(v.b / v.a * CODES) - 1.0, 0.0, CODES - 1.0));
    return select(vec4<f32>(0.0), v, ((chosen.x >> slot) & 1u) == 1u);
}
