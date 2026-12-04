// Shared: full-screen triangle and cube-face directions.

const PI: f32 = 3.14159265359;

// Depth of the full-screen triangle: 1 for normal depth, 0 for reverse-Z
// (set by the background pipeline).
override FAR_DEPTH: f32 = 1.0;

struct FullscreenOut {
    @builtin(position) position: vec4<f32>,
    @location(0) uv: vec2<f32>,
}

@vertex
fn vs_fullscreen(@builtin(vertex_index) index: u32) -> FullscreenOut {
    // (0,0), (2,0), (0,2) in UV space; UV (0,0) is the top-left corner.
    let u = f32((index << 1u) & 2u);
    let v = f32(index & 2u);
    var out: FullscreenOut;
    out.position = vec4<f32>(u * 2.0 - 1.0, 1.0 - v * 2.0, FAR_DEPTH, 1.0);
    out.uv = vec2<f32>(u, v);
    return out;
}

// Same convention as env.rs `face_direction`: +X, -X, +Y, -Y, +Z, -Z;
// s grows to the right, t downwards.
fn face_direction(face: u32, s: f32, t: f32) -> vec3<f32> {
    switch face {
        case 0u: { return normalize(vec3<f32>(1.0, -t, -s)); }
        case 1u: { return normalize(vec3<f32>(-1.0, -t, s)); }
        case 2u: { return normalize(vec3<f32>(s, 1.0, t)); }
        case 3u: { return normalize(vec3<f32>(s, -1.0, -t)); }
        case 4u: { return normalize(vec3<f32>(s, -t, 1.0)); }
        default: { return normalize(vec3<f32>(-s, -t, -1.0)); }
    }
}
