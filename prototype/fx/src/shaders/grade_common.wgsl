// Shared by the metering (grade_reduce.wgsl) and the composite.

// Linear sRGB to Bradford cone response and back (rows: `v * M` is `M v`).
const RGB_TO_LMS = mat3x3<f32>(
    vec3<f32>(0.422725293, 0.491345324, 0.027357945),
    vec3<f32>(0.055699777, 0.961534051, 0.023183810),
    vec3<f32>(0.021382644, 0.087641868, 0.980508133),
);
const LMS_TO_RGB = mat3x3<f32>(
    vec3<f32>(2.538044517, -1.293276998, -0.040236884),
    vec3<f32>(-0.146004058, 1.116648306, -0.022329026),
    vec3<f32>(-0.042298510, -0.071607220, 1.022752688),
);
// Where the white balance applies (grade.rs `Region`): a box in the world,
// with the camera to find each pixel's place from its view depth (metres
// along the camera's forward axis, in the alpha of the scene depth texture).
struct GradeRegion {
    // xyz: camera position, w: 1 = the region is in use (0: everywhere).
    eye: vec4<f32>,
    // xyz: towards the right edge of the picture (scaled so that forward +
    // right * x + up * y, x and y in -1..1, is the ray through the pixel),
    // w: metres over which the balance fades out past the box.
    right: vec4<f32>,
    up: vec4<f32>,
    forward: vec4<f32>,
    lo: vec4<f32>,
    hi: vec4<f32>,
}

// 1 inside the box, 0 further than the falloff outside it (the street
// beyond the windows, the sky: lit by another light, left as they are).
fn region_weight(r: GradeRegion, uv: vec2<f32>, view_depth: f32) -> f32 {
    if r.eye.w < 0.5 {
        return 1.0;
    }
    let ray = r.forward.xyz + r.right.xyz * (uv.x * 2.0 - 1.0) + r.up.xyz * (1.0 - uv.y * 2.0);
    let p = r.eye.xyz + ray * view_depth;
    let past = max(r.lo.xyz - p, p - r.hi.xyz);
    return 1.0 - smoothstep(0.0, max(r.right.w, 1e-3), max(past.x, max(past.y, past.z)));
}

// The shadow lift fades out here (mid-grey).
const SHADOW_PIVOT: f32 = 0.18;
