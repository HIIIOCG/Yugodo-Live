// The studio stage (stage.rs): a radial gradient backdrop and an endless
// floor with fading grid lines, the characters' shadow and contact shadows.
// pbr::SHADING_WGSL is prepended (`Shadow`, `shadow_map_visibility`).

struct Stage {
    inv_view_proj: mat4x4<f32>,
    // xyz the eye, w the floor's height.
    eye: vec4<f32>,
    // Target size in pixels, backdrop centre (0..1).
    screen: vec4<f32>,
    center_color: vec4<f32>,
    // xy the characters' centre (x, z), z fade radius, w grid spacing (m).
    focus: vec4<f32>,
    // x characters with a contact shadow, yz light pool centre, w radius.
    count: vec4<f32>,
    // xy feet centre (x, z), zw half extent.
    feet: array<vec4<f32>, 8>,
};

@group(0) @binding(0) var<uniform> stage: Stage;

@group(1) @binding(5) var shadow_static: texture_depth_2d;
@group(1) @binding(6) var shadow_dynamic: texture_depth_2d;
@group(1) @binding(7) var shadow_sampler: sampler_comparison;
@group(1) @binding(8) var<uniform> shadow: Shadow;

struct VsOut {
    @builtin(position) position: vec4<f32>,
};

@vertex
fn vs_stage(@builtin(vertex_index) index: u32) -> VsOut {
    // One triangle over the screen, at the far plane (reverse-Z: 0).
    let xy = vec2<f32>(f32((index << 1u) & 2u), f32(index & 2u)) * 2.0 - 1.0;
    var out: VsOut;
    out.position = vec4<f32>(xy, 0.0, 1.0);
    return out;
}

// Grid lines at the whole numbers of `uv` (one cell = 1), `width` wide (in
// cells): the line's coverage of this pixel, filtered with the screen
// derivatives. A line never gets thinner than a pixel (it would break into
// dashes and dots); it gets fainter instead, and where the cells shrink to
// a few pixels the lines turn into the even grey they average to (no
// moire).
fn grid_lines(uv: vec2<f32>, width: f32) -> f32 {
    let d = max(vec2<f32>(length(vec2<f32>(dpdx(uv.x), dpdy(uv.x))), length(vec2<f32>(dpdx(uv.y), dpdy(uv.y)))), vec2<f32>(1e-6));
    // Distance to the nearest line and the wanted half width, in pixels.
    let px = abs(fract(uv - 0.5) - 0.5) / d;
    let want = vec2<f32>(width) / d * 0.5;
    let half = max(want, vec2<f32>(0.5));
    let dim = clamp(want / half, vec2<f32>(0.0), vec2<f32>(1.0));
    // A tent 1.5 pixels wide: the line's brightness changes little with
    // where it falls between two pixels.
    var line = clamp((half + 0.75 - px) / 1.5, vec2<f32>(0.0), vec2<f32>(1.0)) * dim;
    line = mix(line, vec2<f32>(width), smoothstep(vec2<f32>(0.18), vec2<f32>(0.5), d));
    return max(line.x, line.y);
}

fn hash(p: vec2<f32>) -> f32 {
    return fract(52.9829189 * fract(dot(p, vec2<f32>(0.06711056, 0.00583715))));
}

// The characters' shadow on the floor: soft like a big soft box, wider the
// higher the caster above the floor (searched in the dynamic map).
fn floor_shadow(world: vec3<f32>, pixel: vec2<f32>) -> f32 {
    if shadow.params.w < 0.5 {
        return 1.0;
    }
    let vp = shadow.dynamic_view_proj;
    let clip = vp * vec4<f32>(world, 1.0);
    let ndc = clip.xyz / clip.w;
    let uv = vec2<f32>(ndc.x * 0.5 + 0.5, 0.5 - ndc.y * 0.5);
    if any(uv < vec2<f32>(0.0)) || any(uv > vec2<f32>(1.0)) || ndc.z < 0.0 || ndc.z > 1.0 {
        return 1.0;
    }
    let size = vec2<f32>(textureDimensions(shadow_dynamic));
    let texel = max(shadow.params.y, 1e-5);
    let depth_scale = 1.0 / max(length(vec3<f32>(vp[0][2], vp[1][2], vp[2][2])), 1e-6);
    let rotation = hash(pixel) * 6.2831853;
    let s = sin(rotation);
    let c = cos(rotation);
    // Blockers within ~6 cm.
    let search = 0.06 / texel;
    var found = 0.0;
    var above = 0.0;
    for (var i = 0; i < 12; i++) {
        let a = (f32(i) + 0.5) * 2.39996;
        let r = sqrt((f32(i) + 0.5) / 12.0) * search;
        let t = vec2<f32>(cos(a), sin(a)) * r;
        let o = vec2<f32>(c * t.x - s * t.y, s * t.x + c * t.y) / size;
        let q = clamp(vec2<i32>((uv + o) * size), vec2<i32>(0), vec2<i32>(size) - 1);
        let d = textureLoad(shadow_dynamic, q, 0);
        if d < ndc.z - 0.0004 {
            found += 1.0;
            above += (ndc.z - d) * depth_scale;
        }
    }
    if found < 0.5 {
        return 1.0;
    }
    // Penumbra: about 3.5 degrees of spread, at least 4 mm.
    let penumbra = max((above / found) * 0.06, 0.004);
    let radius = clamp(penumbra / texel, 1.5, 48.0);
    let a = shadow_map_visibility(shadow_dynamic, shadow_sampler, vp, world, radius, rotation);
    let b = shadow_map_visibility(shadow_dynamic, shadow_sampler, vp, world, radius * 0.55, rotation + 1.3);
    return (a + b) * 0.5;
}

