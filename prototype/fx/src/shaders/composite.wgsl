// Composite: exposure, bloom, tone mapping and output encoding in one pass.
//
// `fs_linear` is for an sRGB target (the hardware encodes on write);
// `fs_encoded` writes sRGB-encoded values itself, for a non-sRGB target and
// for the 8-bit intermediate that FXAA reads (FXAA works on encoded values).

struct CompositeParams {
    exposure: f32,
    // Already divided by the number of bloom levels (the up chain sums them).
    bloom_intensity: f32,
    tonemap: u32,
    bloom_enabled: u32,
    // ±0.5 / 255 noise before 8-bit encoding.
    dither: u32,
    // Glow: share of the thresholded part taken from the source (0: plain
    // bloom), and the bloom threshold and knee.
    conserve: f32,
    threshold: f32,
    knee: f32,
    // Grade (grade.rs). Bit 0: white balance, exposure, highlight and
    // shadow values from `grade_state`; bit 1: contrast / saturation /
    // vibrance (and the outdoor ones); bit 2: vignette; bit 3: sharpen;
    // bit 4: outdoor exposure. 0: nothing below runs.
    grade: u32,
    contrast: f32,
    saturation: f32,
    vibrance: f32,
    vignette: f32,
    sharpen: f32,
    // Share of the white balance the characters get (1 = all of it).
    wb_characters: f32,
    // Outside the region (bit 4 / with bit 1): exposure offset in stops,
    // contrast and saturation multipliers.
    outdoor_ev: f32,
    outdoor_contrast: f32,
    outdoor_saturation: f32,
    // 1: the white balance only as far as a pixel has the cast.
    wb_cast_only: f32,
    // Local exposure (bit 5, grade_local.wgsl): the base layer's distance
    // from the global level, above / below it, is multiplied by these
    // (1 = no compression); the pivot is log2 of the level the global
    // adaptation brings the average to.
    local_highlights: f32,
    local_shadows: f32,
    local_pivot: f32,
    pad3: f32,
}

@group(0) @binding(0) var scene: texture_2d<f32>;
@group(0) @binding(1) var bloom: texture_2d<f32>;
@group(0) @binding(2) var linear_clamp: sampler;
@group(0) @binding(3) var<uniform> params: CompositeParams;
// The metering's result (grade_meter.wgsl): texel 2 = white balance gains
// (LMS) and exposure, texel 3 = highlight knee and curve, shadow lift.
@group(0) @binding(4) var grade_state: texture_2d<f32>;
// The part mask (alpha 1 on characters), or a 1 x 1 zero without one.
@group(0) @binding(5) var character_mask: texture_2d<f32>;
// The scene's view depth (alpha) and the white balance's region
// (grade_common.wgsl).
@group(0) @binding(6) var view_distance: texture_2d<f32>;
@group(0) @binding(7) var<uniform> region: GradeRegion;
// Local exposure's base layer (grade_local.wgsl): rg = bilateral base and
// the block's own mean, log2 luminance before exposure, 1/16 resolution.
@group(0) @binding(8) var local_base: texture_2d<f32>;

// The eye's local adaptation: multiplier for a pixel of (unexposed)
// luminance `own` at `uv`. The base layer is upsampled guided by the
// pixel's own luminance (blocks whose mean is far from it count little:
// no halo where a window meets its frame); its distance from the global
// level is compressed, the detail (log L - base) is kept.
fn local_exposure(uv: vec2<f32>, own: f32, exposure: f32) -> f32 {
    let dims = vec2<i32>(textureDimensions(local_base));
    let p = uv * vec2<f32>(dims) - 0.5;
    let corner = vec2<i32>(floor(p));
    let f = p - floor(p);
    let l = log2(max(own, 1e-6));
    var sum = 0.0;
    var weight = 0.0;
    var plain = 0.0;
    for (var k = 0; k < 4; k++) {
        let o = vec2<i32>(k & 1, k >> 1u);
        let t = textureLoad(local_base, clamp(corner + o, vec2<i32>(0), dims - 1), 0).rg;
        let tri = mix(1.0 - f, f, vec2<f32>(o));
        let spatial = tri.x * tri.y;
        let d = t.g - l;
        let w = spatial * exp(-d * d / (2.0 * 0.8 * 0.8));
        sum += t.r * w;
        weight += w;
        plain += t.r * spatial;
    }
    let base = (sum + plain * 1e-3) / (weight + 1e-3);
    let b = base + log2(max(exposure, 1e-8)) - params.local_pivot;
    let scale = select(params.local_shadows, params.local_highlights, b > 0.0);
    return exp2(clamp((scale - 1.0) * b, -4.0, 4.0));
}

