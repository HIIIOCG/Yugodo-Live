// Preview renderer: scene diffuse colour x baked light (+ emission), and
// spheres lit by the light probes. Output is tone mapped (ACES fit) into
// an sRGB target.

struct View {
    view_proj: mat4x4<f32>,
    // x exposure, y unused, z unused, w unused.
    params: vec4<f32>,
    // xyz towards the sun, w unused.
    sun_dir: vec4<f32>,
    // rgb sun colour x illuminance.
    sun_color: vec4<f32>,
};

struct Material {
    base: vec4<f32>,
    // rgb emissive, w 1 when a base texture is bound.
    emissive: vec4<f32>,
};

@group(0) @binding(0) var<uniform> view: View;
@group(0) @binding(1) var lightmap: texture_2d<f32>;
@group(0) @binding(2) var lin: sampler;
@group(1) @binding(0) var<uniform> material: Material;
@group(1) @binding(1) var base_tex: texture_2d<f32>;

struct VsIn {
    @location(0) position: vec3<f32>,
    @location(1) uv: vec2<f32>,
    @location(2) lm_uv: vec2<f32>,
};

struct VsOut {
    @builtin(position) clip: vec4<f32>,
    @location(0) uv: vec2<f32>,
    @location(1) lm_uv: vec2<f32>,
};

@vertex
fn vs_scene(v: VsIn) -> VsOut {
    var o: VsOut;
    o.clip = view.view_proj * vec4<f32>(v.position, 1.0);
    o.uv = v.uv;
    o.lm_uv = v.lm_uv;
    return o;
}

fn aces(c: vec3<f32>) -> vec3<f32> {
    return clamp((c * (2.51 * c + 0.03)) / (c * (2.43 * c + 0.59) + 0.14), vec3<f32>(0.0), vec3<f32>(1.0));
}

fn albedo(uv: vec2<f32>) -> vec4<f32> {
    var c = material.base;
    if (material.emissive.w > 0.5) {
        c *= textureSample(base_tex, lin, uv);
    }
    return c;
}

// Baked: diffuse colour x lightmap (irradiance / pi) + emission.
@fragment
fn fs_baked(in: VsOut) -> @location(0) vec4<f32> {
    let a = albedo(in.uv);
    let light = textureSample(lightmap, lin, in.lm_uv).rgb;
    let c = a.rgb * light + material.emissive.rgb;
    return vec4<f32>(aces(c * view.params.x), a.a);
}

// The baked light alone, on white surfaces.
@fragment
fn fs_light(in: VsOut) -> @location(0) vec4<f32> {
    let a = albedo(in.uv);
    let light = textureSample(lightmap, lin, in.lm_uv).rgb;
    return vec4<f32>(aces((0.8 * light + material.emissive.rgb) * view.params.x), a.a);
}

// Same draw without the lightmap (the GPU cost of applying the bake is
// the difference between the two).
@fragment
fn fs_unlit(in: VsOut) -> @location(0) vec4<f32> {
    let a = albedo(in.uv);
    return vec4<f32>(aces((a.rgb * 0.3 + material.emissive.rgb) * view.params.x), a.a);
}

// Probe-lit spheres (stand-ins for a character).
struct Sphere {
    // xyz centre, w radius.
    centre: vec4<f32>,
    // 9 irradiance SH coefficients (rgb), then (sun visibility, -, -, -).
    sh: array<vec4<f32>, 10>,
};

@group(1) @binding(0) var<storage, read> spheres: array<Sphere>;

struct SphereOut {
    @builtin(position) clip: vec4<f32>,
    @location(0) normal: vec3<f32>,
    @location(1) @interpolate(flat) index: u32,
};

@vertex
fn vs_sphere(@location(0) unit: vec3<f32>, @builtin(instance_index) i: u32) -> SphereOut {
    let s = spheres[i];
    var o: SphereOut;
    o.clip = view.view_proj * vec4<f32>(s.centre.xyz + unit * s.centre.w, 1.0);
    o.normal = unit;
    o.index = i;
    return o;
}

fn sh_irradiance(i: u32, n: vec3<f32>) -> vec3<f32> {
    let s = spheres[i].sh;
    let b = array<f32, 9>(
        0.282095,
        0.488603 * n.y,
        0.488603 * n.z,
        0.488603 * n.x,
        1.092548 * n.x * n.y,
        1.092548 * n.y * n.z,
        0.315392 * (3.0 * n.z * n.z - 1.0),
        1.092548 * n.x * n.z,
        0.546274 * (n.x * n.x - n.y * n.y),
    );
    var e = vec3<f32>(0.0);
    for (var k = 0u; k < 9u; k++) {
        e += s[k].rgb * b[k];
    }
    return max(e, vec3<f32>(0.0));
}

@fragment
fn fs_sphere(in: SphereOut) -> @location(0) vec4<f32> {
    let n = normalize(in.normal);
    let ambient = sh_irradiance(in.index, n);
    // The real-time main light, dimmed by the probe's sun visibility
    // (standing in for the character's shadow-map lookup).
    let sun = view.sun_color.rgb * max(dot(n, view.sun_dir.xyz), 0.0) * spheres[in.index].sh[9].x;
    let albedo = vec3<f32>(0.8);
    let c = albedo * (ambient + sun) / 3.14159265;
    return vec4<f32>(aces(c * view.params.x), 1.0);
}
