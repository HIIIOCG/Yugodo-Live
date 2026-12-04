// ③ without an AO input: screen-space ambient occlusion from the linear
// depth, at half resolution, then a depth-aware (bilateral) blur.
//
// Depth is view-space z in metres (positive, background far away), so the
// radius is a world length. Each pixel rebuilds its view position and normal
// from the depth, samples 12 points on a rotated spiral inside the projected
// radius, and counts how far each neighbour rises above the tangent plane
// (cosine-weighted, fading out with distance) — the usual horizon-style
// estimate (McGuire et al. 2011, "The Alchemy Screen-Space Ambient
// Obscurance Algorithm", with a bounded per-sample term).

struct SsaoParams {
    // Full-resolution width, height, 1/width, 1/height.
    size: vec4<f32>,
    // tan(fov_x / 2), tan(fov_y / 2), radius (m), strength.
    camera: vec4<f32>,
    // Blur direction (x, y) in half-resolution texels.
    dir: vec4<f32>,
}

@group(0) @binding(0) var source: texture_2d<f32>;
@group(0) @binding(1) var depth: texture_2d<f32>;
@group(0) @binding(2) var<uniform> ssao: SsaoParams;

const SAMPLES: i32 = 12;
const FAR: f32 = 1000.0;

fn z_at(px: vec2<i32>) -> f32 {
    let size = vec2<i32>(textureDimensions(depth));
    return textureLoad(depth, clamp(px, vec2<i32>(0), size - 1), 0).r;
}

// View-space position of full-resolution pixel centre `p` at depth `z`.
fn view_pos(p: vec2<f32>, z: f32) -> vec3<f32> {
    let ndc = p * ssao.size.zw * 2.0 - 1.0;
    return vec3<f32>(ndc.x * ssao.camera.x * z, -ndc.y * ssao.camera.y * z, -z);
}

fn ign(p: vec2<f32>) -> f32 {
    return fract(52.9829189 * fract(dot(p, vec2<f32>(0.06711056, 0.00583715))));
}

@fragment
fn fs_ssao(in: VertexOutput) -> @location(0) vec4<f32> {
    let full = vec2<i32>(in.position.xy) * 2;
    let pc = vec2<f32>(full) + 0.5;
    let z = z_at(full);
    if z <= 0.0 || z > FAR {
        return vec4<f32>(1.0);
    }
    let p = view_pos(pc, z);
    // Normal from the flatter side in each direction (avoids smearing
    // across depth edges).
    let zr = z_at(full + vec2<i32>(1, 0));
    let zl = z_at(full - vec2<i32>(1, 0));
    let zd = z_at(full + vec2<i32>(0, 1));
    let zu = z_at(full - vec2<i32>(0, 1));
    let dx = select(p - view_pos(pc - vec2<f32>(1.0, 0.0), zl), view_pos(pc + vec2<f32>(1.0, 0.0), zr) - p, abs(zr - z) < abs(z - zl));
    let dy = select(p - view_pos(pc - vec2<f32>(0.0, 1.0), zu), view_pos(pc + vec2<f32>(0.0, 1.0), zd) - p, abs(zd - z) < abs(z - zu));
    var n = normalize(cross(dx, dy));
    if n.z < 0.0 {
        n = -n;
    }
    let radius = ssao.camera.z;
    let screen_radius = clamp(radius * (ssao.size.y * 0.5) / (z * ssao.camera.y), 2.0, 256.0);
    let rotation = ign(in.position.xy) * 6.2831853;
    var occlusion = 0.0;
    for (var i = 0; i < SAMPLES; i++) {
        let a = (f32(i) + 0.5) / f32(SAMPLES);
        let angle = a * 6.2831853 * 3.0 + rotation;
        let q = pc + vec2<f32>(cos(angle), sin(angle)) * a * screen_radius;
        let qz = z_at(vec2<i32>(floor(q)));
        let v = view_pos(q, qz) - p;
        let distance = length(v);
        if distance > 1e-5 {
            let falloff = clamp(1.0 - distance / radius, 0.0, 1.0);
            occlusion += max(dot(n, v / distance) - 0.05, 0.0) * falloff;
        }
    }
    let ao = clamp(1.0 - ssao.camera.w * 2.0 * occlusion / f32(SAMPLES), 0.0, 1.0);
    return vec4<f32>(ao, 0.0, 0.0, 1.0);
}

// Bilateral blur along `dir`: Gaussian (sigma 2 texels) times a depth
// similarity weight, so AO does not bleed across silhouettes.
@fragment
fn fs_ssao_blur(in: VertexOutput) -> @location(0) vec4<f32> {
    let center = vec2<i32>(in.position.xy);
    let dir = vec2<i32>(ssao.dir.xy);
    let size = vec2<i32>(textureDimensions(source));
    let z0 = z_at(center * 2);
    var sum = 0.0;
    var weight = 0.0;
    for (var i = -4; i <= 4; i++) {
        let t = clamp(center + dir * i, vec2<i32>(0), size - 1);
        let z = z_at(t * 2);
        let w = exp(-f32(i * i) / 8.0) * exp(-abs(z - z0) / max(0.02 * z0, 1e-3));
        sum += textureLoad(source, t, 0).r * w;
        weight += w;
    }
    return vec4<f32>(sum / max(weight, 1e-6), 0.0, 0.0, 1.0);
}