// Sharpening as a gain on the luminance, measured on the logarithm of the
// scene's luminance (so it does not depend on exposure or white balance)
// and never past the neighbourhood's own range: no halo around a lamp.
// Applied after the tone curve, before the dither.
fn log_luma(texel: vec2<i32>, last: vec2<i32>) -> f32 {
    return log2(luminance(max(textureLoad(scene, clamp(texel, vec2<i32>(0), last), 0).rgb, vec3<f32>(0.0))) + 1e-4);
}

fn sharpen_gain(texel: vec2<i32>) -> f32 {
    let last = vec2<i32>(textureDimensions(scene)) - 1;
    let c = log_luma(texel, last);
    let n = log_luma(texel + vec2<i32>(0, -1), last);
    let s = log_luma(texel + vec2<i32>(0, 1), last);
    let w = log_luma(texel + vec2<i32>(-1, 0), last);
    let e = log_luma(texel + vec2<i32>(1, 0), last);
    let low = min(c, min(min(n, s), min(w, e)));
    let high = max(c, max(max(n, s), max(w, e)));
    let sharp = clamp(c + (c - (n + s + w + e) * 0.25) * (2.0 * params.sharpen), low, high);
    return exp2(sharp - c);
}

// Contrast on the encoded luminance around mid-grey: black, mid-grey and
// white stay where they are, and the colour keeps its hue (all three
// channels get the same gain).
fn contrast_gain(color: vec3<f32>, k: f32) -> f32 {
    let pivot = 0.46;
    let y = luminance(color);
    let v = srgb_encode(vec3<f32>(y)).x;
    var curved = 1.0 - (1.0 - pivot) * pow(max(1.0 - v, 0.0) / (1.0 - pivot), k);
    if v < pivot {
        // A toe: the deepest shadows keep their slope (k > 1 would crush
        // the separation between near-black values, so dark plastic, a
        // black case and a dark desk turned into one flat black that the
        // ungraded picture still told apart). Full contrast from a quarter
        // of the way up to the pivot.
        let dark = pivot * pow(v / pivot, k);
        curved = mix(v, dark, smoothstep(0.0, pivot * 0.5, v));
    }
    return srgb_decode(vec3<f32>(curved)).x / max(y, 1e-6);
}

// --- ACES: Stephen Hill's fit (BakingLab, MIT). Rows of the HLSL matrices. ---
fn rrt_and_odt_fit(v: vec3<f32>) -> vec3<f32> {
    let a = v * (v + 0.0245786) - 0.000090537;
    let b = v * (0.983729 * v + 0.4329510) + 0.238081;
    return a / b;
}

fn tonemap_aces(color: vec3<f32>) -> vec3<f32> {
    // vector * mat3x3(rows) == HLSL mul(M, v).
    let input_mat = mat3x3<f32>(
        vec3<f32>(0.59719, 0.35458, 0.04823),
        vec3<f32>(0.07600, 0.90834, 0.01566),
        vec3<f32>(0.02840, 0.13383, 0.83777),
    );
    let output_mat = mat3x3<f32>(
        vec3<f32>(1.60475, -0.53108, -0.07367),
        vec3<f32>(-0.10208, 1.10813, -0.00605),
        vec3<f32>(-0.00327, -0.07276, 1.07602),
    );
    var v = color * input_mat;
    v = rrt_and_odt_fit(v);
    v = v * output_mat;
    return clamp(v, vec3<f32>(0.0), vec3<f32>(1.0));
}

