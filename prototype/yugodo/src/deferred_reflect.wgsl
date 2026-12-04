// Deferred renderer (render/deferred.rs): `rt_reflection` (rt_reflect.wgsl)
// read from the half-resolution traced, accumulated and denoised result
// (deferred_apply.wgsl) instead of tracing in the fragment. Same contract:
// rgb display units, a = how much of the probe / SSR it replaces, and
// `rt_hit_distance` set. Appended after rt_reflect.wgsl (ray query only).

fn deferred_rt_reflection(world: vec3<f32>, n: vec3<f32>, r: vec3<f32>, roughness: f32, pixel: vec2<f32>) -> vec4<f32> {
    if !deferred_on() {
        return rt_reflection(world, n, r, roughness);
    }
    rt_hit_distance = 1e9;
    if arrayLength(&rt_info) < 4u || rt_info[0] == 0u {
        return vec4<f32>(0.0);
    }
    let roughest = bitcast<f32>(rt_info[1]);
    let weight = 1.0 - smoothstep(roughest * 0.6, roughest, roughness);
    if weight <= 0.0 || dot(r, n) <= 0.0 {
        return vec4<f32>(0.0);
    }
    let got = deferred_upsample(deferred_reflect_tex, pixel, deferred_view_depth(world));
    if got.a <= 0.0 {
        // Nothing traced here (an edge the half-resolution grid missed).
        return rt_reflection(world, n, r, roughness);
    }
    rt_hit_distance = got.a;
    return vec4<f32>(got.rgb, weight);
}

fn deferred_luma(c: vec3<f32>) -> f32 {
    return dot(c, vec3<f32>(0.2126, 0.7152, 0.0722));
}

// The deferred renderer's one specular pipeline (instead of
// `prop_reflection`'s three blended sources): below the traced roughness
// the half-resolution GGX-sampled ray (hit lit like the camera sees it:
// sun and lamps with shadows, the baked volume, emission), fading over the
// last 0.3 of roughness into the room probe, whose brightness is first
// brought to the diffuse light actually here (`gi`, when that is the whole
// diffuse light: traced or baked), so the probe cannot lay a bright veil
// over dark corners and both sides of the fade carry about the same energy.
// The screen-space trace only adds what the ray cannot see (characters,
// not in the TLAS), on near-mirror surfaces, where it hits nearer.
fn deferred_prop_reflection(world: vec3<f32>, n: vec3<f32>, r: vec3<f32>, roughness: f32, sky: vec3<f32>, visibility: f32, pixel: vec2<f32>, gi: vec4<f32>, gi_whole: f32) -> vec3<f32> {
    if !deferred_on() {
        return prop_reflection(world, n, r, roughness, sky, visibility, pixel);
    }
    // Resolved at half resolution (deferred.wgsl `resolve_reflection`):
    // one fetch; 0 where it skipped (rougher than 0.85: nothing to add).
    if arrayLength(&rt_info) >= 4u && rt_info[0] != 0u {
        if roughness > 0.85 {
            return vec3<f32>(0.0);
        }
        let got = deferred_upsample(deferred_reflect_tex, pixel, deferred_view_depth(world));
        if got.a > 0.0 {
            rt_hit_distance = select(got.a, 1e9, got.a > 1e5);
            var resolved = got.rgb;
            // Without a bake the compute pass cannot know the diffuse light
            // here: bring its probe share to it now (the baked case is done
            // there: one fetch).
            if !gi_volume_on() && gi_whole > 0.5 {
                let probe = probe_reflection(world, r, roughness, sky);
                let around = deferred_luma(probe_reflection(world, n, 1.0, sky));
                let k = clamp(deferred_luma(gi.rgb) / max(around, 1e-4), 0.0, 1.0);
                let roughest = bitcast<f32>(rt_info[1]);
                let w = select(1.0 - smoothstep(max(roughest - 0.3, 0.0), roughest, roughness), 0.0, got.a > 1e5);
                resolved = max(resolved + (1.0 - w) * (k - 1.0) * probe, vec3<f32>(0.0));
            }
            var out = resolved * visibility;
            // Mirrors only: what the rays cannot see (characters), nearer.
            if roughness < 0.08 {
                ssr_max_len = rt_hit_distance + 0.05;
                let s = ssr_trace(world + n * 0.01, r, roughness, pixel);
                if ssr_hit_distance > 0.15 && ssr_hit_distance < rt_hit_distance - 0.05 {
                    out = mix(out, s.rgb, s.a);
                }
            }
            return out;
        }
    }
    var probe = probe_reflection(world, r, roughness, sky);
    if gi_whole > 0.5 {
        // The probe's own light around the normal (its blurriest mip) vs.
        // the light that really arrives here.
        let around = deferred_luma(probe_reflection(world, n, 1.0, sky));
        probe *= clamp(deferred_luma(gi.rgb) / max(around, 1e-4), 0.0, 1.0);
    }
    probe *= visibility;
    rt_hit_distance = 1e9;
    var traced = vec4<f32>(0.0);
    if arrayLength(&rt_info) >= 4u && rt_info[0] != 0u && dot(r, n) > 0.0 {
        let roughest = bitcast<f32>(rt_info[1]);
        // A wide fade (the last 0.3 of roughness): the traced lobe and the
        // probe's mip differ a little in brightness; spread over a wide
        // range no step shows.
        let weight = 1.0 - smoothstep(max(roughest - 0.3, 0.0), roughest, roughness);
        if weight > 0.0 {
            let got = deferred_upsample(deferred_reflect_tex, pixel, deferred_view_depth(world));
            if got.a > 0.0 {
                traced = vec4<f32>(got.rgb, weight);
                rt_hit_distance = got.a;
            }
        }
    }
    var out = mix(probe, traced.rgb, traced.a);
    if roughness < 0.15 {
        ssr_max_len = select(1e9, rt_hit_distance + 0.05, traced.a > 0.0);
        let s = ssr_trace(world + n * 0.01, r, roughness, pixel);
        if ssr_hit_distance > 0.15 && ssr_hit_distance < rt_hit_distance - 0.05 {
            out = mix(out, s.rgb, s.a * (1.0 - smoothstep(0.06, 0.15, roughness)));
        }
    }
    return out;
}
