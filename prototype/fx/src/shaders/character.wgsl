// Synthetic toon "character" with everything the Yugo style reads, drawn in
// one pass into four targets:
//   0 colour  (Rgba16Float, linear)     2 depth (R32Float, view distance)
//   1 mask_id (Rgba8Unorm: ID rgb, mask) 3 AO    (R8Unorm, 1 = open)
//
// Parts, back to front: body (2.10), head (2.00), arm (1.95), hair (1.90).
// Sizes are fractions of the image height, so the layout matches at any
// resolution. Edges are hard (one sample per pixel), like an MSAA-off render.

struct CharacterParams {
    size: vec2<f32>,
    pad: vec2<f32>,
}

@group(0) @binding(0) var<uniform> character: CharacterParams;

struct Targets {
    @location(0) color: vec4<f32>,
    @location(1) mask_id: vec4<f32>,
    @location(2) depth: f32,
    @location(3) ao: f32,
}

const FAR: f32 = 10000.0;
// Part ID colours (stand-ins for Cryptomatte hashes).
const ID_BODY: vec3<f32> = vec3<f32>(0.10, 0.85, 0.45);
const ID_HEAD: vec3<f32> = vec3<f32>(0.90, 0.60, 0.05);
const ID_ARM: vec3<f32> = vec3<f32>(0.55, 0.15, 0.95);
const ID_HAIR: vec3<f32> = vec3<f32>(0.20, 0.10, 0.20);

// Light from the upper left.
const LIGHT: vec2<f32> = vec2<f32>(-0.6, -0.8);

fn toon(lit: vec3<f32>, shade: vec3<f32>, facing: f32) -> vec3<f32> {
    return select(shade, lit, facing > -0.15);
}

fn capsule_distance(p: vec2<f32>, a: vec2<f32>, b: vec2<f32>) -> f32 {
    let pa = p - a;
    let ba = b - a;
    let h = clamp(dot(pa, ba) / dot(ba, ba), 0.0, 1.0);
    return length(pa - ba * h);
}

@fragment
fn fs_character(in: VertexOutput) -> Targets {
    let h = character.size.y;
    // Coordinates in image heights, x centred.
    let p = vec2<f32>((in.position.x - character.size.x * 0.5) / h, in.position.y / h);

    var out: Targets;
    // Background: a dim studio gradient, so outer effects show.
    let bg = mix(vec3<f32>(0.32, 0.34, 0.40), vec3<f32>(0.10, 0.11, 0.14), clamp(p.y, 0.0, 1.0));
    out.color = vec4<f32>(bg, 1.0);
    out.mask_id = vec4<f32>(0.0);
    out.depth = FAR;
    out.ao = 1.0;

    let head_c = vec2<f32>(0.0, 0.40);
    let head_r = 0.16;
    let chin_y = head_c.y + head_r;

    // Body: rounded trapezoid from the shoulders down.
    let body_top = 0.58;
    let half_w = 0.13 + (p.y - body_top) * 0.25;
    let corner = capsule_distance(p, vec2<f32>(-0.11, body_top + 0.04), vec2<f32>(0.11, body_top + 0.04));
    if p.y > body_top + 0.04 && abs(p.x) < half_w || corner < 0.04 {
        let facing = dot(normalize(vec2<f32>(p.x * 2.0, -0.4)), LIGHT);
        out.color = vec4<f32>(toon(vec3<f32>(0.80, 0.82, 0.88), vec3<f32>(0.42, 0.44, 0.58), facing), 1.0);
        out.mask_id = vec4<f32>(ID_BODY, 1.0);
        out.depth = 2.10;
        // Contact darkening under the chin.
        let below_chin = p.y - chin_y;
        out.ao = 1.0 - 0.6 * exp(-max(below_chin, 0.0) / 0.03) * smoothstep(0.12, 0.0, abs(p.x));
    }

    // Neck.
    if abs(p.x) < 0.045 && p.y > chin_y - 0.03 && p.y < body_top + 0.06 {
        out.color = vec4<f32>(0.62, 0.40, 0.36, 1.0);
        out.mask_id = vec4<f32>(ID_HEAD, 1.0);
        out.depth = 2.05;
        out.ao = 0.55;
    }

    // Head with eyes.
    let dh = distance(p, head_c);
    if dh < head_r {
        let n = (p - head_c) / head_r;
        var c = toon(vec3<f32>(0.98, 0.72, 0.62), vec3<f32>(0.70, 0.42, 0.42), dot(n, LIGHT));
        let eye_l = (p - vec2<f32>(-0.055, 0.43)) / vec2<f32>(0.022, 0.032);
        let eye_r = (p - vec2<f32>(0.055, 0.43)) / vec2<f32>(0.022, 0.032);
        if dot(eye_l, eye_l) < 1.0 || dot(eye_r, eye_r) < 1.0 {
            c = vec3<f32>(0.08, 0.10, 0.25);
        }
        out.color = vec4<f32>(c, 1.0);
        out.mask_id = vec4<f32>(ID_HEAD, 1.0);
        out.depth = 2.00;
        out.ao = 1.0;
    }

    // Arm across the body, in front of it.
    let da = capsule_distance(p, vec2<f32>(-0.20, 0.66), vec2<f32>(0.06, 0.86));
    if da < 0.035 {
        let facing = dot(normalize(vec2<f32>(-0.5, -1.0)), LIGHT) - da * 8.0;
        out.color = vec4<f32>(toon(vec3<f32>(0.98, 0.72, 0.62), vec3<f32>(0.70, 0.42, 0.42), facing), 1.0);
        out.mask_id = vec4<f32>(ID_ARM, 1.0);
        out.depth = 1.95;
        out.ao = 1.0;
    }

    // Hair: cap over the head with jagged bangs, plus side locks.
    let hair_c = vec2<f32>(0.0, 0.37);
    let in_cap = distance(p, hair_c) < 0.185;
    let bangs = 0.36 + 0.035 * abs(sin(p.x * 60.0));
    let side = abs(p.x) > 0.12 && abs(p.x) < 0.19 && p.y > 0.30 && p.y < 0.60;
    if (in_cap && (p.y < bangs || abs(p.x) > 0.14)) || side {
        let n = normalize(p - hair_c);
        var c = toon(vec3<f32>(0.30, 0.24, 0.55), vec3<f32>(0.13, 0.10, 0.28), dot(n, LIGHT));
        // A bright highlight band (HDR, for bloom).
        if abs(distance(p, hair_c) - 0.13) < 0.006 && p.x < 0.0 && p.y < 0.30 {
            c = vec3<f32>(1.6, 1.5, 2.2);
        }
        out.color = vec4<f32>(c, 1.0);
        out.mask_id = vec4<f32>(ID_HAIR, 1.0);
        out.depth = 1.90;
        out.ao = 1.0;
    }
    return out;
}