// --- AgX: polynomial approximation of Blender's AgX base (no look). ---
fn agx_contrast(x: vec3<f32>) -> vec3<f32> {
    let x2 = x * x;
    let x4 = x2 * x2;
    return 15.5 * x4 * x2 - 40.14 * x4 * x + 31.96 * x4 - 6.868 * x2 * x + 0.4298 * x2
        + 0.1191 * x - 0.00232;
}

fn tonemap_agx(color: vec3<f32>) -> vec3<f32> {
    // Column-major, as in the GLSL original.
    let agx_mat = mat3x3<f32>(
        vec3<f32>(0.842479062253094, 0.0423282422610123, 0.0423756549057051),
        vec3<f32>(0.0784335999999992, 0.878468636469772, 0.0784336),
        vec3<f32>(0.0792237451477643, 0.0791661274605434, 0.879142973793104),
    );
    let agx_mat_inv = mat3x3<f32>(
        vec3<f32>(1.19687900512017, -0.0528968517574562, -0.0529716355144438),
        vec3<f32>(-0.0980208811401368, 1.15190312990417, -0.0980434501171241),
        vec3<f32>(-0.0990297440797205, -0.0989611768448433, 1.15107367264116),
    );
    let min_ev = -12.47393;
    let max_ev = 4.026069;
    var v = agx_mat * max(color, vec3<f32>(1e-10));
    v = clamp(log2(v), vec3<f32>(min_ev), vec3<f32>(max_ev));
    v = (v - min_ev) / (max_ev - min_ev);
    v = agx_contrast(v);
    v = agx_mat_inv * v;
    // The curve ends in display (2.2 gamma) values; return linear.
    return pow(clamp(v, vec3<f32>(0.0), vec3<f32>(1.0)), vec3<f32>(2.2));
}

// --- Khronos PBR Neutral. ---
fn tonemap_neutral(color_in: vec3<f32>) -> vec3<f32> {
    let start_compression = 0.8 - 0.04;
    let desaturation = 0.15;
    var color = color_in;
    let x = min(color.r, min(color.g, color.b));
    let offset = select(0.04, x - 6.25 * x * x, x < 0.08);
    color -= offset;
    let peak = max3(color);
    if peak < start_compression {
        return clamp(color, vec3<f32>(0.0), vec3<f32>(1.0));
    }
    let d = 1.0 - start_compression;
    let new_peak = 1.0 - d * d / (peak + d - start_compression);
    color *= new_peak / peak;
    let g = 1.0 - 1.0 / (desaturation * (peak - new_peak) + 1.0);
    return clamp(mix(color, vec3<f32>(new_peak), g), vec3<f32>(0.0), vec3<f32>(1.0));
}

