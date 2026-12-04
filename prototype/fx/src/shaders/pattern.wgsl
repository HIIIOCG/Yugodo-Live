// Synthetic HDR test image (linear, written to Rgba16Float), deliberately
// aliased so the effects have something to work on:
//
// * top band: horizontal ramp from 0 to 4 (tone-mapping curve);
// * second band: six saturated hues ramping from 0 to 8 (hue shifts);
// * left half below: thin 1-pixel lines at shallow angles, bright and dim,
//   plus a hard-edged toon disc with a bright rim (FXAA);
// * right half below: grid of small points at 2..64 brightness (bloom).

fn hue(i: i32) -> vec3<f32> {
    switch i {
        case 0: { return vec3<f32>(1.0, 0.1, 0.1); }
        case 1: { return vec3<f32>(1.0, 0.6, 0.1); }
        case 2: { return vec3<f32>(0.2, 1.0, 0.2); }
        case 3: { return vec3<f32>(0.1, 0.8, 1.0); }
        case 4: { return vec3<f32>(0.2, 0.3, 1.0); }
        default: { return vec3<f32>(1.0, 0.3, 0.9); }
    }
}

// Distance in pixels from p to the infinite line through a with direction d.
fn line_distance(p: vec2<f32>, a: vec2<f32>, d: vec2<f32>) -> f32 {
    let n = normalize(vec2<f32>(-d.y, d.x));
    return abs(dot(p - a, n));
}

struct PatternParams {
    size: vec2<f32>,
    pad: vec2<f32>,
}

@group(0) @binding(0) var<uniform> pattern: PatternParams;

@fragment
fn fs_pattern(in: VertexOutput) -> @location(0) vec4<f32> {
    let size = pattern.size;
    let p = in.position.xy;
    let uv = in.uv;
    let background = vec3<f32>(0.02, 0.022, 0.03);

    if uv.y < 0.12 {
        // 0..4 ramp, with eight steps in the lower half for comparison.
        var v = uv.x * 4.0;
        if uv.y > 0.06 {
            v = floor(uv.x * 8.0) * 0.5;
        }
        return vec4<f32>(vec3<f32>(v), 1.0);
    }
    if uv.y < 0.30 {
        let row = i32(floor((uv.y - 0.12) / 0.18 * 6.0));
        return vec4<f32>(hue(row) * uv.x * 8.0, 1.0);
    }

    if uv.x < 0.5 {
        var color = background;
        // Toon disc: lit / shadow split by a hard terminator, bright rim.
        let center = vec2<f32>(0.33, 0.66) * size;
        let radius = 0.22 * size.y;
        let r = distance(p, center);
        if r < radius {
            let q = (p - center) / radius;
            let lit = dot(q, normalize(vec2<f32>(-0.6, -0.8))) > -0.1;
            color = select(vec3<f32>(0.55, 0.40, 0.48), vec3<f32>(0.95, 0.78, 0.72), lit);
            if r > radius * 0.93 && q.x < -0.2 {
                color = vec3<f32>(3.0, 2.6, 2.4);
            }
        }
        // Thin lines, 1 px, shallow angles; aliased on purpose.
        for (var i = 0; i < 6; i++) {
            let fi = f32(i);
            let a = vec2<f32>(0.02 * size.x, (0.34 + fi * 0.022) * size.y);
            let d = vec2<f32>(1.0, 0.03 + fi * 0.035);
            if line_distance(p, a, d) < 0.5 {
                color = select(vec3<f32>(0.25), vec3<f32>(1.0), i % 2 == 0);
            }
        }
        // Near-vertical line pair crossing the disc.
        if line_distance(p, vec2<f32>(0.18, 0.5) * size, vec2<f32>(0.06, 1.0)) < 0.5 {
            color = vec3<f32>(0.05);
        }
        return vec4<f32>(color, 1.0);
    }

    // Bright points: 8 columns x 4 rows, brightness doubling per column.
    var color = background;
    let cell = vec2<f32>((uv.x - 0.5) / 0.5 * 8.0, (uv.y - 0.30) / 0.70 * 4.0);
    let col = floor(cell.x);
    let row = floor(cell.y);
    let cell_center = vec2<f32>(0.5 + (col + 0.5) / 8.0 * 0.5, 0.30 + (row + 0.5) / 4.0 * 0.70) * size;
    let radius = 1.0 + row; // 1, 2, 3, 4 px
    if distance(p, cell_center) < radius {
        color = vec3<f32>(exp2(col + 1.0)); // 2 .. 256
        if row == 3.0 {
            color *= vec3<f32>(1.0, 0.55, 0.3);
        }
    }
    return vec4<f32>(color, 1.0);
}
