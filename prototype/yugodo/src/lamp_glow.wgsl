// Lamp glow on the resolved HDR picture (render/lamp_fx.rs): halo sprites
// around bright parts and faint light cones of hazy spots. Prepended with
// pbr::SHADING_WGSL (`Light`, `sample_light`); DEPTH_TEXTURE is replaced by
// the depth texture type (multisampled or not).

struct GlowFrame {
    view_proj: mat4x4<f32>,
    inverse_view_proj: mat4x4<f32>,
    // w: haze intensity (already in each instance).
    eye: vec4<f32>,
    right: vec4<f32>,
    up: vec4<f32>,
    // Render size, then 1 / size.
    size: vec4<f32>,
};

struct GlowInstance {
    // Halo: centre, radius. Haze: apex, range.
    a: vec4<f32>,
    // rgb colour; w: 0 halo, 1 haze.
    b: vec4<f32>,
    // Haze: the spot's `Light.direction` and `Light.spot`.
    c: vec4<f32>,
    d: vec4<f32>,
};

@group(0) @binding(0) var<uniform> frame: GlowFrame;
@group(0) @binding(1) var<storage, read> instances: array<GlowInstance>;
@group(0) @binding(2) var depth: DEPTH_TEXTURE;

struct GlowOut {
    @builtin(position) clip: vec4<f32>,
    @location(0) world: vec3<f32>,
    @location(1) local: vec2<f32>,
    @location(2) @interpolate(flat) instance: u32,
};

// The spot's frame: u, v across, axis along.
fn spot_basis(axis: vec3<f32>) -> mat3x3<f32> {
    let up = select(vec3<f32>(0.0, 1.0, 0.0), vec3<f32>(1.0, 0.0, 0.0), abs(axis.y) > 0.99);
    let u = normalize(cross(up, axis));
    let v = cross(axis, u);
    return mat3x3<f32>(u, v, axis);
}

// Half width of the box around a spot's cone (within its range).
fn haze_width(range: f32, light_spot: vec4<f32>) -> f32 {
    let cos_outer = clamp(-light_spot.y / max(light_spot.x, 1e-5), 0.0, 1.0);
    return range * sqrt(max(1.0 - cos_outer * cos_outer, 0.0)) + 0.01;
}

@vertex
fn vs_glow(@builtin(vertex_index) vertex: u32, @builtin(instance_index) instance: u32) -> GlowOut {
    let g = instances[instance];
    var out: GlowOut;
    out.instance = instance;
    if g.b.w < 0.5 {
        // A camera-facing square around the halo's centre.
        var corners = array<vec2<f32>, 6>(
            vec2<f32>(-1.0, -1.0), vec2<f32>(1.0, -1.0), vec2<f32>(1.0, 1.0),
            vec2<f32>(-1.0, -1.0), vec2<f32>(1.0, 1.0), vec2<f32>(-1.0, 1.0),
        );
        let c = corners[vertex % 6u];
        let world = g.a.xyz + (frame.right.xyz * c.x + frame.up.xyz * c.y) * g.a.w;
        out.world = world;
        out.local = c;
        out.clip = frame.view_proj * vec4<f32>(world, 1.0);
        return out;
    }
    // A box around the spot's cone: 12 triangles from the vertex index.
    var faces = array<vec3<f32>, 36>(
        vec3<f32>(-1.0, -1.0, 0.0), vec3<f32>(1.0, -1.0, 0.0), vec3<f32>(1.0, 1.0, 0.0),
        vec3<f32>(-1.0, -1.0, 0.0), vec3<f32>(1.0, 1.0, 0.0), vec3<f32>(-1.0, 1.0, 0.0),
        vec3<f32>(-1.0, -1.0, 1.0), vec3<f32>(1.0, 1.0, 1.0), vec3<f32>(1.0, -1.0, 1.0),
        vec3<f32>(-1.0, -1.0, 1.0), vec3<f32>(-1.0, 1.0, 1.0), vec3<f32>(1.0, 1.0, 1.0),
        vec3<f32>(-1.0, -1.0, 0.0), vec3<f32>(-1.0, 1.0, 1.0), vec3<f32>(-1.0, -1.0, 1.0),
        vec3<f32>(-1.0, -1.0, 0.0), vec3<f32>(-1.0, 1.0, 0.0), vec3<f32>(-1.0, 1.0, 1.0),
        vec3<f32>(1.0, -1.0, 0.0), vec3<f32>(1.0, -1.0, 1.0), vec3<f32>(1.0, 1.0, 1.0),
        vec3<f32>(1.0, -1.0, 0.0), vec3<f32>(1.0, 1.0, 1.0), vec3<f32>(1.0, 1.0, 0.0),
        vec3<f32>(-1.0, -1.0, 0.0), vec3<f32>(1.0, -1.0, 1.0), vec3<f32>(1.0, -1.0, 0.0),
        vec3<f32>(-1.0, -1.0, 0.0), vec3<f32>(-1.0, -1.0, 1.0), vec3<f32>(1.0, -1.0, 1.0),
        vec3<f32>(-1.0, 1.0, 0.0), vec3<f32>(1.0, 1.0, 0.0), vec3<f32>(1.0, 1.0, 1.0),
        vec3<f32>(-1.0, 1.0, 0.0), vec3<f32>(1.0, 1.0, 1.0), vec3<f32>(-1.0, 1.0, 1.0),
    );
    let corner = faces[vertex % 36u];
    let axis = normalize(g.c.xyz);
    let basis = spot_basis(axis);
    let range = g.a.w;
    let w = haze_width(range, g.d);
    let world = g.a.xyz + basis[0] * (corner.x * w) + basis[1] * (corner.y * w) + basis[2] * (corner.z * range);
    out.world = world;
    out.local = vec2<f32>(0.0);
    out.clip = frame.view_proj * vec4<f32>(world, 1.0);
    return out;
}

