@group(0) @binding(0) var<uniform> frame: Frame;

struct MaterialData {
    base_color: vec4<f32>,
    // x alpha cutoff (negative: opaque).
    cutoff: vec4<f32>,
};
@group(1) @binding(0) var<uniform> material: MaterialData;
@group(1) @binding(1) var base_texture: texture_2d<f32>;
@group(1) @binding(2) var base_sampler: sampler;

struct VsOut {
    @builtin(position) clip: vec4<f32>,
    @location(0) world: vec3<f32>,
    @location(1) normal: vec3<f32>,
    @location(2) uv: vec2<f32>,
};

@vertex
fn vs(@location(0) position: vec3<f32>, @location(1) normal: vec3<f32>, @location(2) uv: vec2<f32>) -> VsOut {
    var out: VsOut;
    out.clip = frame.view_proj * vec4<f32>(position, 1.0);
    out.world = position;
    out.normal = normal;
    out.uv = uv;
    return out;
}

struct GBuffer {
    @location(0) albedo: vec4<f32>,
    // xyz world normal facing the camera, w distance to the camera.
    @location(1) normal: vec4<f32>,
    @location(2) position: vec4<f32>,
};

@fragment
fn fs(in: VsOut, @builtin(front_facing) front: bool) -> GBuffer {
    let color = textureSample(base_texture, base_sampler, in.uv) * material.base_color;
    if (material.cutoff.x >= 0.0 && color.a < material.cutoff.x) {
        discard;
    }
    var n = normalize(in.normal);
    if (!front) {
        n = -n;
    }
    var out: GBuffer;
    out.albedo = vec4<f32>(color.rgb, 1.0);
    out.normal = vec4<f32>(n, distance(in.world, frame.eye.xyz));
    out.position = vec4<f32>(in.world, 1.0);
    return out;
}

// Depth-only pass from the key light (fallback shadow map).
@vertex
fn vs_shadow(@location(0) position: vec3<f32>) -> @builtin(position) vec4<f32> {
    return frame.shadow_view_proj * vec4<f32>(position, 1.0);
}
