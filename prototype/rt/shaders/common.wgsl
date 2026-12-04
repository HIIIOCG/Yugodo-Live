// Shared by every pass. Prepended to each shader by the Rust side.

struct Frame {
    view_proj: mat4x4<f32>,
    prev_view_proj: mat4x4<f32>,
    shadow_view_proj: mat4x4<f32>,
    // xyz camera position, w frame index.
    eye: vec4<f32>,
    // xyz previous camera position.
    prev_eye: vec4<f32>,
    // xyz key light position, w light radius (metres).
    light: vec4<f32>,
    // width, height, 1 / width, 1 / height.
    size: vec4<f32>,
    // x AO radius (m), y 1 = drop history, z max history length, w light intensity.
    params: vec4<f32>,
};

// PCG hash (Jarzynski and Olano 2020).
fn pcg(v: u32) -> u32 {
    let state = v * 747796405u + 2891336453u;
    let word = ((state >> ((state >> 28u) + 4u)) ^ state) * 277803737u;
    return (word >> 22u) ^ word;
}

fn rand2(pixel: vec2<u32>, frame_index: u32, salt: u32) -> vec2<f32> {
    let a = pcg(pixel.x + pcg(pixel.y + pcg(frame_index * 8u + salt)));
    let b = pcg(a ^ 0x9e3779b9u);
    return vec2<f32>(f32(a >> 8u), f32(b >> 8u)) / 16777216.0;
}

// Orthonormal basis around n (Duff et al. 2017).
fn basis(n: vec3<f32>) -> mat3x3<f32> {
    let s = select(-1.0, 1.0, n.z >= 0.0);
    let a = -1.0 / (s + n.z);
    let b = n.x * n.y * a;
    let t = vec3<f32>(1.0 + s * n.x * n.x * a, s * b, -s * n.x);
    let bt = vec3<f32>(b, s + n.y * n.y * a, -n.y);
    return mat3x3<f32>(t, bt, n);
}

fn cosine_dir(n: vec3<f32>, u: vec2<f32>) -> vec3<f32> {
    let r = sqrt(u.x);
    let phi = 6.2831853 * u.y;
    let local = vec3<f32>(r * cos(phi), r * sin(phi), sqrt(max(0.0, 1.0 - u.x)));
    return normalize(basis(n) * local);
}