// Distance from the eye to the nearest surface at this pixel (sample 0 of
// the depth buffer, reverse-Z; far away where nothing was drawn).
fn scene_distance(pixel: vec2<f32>) -> f32 {
    let coord = vec2<i32>(pixel);
    let z = textureLoad(depth, coord, 0);
    if z <= 0.0 {
        return 1e6;
    }
    let uv = pixel * frame.size.zw;
    let ndc = vec4<f32>(uv.x * 2.0 - 1.0, 1.0 - uv.y * 2.0, z, 1.0);
    let world = frame.inverse_view_proj * ndc;
    return length(world.xyz / world.w - frame.eye.xyz);
}

@fragment
fn fs_glow(in: GlowOut) -> @location(0) vec4<f32> {
    let g = instances[in.instance];
    let surface = scene_distance(in.clip.xy);
    if g.b.w < 0.5 {
        // Halo: a soft disc, gone where a surface stands well in front of
        // the part (the part itself, within the radius, keeps it).
        let r = length(in.local);
        if r >= 1.0 {
            discard;
        }
        let centre = length(g.a.xyz - frame.eye.xyz);
        let visible = smoothstep(centre - g.a.w, centre - g.a.w * 0.3, surface);
        let falloff = pow(1.0 - r * r, 3.0) * 0.18 + pow(1.0 - r, 8.0) * 0.12;
        return vec4<f32>(g.b.rgb * (falloff * visible), 0.0);
    }
    // Haze: the ray through this pixel, inside the spot's box and in front
    // of the nearest surface, with the spot's light summed along it.
    let eye = frame.eye.xyz;
    let ray = normalize(in.world - eye);
    let axis = normalize(g.c.xyz);
    let basis = spot_basis(axis);
    let range = g.a.w;
    let w = haze_width(range, g.d);
    let o = transpose(basis) * (eye - g.a.xyz);
    let d = transpose(basis) * ray;
    let lo = vec3<f32>(-w, -w, 0.0);
    let hi = vec3<f32>(w, w, range);
    let inv = 1.0 / select(d, vec3<f32>(1e-6), abs(d) < vec3<f32>(1e-6));
    let t_a = (lo - o) * inv;
    let t_b = (hi - o) * inv;
    let t_near = max(max(min(t_a.x, t_b.x), min(t_a.y, t_b.y)), min(t_a.z, t_b.z));
    let t_far = min(min(max(t_a.x, t_b.x), max(t_a.y, t_b.y)), max(t_a.z, t_b.z));
    // One fragment per pixel: the box's far side (front faces leave).
    let here = length(in.world - eye);
    if here < t_far - 0.002 * max(t_far, 1.0) {
        discard;
    }
    let t0 = max(t_near, 0.0);
    let t1 = min(t_far, surface);
    if t1 <= t0 {
        discard;
    }
    var light: Light;
    light.position = vec4<f32>(g.a.xyz, 2.0);
    light.direction = vec4<f32>(axis, range);
    light.color = vec4<f32>(g.b.rgb, 0.0);
    light.spot = g.d;
    let steps = 12;
    let dt = (t1 - t0) / f32(steps);
    let jitter = fract(52.9829189 * fract(dot(in.clip.xy, vec2<f32>(0.06711056, 0.00583715))));
    var sum = vec3<f32>(0.0);
    for (var i = 0; i < steps; i++) {
        let t = t0 + (f32(i) + jitter) * dt;
        let s = sample_light(light, eye + ray * t);
        // Henyey-Greenstein (g 0.35, relative to isotropic): brighter when
        // looking into the beam.
        let cos_theta = dot(s.l, ray);
        let phase = 0.8775 / pow(1.1225 - 0.7 * cos_theta, 1.5);
        sum += s.radiance * phase;
    }
    // A thin haze: a small share of the light is scattered per metre.
    return vec4<f32>(sum * dt * 0.08, 0.0);
}
