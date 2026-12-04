// ④ - ⑨: everything after the base colour, per pixel. C3 in, C9 out.

@group(0) @binding(0) var c3_tex: texture_2d<f32>;
@group(0) @binding(1) var mask_id: texture_2d<f32>;
@group(0) @binding(2) var env_tex: texture_2d<f32>;
@group(0) @binding(3) var small_masks: texture_2d<f32>;
@group(0) @binding(4) var large_masks: texture_2d<f32>;
@group(0) @binding(5) var linear_clamp: sampler;
@group(0) @binding(6) var<storage, read> luts: array<f32>;
@group(0) @binding(7) var<uniform> yugo: YugoParams;
// The grade's metering result (texel 2: a = exposure); read only in scene
// integration with metering on.
@group(0) @binding(8) var grade_state: texture_2d<f32>;

fn work_exposure() -> f32 {
    var e = yugo.work.y;
    if yugo.work.w > 0.5 {
        let metered = textureLoad(grade_state, vec2<i32>(2, 0), 0).a;
        if metered > 0.0 {
            e = metered;
        }
    }
    return max(e, 1e-4);
}

fn mask_at(at: vec2<i32>) -> f32 {
    let size = vec2<i32>(textureDimensions(mask_id));
    return textureLoad(mask_id, clamp(at, vec2<i32>(0), size - 1), 0).a;
}

fn soft_light(a: vec3<f32>, b: vec3<f32>, f: f32) -> vec3<f32> {
    let screen = vec3<f32>(1.0) - (vec3<f32>(1.0) - a) * (vec3<f32>(1.0) - b);
    return mix(a, (vec3<f32>(1.0) - a) * b * a + a * screen, f);
}

// Blurred mask channel at full-resolution pixel p + offset, 0 outside the
// image. `factor` is how many full-resolution pixels one texel of `t` covers
// (its size is rounded up, so plain UVs would drift towards the far edge).
// The mask chains are 32-bit float (half floats lost up to 3 steps of the
// drop shadow near black, where the result goes as 1 - f^2), which is not
// filterable, so the bilinear lookup is done here.
fn mask_load(t: texture_2d<f32>, at: vec2<i32>, channel: u32) -> f32 {
    let size = vec2<i32>(textureDimensions(t));
    let v = textureLoad(t, clamp(at, vec2<i32>(0), size - 1), 0);
    return select(v.g, v.r, channel == 0u);
}

fn blurred(t: texture_2d<f32>, factor: f32, p: vec2<f32>, offset: vec2<f32>, channel: u32) -> f32 {
    let q = p + offset;
    if !inside(q * yugo.size.zw) {
        return 0.0;
    }
    let st = q / factor - 0.5;
    let i = vec2<i32>(floor(st));
    let f = st - floor(st);
    let a = mix(mask_load(t, i, channel), mask_load(t, i + vec2<i32>(1, 0), channel), f.x);
    let b = mix(mask_load(t, i + vec2<i32>(0, 1), channel), mask_load(t, i + vec2<i32>(1, 1), channel), f.x);
    return mix(a, b, f.y);
}

// Yugo's ColorLighten: lift the base colour, soft-light it with a colour.
fn color_lighten(c: vec3<f32>, base: vec3<f32>, tint: vec3<f32>, m: f32) -> vec3<f32> {
    let a = mix(base, curve(CURVE_LIGHTEN, base), m);
    return mix(c, soft_light(a, tint, m), m);
}

// Yugo's ColorDarken: pull towards base * colour.
fn color_darken(c: vec3<f32>, base: vec3<f32>, tint: vec3<f32>, f: f32) -> vec3<f32> {
    return mix(c, mix(base, base * tint, f), f);
}

