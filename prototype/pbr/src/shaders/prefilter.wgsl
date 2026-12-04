// GGX prefilter of the radiance cube into one face / mip of the specular cube
// (split-sum, Karis 2013): N = V = R, importance-sampled half vectors, and
// the source mip chosen from each sample's pdf to avoid fireflies.

struct PrefilterParams {
    face: u32,
    roughness: f32,
    source_size: f32,
    source_mips: f32,
}

@group(0) @binding(0) var source: texture_cube<f32>;
@group(0) @binding(1) var source_sampler: sampler;
@group(0) @binding(2) var<uniform> params: PrefilterParams;

const SAMPLES: u32 = 128u;

fn radical_inverse(bits_in: u32) -> f32 {
    var bits = bits_in;
    bits = (bits << 16u) | (bits >> 16u);
    bits = ((bits & 0x55555555u) << 1u) | ((bits & 0xAAAAAAAAu) >> 1u);
    bits = ((bits & 0x33333333u) << 2u) | ((bits & 0xCCCCCCCCu) >> 2u);
    bits = ((bits & 0x0F0F0F0Fu) << 4u) | ((bits & 0xF0F0F0F0u) >> 4u);
    bits = ((bits & 0x00FF00FFu) << 8u) | ((bits & 0xFF00FF00u) >> 8u);
    return f32(bits) * 2.3283064365386963e-10;
}

fn importance_sample_ggx(xi: vec2<f32>, n: vec3<f32>, alpha: f32) -> vec3<f32> {
    let phi = 2.0 * PI * xi.x;
    let cos_theta = sqrt((1.0 - xi.y) / (1.0 + (alpha * alpha - 1.0) * xi.y));
    let sin_theta = sqrt(1.0 - cos_theta * cos_theta);
    let h = vec3<f32>(sin_theta * cos(phi), sin_theta * sin(phi), cos_theta);
    let up = select(vec3<f32>(1.0, 0.0, 0.0), vec3<f32>(0.0, 0.0, 1.0), abs(n.z) < 0.999);
    let tx = normalize(cross(up, n));
    let ty = cross(n, tx);
    return normalize(tx * h.x + ty * h.y + n * h.z);
}

fn ggx_d(n_dot_h: f32, alpha: f32) -> f32 {
    let a2 = alpha * alpha;
    let d = n_dot_h * n_dot_h * (a2 - 1.0) + 1.0;
    return a2 / (PI * d * d);
}

@fragment
fn fs_prefilter(in: FullscreenOut) -> @location(0) vec4<f32> {
    let st = in.uv * 2.0 - 1.0;
    let n = face_direction(params.face, st.x, st.y);
    if params.roughness < 0.001 {
        return vec4<f32>(textureSampleLevel(source, source_sampler, n, 0.0).rgb, 1.0);
    }
    let alpha = params.roughness * params.roughness;
    let texel_solid_angle = 4.0 * PI / (6.0 * params.source_size * params.source_size);
    var sum = vec3<f32>(0.0);
    var weight = 0.0;
    for (var i = 0u; i < SAMPLES; i++) {
        let xi = vec2<f32>(f32(i) / f32(SAMPLES), radical_inverse(i));
        let h = importance_sample_ggx(xi, n, alpha);
        let l = normalize(2.0 * dot(n, h) * h - n);
        let n_dot_l = dot(n, l);
        if n_dot_l > 0.0 {
            let n_dot_h = max(dot(n, h), 0.0);
            // N = V: pdf of l is D * NdotH / (4 VdotH) = D / 4.
            let pdf = ggx_d(n_dot_h, alpha) / 4.0 + 1e-6;
            let sample_solid_angle = 1.0 / (f32(SAMPLES) * pdf);
            let lod = clamp(0.5 * log2(sample_solid_angle / texel_solid_angle) + 1.0, 0.0, params.source_mips - 1.0);
            sum += textureSampleLevel(source, source_sampler, l, lod).rgb * n_dot_l;
            weight += n_dot_l;
        }
    }
    return vec4<f32>(sum / max(weight, 1e-6), 1.0);
}