// Soft darkening right under each character (ambient occlusion of the feet).
fn contact(p: vec2<f32>) -> f32 {
    var lit = 1.0;
    let n = i32(stage.count.x);
    for (var i = 0; i < 8; i++) {
        if i >= n {
            break;
        }
        let f = stage.feet[i];
        let q = (p - f.xy) / f.zw;
        let r2 = dot(q, q);
        // A tight dark core and a wide soft skirt.
        let core = exp(-r2 * 2.2);
        let skirt = exp(-r2 * 0.35);
        lit *= 1.0 - clamp(core * 0.85 + skirt * 0.3, 0.0, 0.95);
    }
    return lit;
}

@fragment
fn fs_stage(in: VsOut) -> @location(0) vec4<f32> {
    let size = stage.screen.xy;
    let uv = in.position.xy / size;

    // Backdrop: radial gradient centred behind the body (in units of the
    // picture's height), corners close to black.
    let aspect = size.x / size.y;
    let rel = vec2<f32>((uv.x - stage.screen.z) * aspect, uv.y - stage.screen.w);
    let glow = exp(-dot(rel, rel) * 6.0);
    let center = stage.center_color.rgb;
    // (No rings in the dark gradient: the picture is dithered when it is
    // encoded to 8 bits, render.rs switches that on with the stage.)
    let backdrop = center * (0.1 + 0.9 * glow);

    // The view ray through this pixel.
    let ndc = vec2<f32>(uv.x * 2.0 - 1.0, 1.0 - uv.y * 2.0);
    let near = stage.inv_view_proj * vec4<f32>(ndc, 1.0, 1.0);
    let mid = stage.inv_view_proj * vec4<f32>(ndc, 0.5, 1.0);
    let eye = near.xyz / near.w;
    let dir = normalize(mid.xyz / mid.w - eye);
    let floor_y = stage.eye.w;
    let below = stage.eye.y > floor_y + 1e-3;
    let down = dir.y < -1e-4;
    let t = select(1e4, (floor_y - eye.y) / min(dir.y, -1e-4), below && down);
    let p = eye + dir * min(t, 1e4);
    let spacing = stage.focus.w;
    // Before any branch (derivatives). One cell is `spacing` metres from
    // the world's origin (10 cm), 1.5 mm lines; every tenth line (1 m) is
    // a little wider and brighter.
    let cell = p.xz / spacing;
    let minor = grid_lines(cell, 0.015);
    let major = grid_lines(cell * 0.1, 0.003);
    // The tone curve is steep in the dark: half a line's light would show
    // as far less than half. Coverage to light with the curve undone, so
    // a line between two pixels is as bright as one on a pixel.
    let lines = 0.7 * pow(minor, 0.5) + 0.6 * pow(major, 0.5);

    if !(below && down) || t > 500.0 {
        return vec4<f32>(backdrop, 1.0);
    }
    let d = length(p.xz - stage.focus.xy);
    let fade_r = stage.focus.z;
    // The floor dissolves into the backdrop: no horizon.
    let presence = exp(-pow(d / fade_r, 2.0) * 1.6);
    let lit = floor_shadow(p, in.position.xy);
    let occlusion = contact(p.xz);
    // A soft pool of the key light around the characters, the grid lines
    // brightest there; both go dark in the shadow.
    let pool = exp(-pow(length(p.xz - stage.count.yz) / stage.count.w, 2.0));
    let shade = mix(0.12, 1.0, lit) * occlusion;
    let floor_color = vec3<f32>(0.85, 0.9, 1.0) * (0.003 + 0.065 * pool * shade);
    let line_color = vec3<f32>(0.88, 0.9, 0.96) * 0.55 * (0.03 + 0.97 * pool) * mix(0.2, 1.0, lit) * mix(0.3, 1.0, occlusion);
    let color = mix(backdrop, floor_color + line_color * lines, presence);
    return vec4<f32>(max(color, vec3<f32>(0.0)), 1.0);
}