// Scene integration's lighten: the whole lift and soft light on the
// colour as it is now, mixed in once by `k`. (Yugo's ColorLighten uses its
// factor three times, k^3: a 0.5 rim was an eighth; and it starts again
// from the colour before ⑤, undoing it.)
fn lighten_once(c: vec3<f32>, tint: vec3<f32>, k: f32) -> vec3<f32> {
    return mix(c, soft_light(curve(CURVE_LIGHTEN, c), tint, 1.0), k);
}

// Scene integration (yugo_common.wgsl `work_in`): the character stands in
// a lit room. Every effect works on the result of the one before (layers
// stacked in order) and uses its strength once.
// ④ a light wrap: the blurred background's light added along the inside
//   of the silhouette (a few pixels), not a multiply of the whole body;
// ⑤ ⑥ ⑨ as they are, on the working space (soft light and screen stay
//   inside 0..1);
// ⑦ ⑧ a share of their strength, shading towards the dark tone of the
//   light around (screened with the card's colour: black gives that tone,
//   never black), on the picture itself.
fn scene_final(p: vec2<f32>, texel: vec2<i32>, source: vec4<f32>, m: f32) -> vec4<f32> {
    let e = work_exposure();
    let w0 = work_in(source.rgb, e);
    var c = w0;
    var ambient = vec3<f32>(0.0);
    let need_ambient = yugo.ao_blend.y > 0.0 || yugo.drop.w > 0.0 || yugo.dark.w > 0.0;
    if need_ambient {
        ambient = work_in(textureSampleLevel(env_tex, linear_clamp, p / (yugo.flags.w * vec2<f32>(textureDimensions(env_tex))), 0.0).rgb, e);
    }
    if yugo.ao_blend.y > 0.0 && m > 0.0 {
        // How much of the ring around this pixel is outside the character.
        let r = max(yugo.work.z, 1.0);
        var outside = 0.0;
        for (var i = 0; i < 8; i++) {
            let a = f32(i) * 0.78539816;
            outside += 1.0 - mask_at(vec2<i32>(p + vec2<f32>(cos(a), sin(a)) * r));
        }
        let edge = m * outside / 8.0;
        c += ambient * (edge * yugo.ao_blend.y * yugo.work2.y);
    }
    if yugo.tint.w > 0.0 {
        let k = m * yugo.tint.w;
        let v = c * yugo.tint.rgb;
        let t = ramp2(avg3(v), 0.0855, 0.3342, 0.5246);
        c = mix(c, mix(v, c, t), k);
    }
    if yugo.rim_light.w > 0.0 {
        let g = yugo.rim_light_geo;
        let inner = dilate_blurred(blurred(small_masks, yugo.flags.y, p, g.xy, 0u), g.w, g.z);
        let mi = clamp(m - inner, 0.0, 1.0) * yugo.rim_light.w;
        c = lighten_once(c, yugo.rim_light.rgb, mi);
    }
    let shade = ambient_shade(ambient);
    var outer_dark = 0.0;
    if yugo.drop.w > 0.0 {
        let g = yugo.drop_geo;
        let outer = dilate_blurred(blurred(small_masks, yugo.flags.y, p, g.xy, 1u), g.w, g.z);
        let f = clamp(outer - m, 0.0, 1.0) * yugo.drop.w * yugo.work2.x;
        c = mix(c, c * (yugo.drop.rgb + (1.0 - yugo.drop.rgb) * shade), f);
        outer_dark = max(outer_dark, f);
    }
    if yugo.dark.w > 0.0 {
        let g = yugo.dark_geo;
        let outer = dilate_blurred(blurred(large_masks, yugo.flags.z, p, g.xy, 0u), g.w, g.z);
        let f = clamp(outer - m, 0.0, 1.0) * yugo.dark.w * yugo.work2.x;
        c = mix(c, c * (yugo.dark.rgb + (1.0 - yugo.dark.rgb) * shade), f);
        outer_dark = max(outer_dark, f);
    }
    if yugo.light.w > 0.0 {
        let g = yugo.light_geo;
        let outer = dilate_blurred(blurred(large_masks, yugo.flags.z, p, g.xy, 1u), g.w, g.z);
        let f = clamp(outer - m, 0.0, 1.0) * yugo.light.w;
        c = lighten_once(c, yugo.light.rgb, f);
    }
    var alpha = source.a;
    if yugo.flags.x > 0.0 {
        alpha = max(alpha, outer_dark);
    }
    return vec4<f32>(work_out(source.rgb, w0, c, e), alpha);
}

