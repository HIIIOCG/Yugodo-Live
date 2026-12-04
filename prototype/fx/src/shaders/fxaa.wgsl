// FXAA 3.11 (Timothy Lottes), "quality" variant with 12 search steps.
//
// The source holds sRGB-encoded values in a plain UNORM texture, so luma is
// measured perceptually as FXAA expects. `fs_linear` decodes before writing
// to an sRGB target; `fs_encoded` writes the encoded values unchanged.
// Every sample uses an explicit LOD: the edge search loops in non-uniform
// control flow, where implicit derivatives are not allowed.

@group(0) @binding(0) var source: texture_2d<f32>;
@group(0) @binding(1) var linear_clamp: sampler;

const EDGE_THRESHOLD_MIN: f32 = 0.0312;
const EDGE_THRESHOLD_MAX: f32 = 0.125;
const SUBPIXEL_QUALITY: f32 = 0.75;
const ITERATIONS: i32 = 12;

fn step_size(i: i32) -> f32 {
    switch i {
        case 0, 1, 2, 3, 4: { return 1.0; }
        case 5: { return 1.5; }
        case 6, 7, 8, 9: { return 2.0; }
        case 10: { return 4.0; }
        default: { return 8.0; }
    }
}

fn sample_at(uv: vec2<f32>) -> vec4<f32> {
    return textureSampleLevel(source, linear_clamp, uv, 0.0);
}

fn luma(c: vec3<f32>) -> f32 {
    return dot(c, vec3<f32>(0.299, 0.587, 0.114));
}

fn luma_at(uv: vec2<f32>, offset: vec2<f32>, texel: vec2<f32>) -> f32 {
    return luma(sample_at(uv + offset * texel).rgb);
}

fn fxaa(frag: vec2<f32>) -> vec4<f32> {
    let texel = 1.0 / vec2<f32>(textureDimensions(source));
    let uv = frag * texel;
    let center = sample_at(uv);
    let l_c = luma(center.rgb);

    // "m" = minus, "p" = plus along x / y (y grows downwards).
    let l_ym = luma_at(uv, vec2<f32>(0.0, -1.0), texel);
    let l_yp = luma_at(uv, vec2<f32>(0.0, 1.0), texel);
    let l_xm = luma_at(uv, vec2<f32>(-1.0, 0.0), texel);
    let l_xp = luma_at(uv, vec2<f32>(1.0, 0.0), texel);

    let l_min = min(l_c, min(min(l_ym, l_yp), min(l_xm, l_xp)));
    let l_max = max(l_c, max(max(l_ym, l_yp), max(l_xm, l_xp)));
    let range = l_max - l_min;
    if range < max(EDGE_THRESHOLD_MIN, l_max * EDGE_THRESHOLD_MAX) {
        return center;
    }

    let l_xm_ym = luma_at(uv, vec2<f32>(-1.0, -1.0), texel);
    let l_xp_yp = luma_at(uv, vec2<f32>(1.0, 1.0), texel);
    let l_xm_yp = luma_at(uv, vec2<f32>(-1.0, 1.0), texel);
    let l_xp_ym = luma_at(uv, vec2<f32>(1.0, -1.0), texel);

    let l_y = l_ym + l_yp;
    let l_x = l_xm + l_xp;
    let l_left = l_xm_ym + l_xm_yp;
    let l_right = l_xp_ym + l_xp_yp;
    let l_top = l_xm_ym + l_xp_ym;
    let l_bottom = l_xm_yp + l_xp_yp;

    // A horizontal edge has its gradient along y.
    let edge_h = abs(-2.0 * l_xm + l_left) + abs(-2.0 * l_c + l_y) * 2.0 + abs(-2.0 * l_xp + l_right);
    let edge_v = abs(-2.0 * l_ym + l_top) + abs(-2.0 * l_c + l_x) * 2.0 + abs(-2.0 * l_yp + l_bottom);
    let horizontal = edge_h >= edge_v;

    let l_neg = select(l_xm, l_ym, horizontal);
    let l_pos = select(l_xp, l_yp, horizontal);
    let g_neg = l_neg - l_c;
    let g_pos = l_pos - l_c;
    let neg_steeper = abs(g_neg) >= abs(g_pos);
    let gradient_scaled = 0.25 * max(abs(g_neg), abs(g_pos));

    var step_len = select(texel.x, texel.y, horizontal);
    var l_local_avg = 0.0;
    if neg_steeper {
        step_len = -step_len;
        l_local_avg = 0.5 * (l_neg + l_c);
    } else {
        l_local_avg = 0.5 * (l_pos + l_c);
    }

    // Move half a pixel onto the edge, then search both ways along it.
    var uv_edge = uv;
    if horizontal {
        uv_edge.y += step_len * 0.5;
    } else {
        uv_edge.x += step_len * 0.5;
    }
    let along = select(vec2<f32>(0.0, texel.y), vec2<f32>(texel.x, 0.0), horizontal);

    var uv1 = uv_edge - along;
    var uv2 = uv_edge + along;
    var end1 = luma(sample_at(uv1).rgb) - l_local_avg;
    var end2 = luma(sample_at(uv2).rgb) - l_local_avg;
    var reached1 = abs(end1) >= gradient_scaled;
    var reached2 = abs(end2) >= gradient_scaled;

    for (var i = 1; i < ITERATIONS; i++) {
        if reached1 && reached2 {
            break;
        }
        if !reached1 {
            uv1 -= along * step_size(i);
            end1 = luma(sample_at(uv1).rgb) - l_local_avg;
            reached1 = abs(end1) >= gradient_scaled;
        }
        if !reached2 {
            uv2 += along * step_size(i);
            end2 = luma(sample_at(uv2).rgb) - l_local_avg;
            reached2 = abs(end2) >= gradient_scaled;
        }
    }

    let d1 = select(uv.y - uv1.y, uv.x - uv1.x, horizontal);
    let d2 = select(uv2.y - uv.y, uv2.x - uv.x, horizontal);
    let toward1 = d1 < d2;
    let d_final = min(d1, d2);
    let thickness = d1 + d2;
    let pixel_offset = -d_final / thickness + 0.5;

    let center_smaller = l_c < l_local_avg;
    let end_luma = select(end2, end1, toward1);
    let good_variation = (end_luma < 0.0) != center_smaller;
    var final_offset = select(0.0, pixel_offset, good_variation);

    // Sub-pixel aliasing (single-pixel features).
    let l_avg = (1.0 / 12.0) * (2.0 * (l_y + l_x) + l_left + l_right);
    let sub1 = clamp(abs(l_avg - l_c) / range, 0.0, 1.0);
    let sub2 = (-2.0 * sub1 + 3.0) * sub1 * sub1;
    let sub_final = sub2 * sub2 * SUBPIXEL_QUALITY;
    final_offset = max(final_offset, sub_final);

    var uv_final = uv;
    if horizontal {
        uv_final.y += final_offset * step_len;
    } else {
        uv_final.x += final_offset * step_len;
    }
    return vec4<f32>(sample_at(uv_final).rgb, center.a);
}

@fragment
fn fs_linear(in: VertexOutput) -> @location(0) vec4<f32> {
    let c = fxaa(in.position.xy);
    return vec4<f32>(srgb_decode(c.rgb), c.a);
}

@fragment
fn fs_encoded(in: VertexOutput) -> @location(0) vec4<f32> {
    return fxaa(in.position.xy);
}
