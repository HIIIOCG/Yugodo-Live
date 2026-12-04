// ① ② ③ applied to the scene colour: C0 -> C3 (still linear HDR).

@group(0) @binding(0) var scene: texture_2d<f32>;
@group(0) @binding(1) var mask_id: texture_2d<f32>;
@group(0) @binding(2) var parts: texture_2d<f32>;
@group(0) @binding(3) var ao: texture_2d<f32>;
@group(0) @binding(4) var<storage, read> luts: array<f32>;
@group(0) @binding(5) var<uniform> yugo: YugoParams;
// The grade's metering result (texel 2: a = exposure); read only in scene
// integration with metering on.
@group(0) @binding(6) var grade_state: texture_2d<f32>;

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

// Scene integration (yugo_common.wgsl): ① ② as they are, on the working
// space; ③ darkens towards the character's own colour (the hue kept, a
// little more saturated, like a toon shade colour: never the grey of a
// desaturated curve) and only where the light is ambient: the lit side,
// which the occlusion of ambient light does not touch, keeps its colour.
fn scene_base(source: vec3<f32>, m: f32, sr: vec2<f32>, occlusion: f32) -> vec3<f32> {
    let e = work_exposure();
    let w0 = work_in(source, e);
    var w = w0;
    if yugo.sep_shadow.x > 0.0 && sr.r > 0.0 {
        w = mix(w, mix(w, curve(CURVE_TOON_DARK, w), sr.r), sr.r);
    }
    if yugo.sep_rim.x > 0.0 && sr.g > 0.0 {
        w = mix(w, mix(w, curve(CURVE_TOON_LIGHT, w), sr.g), sr.g);
    }
    if yugo.ao_blend.x > 0.0 && m > 0.0 {
        let lum = max(luma_of(w), 1e-4);
        let darker = clamp(luma_of(curve(CURVE_AO, w)) / lum, 0.0, 1.0);
        let dark = max(saturate_by(w * darker, 1.1), vec3<f32>(0.0));
        let lit = smoothstep(0.45, 0.85, max(w.r, max(w.g, w.b)));
        let k = m * yugo.ao_blend.x * (1.0 - lit);
        w = mix(w, mix(dark, w, occlusion), k);
    }
    return work_out(source, w0, w, e);
}

// HSV saturation x s, keeping hue and value.
fn saturate_by(c: vec3<f32>, s: f32) -> vec3<f32> {
    let v = max(c.r, max(c.g, c.b));
    return v - (v - c) * s;
}

@fragment
fn fs_base(in: VertexOutput) -> @location(0) vec4<f32> {
    let texel = vec2<i32>(in.position.xy);
    let source = textureLoad(scene, texel, 0);
    var c = max(source.rgb, vec3<f32>(0.0));
    let m = textureLoad(mask_id, texel, 0).a;
    let sr = textureLoad(parts, texel, 0).rg;
    if yugo.work.x > 0.5 {
        var occlusion = 1.0;
        if yugo.ao_blend.x > 0.0 && m > 0.0 {
            let ao_size = vec2<f32>(textureDimensions(ao));
            let ao_texel = min(vec2<i32>((vec2<f32>(texel) + 0.5) * ao_size * yugo.size.zw), vec2<i32>(ao_size) - 1);
            occlusion = textureLoad(ao, ao_texel, 0).r;
        }
        return vec4<f32>(scene_base(c, m, sr, occlusion), source.a);
    }
    // ① ColorToonDark: curve factor and mix factor are both S.
    if yugo.sep_shadow.x > 0.0 && sr.r > 0.0 {
        c = mix(c, mix(c, curve(CURVE_TOON_DARK, c), sr.r), sr.r);
    }
    // ② ColorToonLight.
    if yugo.sep_rim.x > 0.0 && sr.g > 0.0 {
        c = mix(c, mix(c, curve(CURVE_TOON_LIGHT, c), sr.g), sr.g);
    }
    // ③ ColorAO.
    if yugo.ao_blend.x > 0.0 && m > 0.0 {
        let k = m * yugo.ao_blend.x;
        // The AO texture may be smaller (screen-space AO is half size).
        let ao_size = vec2<f32>(textureDimensions(ao));
        let ao_texel = min(vec2<i32>((vec2<f32>(texel) + 0.5) * ao_size * yugo.size.zw), vec2<i32>(ao_size) - 1);
        let occlusion = textureLoad(ao, ao_texel, 0).r;
        let dark = saturate_by(curve(CURVE_AO, c), 0.7);
        c = mix(c, mix(dark, c, occlusion), k);
    }
    return vec4<f32>(c, source.a);
}