@fragment
fn fs_final(in: VertexOutput) -> @location(0) vec4<f32> {
    let p = in.position.xy;
    let texel = vec2<i32>(p);
    let source = textureLoad(c3_tex, texel, 0);
    let c3 = source.rgb;
    let m = textureLoad(mask_id, texel, 0).a;
    if yugo.work.x > 0.5 {
        return scene_final(p, texel, source, m);
    }

    // ④ scene colour blend; its result B is the base of everything after.
    var b = c3;
    if yugo.ao_blend.y > 0.0 {
        let k = m * yugo.ao_blend.y;
        let env = textureSampleLevel(env_tex, linear_clamp, p / (yugo.flags.w * vec2<f32>(textureDimensions(env_tex))), 0.0).rgb;
        let v = c3 * env;
        let t = ramp2(avg3(v), 0.0855, 0.3342, 0.448);
        let q = curve(CURVE_SCENE_BLEND_1, mix(v, c3, t));
        let mixed = mix(c3, q, k);
        b = mix(mixed, curve(CURVE_SCENE_BLEND_2, mixed), k);
    }
    var c = b;

    // ⑤ tint (Yugo "GradientColor").
    if yugo.tint.w > 0.0 {
        let k = m * yugo.tint.w;
        let v = b * yugo.tint.rgb;
        let t = ramp2(avg3(v), 0.0855, 0.3342, 0.5246);
        c = mix(b, mix(v, b, t), k);
    }

    // ⑥ rim light: inside the outline, I = M - blur(erode(shift(M))).
    if yugo.rim_light.w > 0.0 {
        let g = yugo.rim_light_geo;
        let inner = dilate_blurred(blurred(small_masks, yugo.flags.y, p, g.xy, 0u), g.w, g.z);
        let mi = clamp(m - inner, 0.0, 1.0) * yugo.rim_light.w;
        c = color_lighten(c, b, yugo.rim_light.rgb, mi);
    }

    // ⑦ secondary shadow: outside the outline, E = blur(dilate(shift(M))) - M.
    var outer_dark = 0.0;
    if yugo.drop.w > 0.0 {
        let g = yugo.drop_geo;
        let outer = dilate_blurred(blurred(small_masks, yugo.flags.y, p, g.xy, 1u), g.w, g.z);
        let f = clamp(outer - m, 0.0, 1.0) * yugo.drop.w;
        c = color_darken(c, b, yugo.drop.rgb, f);
        outer_dark = max(outer_dark, f);
    }

    // ⑧ dark halo.
    if yugo.dark.w > 0.0 {
        let g = yugo.dark_geo;
        let outer = dilate_blurred(blurred(large_masks, yugo.flags.z, p, g.xy, 0u), g.w, g.z);
        let f = clamp(outer - m, 0.0, 1.0) * yugo.dark.w;
        c = color_darken(c, b, yugo.dark.rgb, f);
        outer_dark = max(outer_dark, f);
    }

    // ⑨ light halo.
    if yugo.light.w > 0.0 {
        let g = yugo.light_geo;
        let outer = dilate_blurred(blurred(large_masks, yugo.flags.z, p, g.xy, 1u), g.w, g.z);
        let f = clamp(outer - m, 0.0, 1.0) * yugo.light.w;
        c = color_lighten(c, b, yugo.light.rgb, f);
    }

    var alpha = source.a;
    if yugo.flags.x > 0.0 {
        alpha = max(alpha, outer_dark);
    }
    return vec4<f32>(c, alpha);
}