// The order (docs/research/channel-mixing-audit.md, "後製順序"):
// exposure -> bloom -> [outdoor exposure] -> white balance -> [highlights,
// shadows] -> vignette (all on scene-referred values) -> tone curve ->
// contrast, saturation -> sharpen -> (dither, in `encoded`).
fn composite(in: VertexOutput) -> vec4<f32> {
    let texel = vec2<i32>(in.position.xy);
    let source = textureLoad(scene, texel, 0);
    var color = max(source.rgb, vec3<f32>(0.0));
    var exposure = params.exposure;
    var balance = vec4<f32>(1.0);
    var tone = vec4<f32>(0.0);
    if (params.grade & 1u) != 0u {
        balance = textureLoad(grade_state, vec2<i32>(2, 0), 0);
        tone = textureLoad(grade_state, vec2<i32>(3, 0), 0);
        exposure = balance.a;
    }
    // 1 inside the room, 0 outside (the street through the windows, the
    // sky); 1 everywhere without a region.
    var inside = 1.0;
    if region.eye.w > 0.5 {
        // The farthest of this pixel and its four neighbours: the depth
        // comes from a temporal resolve that spreads the nearest surface a
        // pixel outwards, which would put a balanced (blue) line around
        // every window frame on the street behind it.
        let depth_last = vec2<i32>(textureDimensions(view_distance)) - 1;
        let at = vec2<i32>(in.uv * vec2<f32>(depth_last + 1));
        var depth = textureLoad(view_distance, clamp(at, vec2<i32>(0), depth_last), 0).a;
        depth = max(depth, textureLoad(view_distance, clamp(at + vec2<i32>(2, 0), vec2<i32>(0), depth_last), 0).a);
        depth = max(depth, textureLoad(view_distance, clamp(at + vec2<i32>(-2, 0), vec2<i32>(0), depth_last), 0).a);
        depth = max(depth, textureLoad(view_distance, clamp(at + vec2<i32>(0, 2), vec2<i32>(0), depth_last), 0).a);
        depth = max(depth, textureLoad(view_distance, clamp(at + vec2<i32>(0, -2), vec2<i32>(0), depth_last), 0).a);
        inside = region_weight(region, in.uv, depth);
    }
    if (params.grade & 32u) != 0u {
        color *= local_exposure(in.uv, luminance(color), exposure);
    }
    color *= exposure;
    if params.bloom_enabled != 0u {
        if params.conserve > 0.0 {
            // What the glow spreads around is taken from where it came from.
            let brightness = max3(color);
            let knee = max(params.knee, 1e-5);
            var soft = clamp(brightness - params.threshold + knee, 0.0, 2.0 * knee);
            soft = soft * soft / (4.0 * knee + 1e-5);
            let part = max(max(soft, brightness - params.threshold), 0.0) / max(brightness, 1e-5);
            color -= color * (part * params.conserve);
        }
        color += textureSampleLevel(bloom, linear_clamp, in.uv, 0.0).rgb * params.bloom_intensity;
    }
    // The outdoor grade calms the view through the windows; in a picture of
    // the outdoors itself (the camera on the street) it fades to nothing.
    var outdoor = 0.0;
    if (params.grade & 16u) != 0u {
        // How much this is a picture of the room (the metering's `room`);
        // without metering nothing measured it: as from the room.
        var room = 1.0;
        if (params.grade & 1u) != 0u {
            room = textureLoad(grade_state, vec2<i32>(4, 0), 0).g;
        }
        outdoor = (1.0 - inside) * room;
        color *= exp2(params.outdoor_ev * outdoor);
    }
    if (params.grade & 1u) != 0u {
        // White balance: scale the cone responses (Bradford adaptation).
        // What is outside the region (lit by another light) gets none;
        // characters can take only a share (1 = the same as everything).
        var gains = balance.rgb;
        var share = inside;
        if params.wb_characters < 1.0 {
            let who = textureLoad(character_mask, min(texel, vec2<i32>(textureDimensions(character_mask)) - 1), 0).a;
            share *= 1.0 - clamp(who, 0.0, 1.0) * (1.0 - params.wb_characters);
        }
        if params.wb_cast_only > 0.5 {
            // Only as far as the pixel has the cast: how far its colour
            // leans towards the light's (in log cone space, 0 = neutral or
            // the other way, 1 = the light's own colour or beyond). A sill
            // or a dress lit by daylight in a lamp-lit room stays as it is
            // instead of turning blue; a wall with the cast loses it.
            let light = exp2(textureLoad(grade_state, vec2<i32>(0, 0), 0).rgb) * RGB_TO_LMS;
            let white = vec3<f32>(1.0) * RGB_TO_LMS;
            var axis = log(light / white);
            axis -= vec3<f32>((axis.x + axis.y + axis.z) / 3.0);
            var lean = log(max(color * RGB_TO_LMS, vec3<f32>(1e-5)) / white);
            lean -= vec3<f32>((lean.x + lean.y + lean.z) / 3.0);
            let size = dot(axis, axis);
            if size > 1e-5 {
                share *= clamp(1.25 * dot(lean, axis) / size, 0.0, 1.0);
            }
        }
        if share < 1.0 {
            gains = mix(vec3<f32>(1.0), gains, share);
        }
        color = max(((color * RGB_TO_LMS) * gains) * LMS_TO_RGB, vec3<f32>(0.0));
        // Highlights: above the knee the brightest channel is compressed so
        // the bright end of the picture arrives where the tone curve still
        // tells one brightness from the next (the neutral curve alone clips
        // the sun patches on a pale floor). Metered: nothing happens in a
        // picture whose bright end is already under that point.
        let peak = max3(color);
        if tone.g > 0.0 && peak > tone.r {
            color *= (tone.r + tone.b * log(1.0 + tone.g * (peak - tone.r))) / peak;
        }
        // Shadows: a gamma that is strongest near black and gone at
        // mid-grey (black stays black).
        let lum = luminance(color);
        if tone.a > 0.0 && lum < SHADOW_PIVOT {
            let t = max(lum / SHADOW_PIVOT, 1e-6);
            color *= pow(t, -tone.a * (1.0 - t));
        }
    }
    if (params.grade & 4u) != 0u {
        // Vignette on the scene's light, as a lens does it.
        let d = in.uv * 2.0 - 1.0;
        color *= 1.0 - params.vignette * smoothstep(0.3, 1.0, dot(d, d) * 0.5);
    }
    switch params.tonemap {
        case 1u: { color = tonemap_neutral(color); }
        case 2u: { color = tonemap_aces(color); }
        case 3u: { color = tonemap_agx(color); }
        default: { color = clamp(color, vec3<f32>(0.0), vec3<f32>(1.0)); }
    }
    if (params.grade & 2u) != 0u {
        let outside = outdoor;
        let contrast = params.contrast * mix(1.0, params.outdoor_contrast, outside);
        if contrast != 1.0 {
            color *= contrast_gain(color, contrast);
        }
        // Vibrance: the less saturated a colour is, the more it gets.
        let hi = max3(color);
        let lo = min(color.r, min(color.g, color.b));
        let amount = params.saturation * mix(1.0, params.outdoor_saturation, outside)
            * (1.0 + params.vibrance * (1.0 - (hi - lo) / max(hi, 1e-5)));
        color = clamp(mix(vec3<f32>(luminance(color)), color, amount), vec3<f32>(0.0), vec3<f32>(1.0));
    }
    if (params.grade & 8u) != 0u {
        color = clamp(color * sharpen_gain(texel), vec3<f32>(0.0), vec3<f32>(1.0));
    }
    return vec4<f32>(color, clamp(source.a, 0.0, 1.0));
}

// Interleaved gradient noise (Jimenez 2014), -0.5 .. 0.5 LSB of 8 bits.
fn dither_noise(p: vec2<f32>) -> f32 {
    let n = fract(52.9829189 * fract(dot(p, vec2<f32>(0.06711056, 0.00583715))));
    return (n - 0.5) / 255.0;
}

fn encoded(in: VertexOutput) -> vec4<f32> {
    let c = composite(in);
    var e = srgb_encode(c.rgb);
    if params.dither != 0u {
        e = clamp(e + dither_noise(in.position.xy), vec3<f32>(0.0), vec3<f32>(1.0));
    }
    return vec4<f32>(e, c.a);
}

@fragment
fn fs_linear(in: VertexOutput) -> @location(0) vec4<f32> {
    if params.dither == 0u {
        return composite(in);
    }
    let e = encoded(in);
    return vec4<f32>(srgb_decode(e.rgb), e.a);
}

@fragment
fn fs_encoded(in: VertexOutput) -> @location(0) vec4<f32> {
    return encoded(in);
}
