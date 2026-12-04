// Sky background: the radiance cube along each view ray, plus a sun disc.
// Drawn after opaque geometry at depth 1 (depth test LessEqual, no write).

struct Background {
    inverse_view_proj: mat4x4<f32>,
    // xyz: camera position, w: pre-exposure.
    camera: vec4<f32>,
    // xyz: direction towards the sun, w: cosine of the disc's angular radius.
    sun: vec4<f32>,
    // rgb: disc radiance (already capped), w: 1 to draw the disc.
    sun_color: vec4<f32>,
}

@group(0) @binding(0) var radiance: texture_cube<f32>;
@group(0) @binding(1) var radiance_sampler: sampler;
@group(0) @binding(2) var<uniform> bg: Background;

@fragment
fn fs_background(in: FullscreenOut) -> @location(0) vec4<f32> {
    let ndc = vec4<f32>(in.uv.x * 2.0 - 1.0, 1.0 - in.uv.y * 2.0, 1.0, 1.0);
    let far = bg.inverse_view_proj * ndc;
    let direction = normalize(far.xyz / far.w - bg.camera.xyz);
    var color = textureSampleLevel(radiance, radiance_sampler, direction, 0.0).rgb;
    if bg.sun_color.w > 0.5 {
        let c = dot(direction, bg.sun.xyz);
        // Soft edge over a tenth of the radius.
        let edge = 1.0 - bg.sun.w;
        let disc = smoothstep(bg.sun.w - edge * 0.2, bg.sun.w, c);
        color += bg.sun_color.rgb * disc;
    }
    return vec4<f32>(color * bg.camera.w, 1.0);
}
