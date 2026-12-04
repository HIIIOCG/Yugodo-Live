// "PBR 寫實": the character's materials as glTF metallic-roughness PBR, lit
// with the same light as a PBR scene: the main light (the sun), the scene's
// point and spot lights, and the sky's irradiance and prefiltered
// reflections (the `pbr` crate's environment, shared, not recomputed). The
// BRDF and the light functions come from `pbr::SHADING_WGSL`, prepended
// together with shader.wgsl (vertex stage, `Draw`, `Character`, textures).
//
// On top, per character: exposure and ambient multipliers, roughness and
// metallic offsets, normal-map strength, and a fill and a rim light that
// only this character receives (placed from the camera and the main light).

@group(1) @binding(5) var mr_texture: texture_2d<f32>;
@group(1) @binding(6) var mr_sampler: sampler;
@group(1) @binding(7) var normal_texture: texture_2d<f32>;
@group(1) @binding(8) var normal_sampler: sampler;
@group(1) @binding(9) var occlusion_texture: texture_2d<f32>;
@group(1) @binding(10) var occlusion_sampler: sampler;
@group(1) @binding(11) var emissive_texture: texture_2d<f32>;
@group(1) @binding(12) var emissive_sampler: sampler;

@group(2) @binding(0) var specular_cube: texture_cube<f32>;
@group(2) @binding(1) var env_sampler: sampler;
// `env` (binding 2) is declared in shader.wgsl: the MToon pipeline binds it too.
@group(2) @binding(3) var<storage, read> lights: array<Light>;
// x: light count.
@group(2) @binding(4) var<uniform> lighting: vec4<u32>;

// A lamp's light at a point. Strips (an LED strip under a cabinet) as a
// tube: the diffuse part from the nearest point of the segment, as
// `sample_light` gives it; the specular part from the point of the tube
// nearest the reflected ray (Karis 2013, "representative point"), with the
// lobe widened by the tube's thickness so the energy stays the same. A
// glossy floor then shows the strip's reflection as a smooth streak,
// computed, instead of the ray-traced reflections finding the thin strip
// with one ray in many (flickering dots; the strip's glow is left out of
// the rays, `feature::LAMP_GLOW`).
fn lamp_shading(lamp: Light, world: vec3<f32>, n: vec3<f32>, v: vec3<f32>, n_dot_v: f32, near: LightSample, seen: f32, diffuse_color: vec3<f32>, f0: vec3<f32>, alpha: f32) -> vec3<f32> {
    let half = lamp.spot.xyz;
    if u32(lamp.position.w) != 3u || dot(half, half) < 1e-8 {
        return direct_light(n, v, n_dot_v, near, diffuse_color, f0, alpha);
    }
    // Diffuse alone from the nearest point.
    let diffuse = direct_light(n, v, n_dot_v, near, diffuse_color, f0, alpha) - direct_light(n, v, n_dot_v, near, vec3<f32>(0.0), f0, alpha);
    // The segment's point nearest the reflected ray, then the tube's
    // surface point nearest it.
    let r = reflect(-v, n);
    let l0 = lamp.position.xyz - half - world;
    let ld = half * 2.0;
    let r_ld = dot(r, ld);
    let t = clamp((dot(r, l0) * r_ld - dot(l0, ld)) / max(dot(ld, ld) - r_ld * r_ld, 1e-6), 0.0, 1.0);
    var to_light = l0 + ld * t;
    let radius = sqrt(max(lamp.spot.w, 0.0));
    let to_ray = dot(to_light, r) * r - to_light;
    to_light += to_ray * clamp(radius / max(length(to_ray), 1e-5), 0.0, 1.0);
    let distance = max(length(to_light), 1e-4);
    var window = 1.0;
    if lamp.direction.w > 0.0 {
        let ratio = distance / lamp.direction.w;
        window = clamp(1.0 - ratio * ratio * ratio * ratio, 0.0, 1.0);
        window *= window;
    }
    // Energy: the lobe as wide as the tube seen from here.
    let widened = clamp(alpha + radius / (2.0 * distance), 0.0, 1.0);
    let norm = (alpha / max(widened, 1e-4)) * (alpha / max(widened, 1e-4));
    let facing = strip_facing(lamp, to_light / distance);
    let spec = LightSample(to_light / distance, lamp.color.rgb * (window * seen * norm * facing / (distance * distance + lamp.spot.w)));
    return diffuse + direct_light(n, v, n_dot_v, spec, vec3<f32>(0.0), f0, alpha);
}

@fragment
fn fs_pbr(in: VertexOut, @builtin(front_facing) front_facing: bool) -> FragmentOut {
    // Every texture sample and derivative first, in uniform control flow.
    let raw_base = textureSample(base_texture, base_sampler, in.uv) * draw.base_color;
    var base = vec4<f32>(apply_tint(raw_base.rgb, in.tint), raw_base.a);
    if merged_draw() {
        base = vec4<f32>(base.rgb * in.part.rgb, base.a);
    }
    let mr =textureSample(mr_texture, mr_sampler, in.uv);
    let mapped_normal = textureSample(normal_texture, normal_sampler, in.uv).xyz * 2.0 - 1.0;
    let ao = textureSample(occlusion_texture, occlusion_sampler, in.uv).r;
    let emissive_sample = textureSample(emissive_texture, emissive_sampler, in.uv).rgb;
    let dp1 = dpdx(in.world);
    let dp2 = dpdy(in.world);
    let duv1 = dpdx(in.uv);
    let duv2 = dpdy(in.uv);
    let alpha_width = fwidth(base.a);
    // A pixel's reflection footprint (radians) for the ray-traced
    // reflections (rt_reflect.wgsl): twice the normal's turn across it
    // (curved metal) plus the view direction's.
    rt_footprint = 2.0 * length(fwidth(in.normal)) / max(length(in.normal), 1e-4)
        + (length(dp1) + length(dp2)) / max(distance(globals.eye.xyz, in.world), 1e-3);
    // Specular anti-aliasing for the lights' highlights: how far the normal
    // turns inside this pixel, as twice its variance (Tokuyoshi & Kaplanyan
    // 2019 for the geometry; Toksvig for the normal map, whose smaller mips
    // average to a shorter vector the more its texels disagree). Added to
    // the GGX alpha² below, so a glossy bump or thin curved part smaller
    // than a pixel gives a wide soft highlight instead of sparkling.
    let aa_dnx = dpdx(in.normal);
    let aa_dny = dpdy(in.normal);
    let aa_geometry = 0.5 * (dot(aa_dnx, aa_dnx) + dot(aa_dny, aa_dny)) / max(dot(in.normal, in.normal), 1e-8);
    let aa_map_length = clamp(length(mapped_normal), 0.05, 1.0);
    // Render debug views (debug_view_mesh.wgsl): their derivatives.
    dbg_begin(in.world, in.uv);

    // Alpha: the same rules as MToon (fs_main).
    var alpha = 1.0;
    if draw.alpha_mode == 1u {
        if alpha_width < 1e-5 {
            alpha = select(0.0, 1.0, base.a >= draw.params.x);
        } else {
            alpha = clamp((base.a - draw.params.x) / alpha_width + 0.5, 0.0, 1.0);
        }
        if alpha <= 0.0 {
            discard;
        }
    } else if draw_blended() {
        alpha = base.a;
    }

    // Normal: geometric (flipped on back faces), then the normal map through
    // a cotangent frame from screen-space derivatives (no vertex tangents;
    // the same frame as the pbr crate uses without tangents).
    var n = vec3<f32>(0.0, 0.0, 1.0);
    if length(in.normal) > 1e-6 {
        n = normalize(in.normal);
    }
    if !front_facing {
        n = -n;
    }
    // Clear window glass (`glass_clear`, blended) is optically flat: its
    // smudge map stays in the roughness only. Bent by the map, the sharp
    // traced reflection of the room came out warped into wobbly blotches.
    let flat_glass = draw_blended() && draw.part.a < 0.5 && u32(draw.uv_row0.w + 0.5) == REFLECT_GLASS;
    if draw.has.y > 0.5 && !flat_glass {
        let dp2perp = cross(dp2, n);
        let dp1perp = cross(n, dp1);
        var t = -(dp2perp * duv1.x + dp1perp * duv2.x);
        var b = dp2perp * duv1.y + dp1perp * duv2.y;
        let inv = inverseSqrt(max(max(dot(t, t), dot(b, b)), 1e-20));
        t *= inv;
        b *= inv;
        let strength = draw.pbr.z * character.b.z;
        let bent = t * (mapped_normal.x * strength) + b * (mapped_normal.y * strength) + n * mapped_normal.z;
        if dot(bent, bent) > 1e-8 {
            n = normalize(bent);
        }
    }

    var roughness = draw.pbr.y;
    var metallic = draw.pbr.x;
    if merged_draw() {
        roughness = in.part.w;
        metallic = in.part_light.w;
    }
    if draw.has.x > 0.5 {
        roughness *= mr.g;
        metallic *= mr.b;
    }
    roughness = clamp(roughness + character.b.x, 0.03, 1.0);
    metallic = clamp(metallic + character.b.y, 0.0, 1.0);
    // Props: base colour inside the physical range (shader.wgsl).
    if draw.part.a < 0.5 {
        base = vec4<f32>(plausible_albedo(base.rgb, metallic), base.a);
    }
    var occlusion = 1.0;
    if draw.has.z > 0.5 {
        occlusion = 1.0 + draw.pbr.w * (ao - 1.0);
    }
    var emissive = draw.emissive.rgb;
    if merged_draw() {
        emissive = in.part_light.rgb;
    }
    if draw.has.w > 0.5 {
        emissive *= emissive_sample;
    }
    // Render debug views: clay, direct and indirect light shade one grey
    // matte material without textures, normal maps or emission.
    if dbg_clay() {
        base = vec4<f32>(vec3<f32>(0.75), base.a);
        roughness = 0.7;
        metallic = 0.0;
        occlusion = 1.0;
        emissive = vec3<f32>(0.0);
        if length(in.normal) > 1e-6 {
            n = select(-1.0, 1.0, front_facing) * normalize(in.normal);
        }
    }
    dbg_surface(in.world, n, base.rgb, vec2<f32>(roughness, metallic), emissive * character.b.w, in.distance, in.uv, in.clip.xy);

    let v = normalize(globals.eye.xyz - in.world);
    let n_dot_v = clamp(abs(dot(n, v)), 1e-4, 1.0);
    // The lights' highlights use the anti-aliased roughness (see the top);
    // reflections keep the material's own (their traces and mips filter
    // by footprint already). 0.02: the 8-bit normal map's rounding.
    var aa_kernel = aa_geometry;
    if draw.has.y > 0.5 && !flat_glass {
        let map_strength = draw.pbr.z * character.b.z;
        aa_kernel += 2.0 * max((1.0 - aa_map_length) / aa_map_length - 0.02, 0.0) * map_strength * map_strength;
    }
    let rough_alpha = sqrt(clamp(roughness * roughness * roughness * roughness + min(aa_kernel, 0.18), 0.0, 1.0));
    var diffuse_color = base.rgb * (1.0 - metallic);
    let f0 = mix(vec3<f32>(0.04), base.rgb, metallic);
    // Reflection presets of props (texgen.rs, reflection_apply.wgsl): the
    // kind and the part's `reflect` times the quality card's strength.
    let prop_surface = draw.part.a < 0.5;
    let reflect_kind = select(0u, u32(draw.uv_row0.w + 0.5), prop_surface && !dbg_clay());
    let reflect_gain = draw.uv_row1.w * select(1.0, reflection_probe.params.x, reflections_on());
    let reflective = prop_surface && reflections_on();
    let clear_coat = reflect_kind == REFLECT_CLEARCOAT;
    let glass = reflect_kind == REFLECT_GLASS && draw_blended();
    if glass {
        // Thin clear glass scatters almost nothing; what is behind shows.
        diffuse_color *= 0.04;
    }
    // Sheer curtain cloth: part of the light is scattered back (below, as
    // any cloth), part comes through from the far side (`sheer_glow`).
    let sheer = reflect_kind == REFLECT_SHEER && draw_blended();
    let sheer_t = clamp(1.0 - draw.base_color.a, 0.0, 1.0);
    let sheer_color = diffuse_color;
    // Light falling on the far side (per pi, before the pre-exposure).
    var sheer_behind = vec3<f32>(0.0);
    // What shows straight through the weave: less at a slant (more threads
    // in the way), so the folds of a curtain read.
    let sheer_see = pow(clamp(SHEER_SEE * sheer_t, 0.0, 0.98), 1.0 / max(n_dot_v, 0.12));
    if sheer {
        diffuse_color *= SHEER_BACK * (1.0 - sheer_t);
    }
    var coat_direct = vec3<f32>(0.0);

    // Shared lights: the sun and the scene's lights.
    var direct = vec3<f32>(0.0);
    let count = min(lighting.x, arrayLength(&lights));
    // Light 0 is the main light (the sun): it has the shadows.
    var geometric = vec3<f32>(0.0, 0.0, 1.0);
    if length(in.normal) > 1e-6 {
        geometric = normalize(in.normal);
    }
    if !front_facing {
        geometric = -geometric;
    }
    // Baked probes (character.c.z): the sun as far as it reaches the
    // character; the scene's lamps are already in the probes' ambient.
    let probed = character.c.z > 0.5;
    // (Deferred renderer: the half-resolution traced result, deferred_apply.wgsl.)
    var sun = deferred_sun(in.world, geometric, in.clip.xy);
    var probe = vec3<f32>(1.0);
    if probed {
        sun *= character.d.x;
        probe = character.d.yzw;
    }
    for (var i = 0u; i < count; i++) {
        if probed && i > 0u {
            break;
        }
        var light = sample_light(lights[i], in.world);
        var seen = 1.0;
        if i == 0u {
            dbg_track_light(light.radiance, sun, false);
            light.radiance *= sun;
        } else {
            // A lamp that does not reach this point (out of range, outside
            // its cone) adds nothing: skip its shadow and shading. Behind
            // the surface it adds nothing either (direct_light is zero), so
            // its shadow is looked up only for the debug views.
            if max(light.radiance.r, max(light.radiance.g, light.radiance.b)) <= 0.0 {
                continue;
            }
            if sheer {
                // A lamp behind the cloth.
                sheer_behind += light.radiance * max(dot(-geometric, light.l), 0.0);
            }
            if dot(n, light.l) <= 0.0 && !dbg_on() {
                continue;
            }
            // Feature-prop lamps with shadows (render/lamp_fx.rs).
            let lamp_seen = deferred_lamp_shadow(lights[i], in.world, geometric, in.clip.xy);
            dbg_track_light(light.radiance, lamp_seen, true);
            light.radiance *= lamp_seen;
            seen = lamp_seen;
        }
        if i == 0u {
            direct += direct_light(n, v, n_dot_v, light, diffuse_color, f0, rough_alpha);
        } else {
            direct += lamp_shading(lights[i], in.world, n, v, n_dot_v, light, seen, diffuse_color, f0, rough_alpha);
        }
        if dbg_on() {
            // Render debug views: this light's share and its specular part
            // (sun / lamps, specular / diffuse).
            dbg_light_layers(i == 0u, direct_light(n, v, n_dot_v, light, diffuse_color, f0, rough_alpha) * character.a.z, direct_light(n, v, n_dot_v, light, vec3<f32>(0.0), f0, rough_alpha) * character.a.z, select(vec3<f32>(0.0), direct_light(n, v, n_dot_v, light, vec3<f32>(0.0), vec3<f32>(0.04), 0.0016) * character.a.z, clear_coat));
        }
        if clear_coat {
            // The coat's own sharp highlight.
            coat_direct += direct_light(n, v, n_dot_v, light, vec3<f32>(0.0), vec3<f32>(0.04), 0.0016);
        }
    }
    // This character's own fill (from the camera, on the side away from
    // the main light) and rim (from behind).
    let towards_light = normalize(globals.light_dir.xyz);
    let across = towards_light - v * dot(towards_light, v);
    let side = select(vec3<f32>(1.0, 0.0, 0.0), normalize(across), dot(across, across) > 1e-6);
    if character.c.x > 0.0 {
        let fill = LightSample(normalize(v - side * 0.7 + vec3<f32>(0.0, 0.25, 0.0)), vec3<f32>(character.c.x));
        direct += direct_light(n, v, n_dot_v, fill, diffuse_color, f0, rough_alpha);
    }
    if character.c.y > 0.0 {
        let rim = LightSample(normalize(-v + side * 0.4 + vec3<f32>(0.0, 0.45, 0.0)), vec3<f32>(character.c.y));
        direct += direct_light(n, v, n_dot_v, rim, diffuse_color, f0, rough_alpha);
    }

    // Sky light: SH irradiance and the prefiltered cube, scaled by the
    // character's ambient setting.
    // With baked probes, as bright as the probes' ambient relative to the
    // open sky.
    let irradiance = max(sh_eval(env.sh, n), vec3<f32>(0.0)) * character.a.w * probe;
    let lod = roughness * (env.params.x - 1.0);
    let r = reflect(-v, n);
    let prefiltered = textureSampleLevel(specular_cube, env_sampler, r, lod).rgb * character.a.w * probe;
    let env_spec = env_brdf(f0, roughness, n_dot_v);
    var ambient = diffuse_color * irradiance / BRDF_PI + prefiltered * env_spec;

    // Pre-exposure: the main light (1) on a white Lambert surface is 1.0,
    // like a lit MToon surface; emission is a display value, scaled only by
    // the character's exposure.
    // Screen-space ambient occlusion on the ambient part (scene props only)
    // and light bounced off what is on screen (screen_gi_apply.wgsl), which
    // is already in display units.
    let scene_surface = draw.part.a < 0.5;
    // The baked irradiance volume (when on) is looked up with this normal.
    gi_normal = n;
    screen_gi_albedo = diffuse_color;
    screen_gi_dpx = dp1;
    screen_gi_dpy = dp2;
    // Characters: the smooth volume lookup (no per-probe visibility; see
    // `gi_smooth`), as MToon ones; props keep the full weighting.
    gi_smooth = !scene_surface;
    screen_gi_vertex_ao = in.ao;
    let gi_sample = screen_gi_at(in.world);
    gi_smooth = false;
    let visibility = screen_gi_visibility(gi_sample, scene_surface);
    // Each occlusion once (docs/research/channel-mixing-audit.md #2): the
    // indirect light takes the smaller of the screen-space term (contact,
    // capsules; the room term only without a bake) and the material's
    // occlusion map, not their product.
    screen_gi_material_ao = occlusion;
    let ao_single = min(visibility, occlusion);
    // Ray-traced light (rt_gi.rs) is the whole diffuse light, the sky
    // through the windows included: it replaces the open-sky ambient.
    let sky_share = screen_gi_sky_share(gi_sample, scene_surface);
    // Props with reflections on: the specular part of the ambient light is
    // what the room probe / screen-space trace see (display units already)
    // instead of the open sky. The blend point is `prop_reflection`
    // (reflection_apply.wgsl).
    var reflected = vec3<f32>(0.0);
    if reflective {
        ambient = diffuse_color * irradiance / BRDF_PI;
        let sky = prefiltered * character.a.z;
        var light_in: vec3<f32>;
        if clear_coat {
            // The coat traces; the rougher base below takes the probe only.
            light_in = probe_reflection(in.world, r, roughness, sky) * visibility;
        } else {
            // (Deferred renderer: one coherent specular path, deferred_reflect.wgsl.)
            light_in = deferred_prop_reflection(in.world, geometric, r, roughness, sky, visibility, in.clip.xy, gi_sample, sky_share);
        }
        reflected = light_in * env_spec * occlusion * reflect_gain;
    }
    ambient -= diffuse_color * irradiance / BRDF_PI * sky_share;
    var color = (direct + ambient * ao_single) * character.a.z
        + reflected
        + diffuse_color * screen_gi_bounce(gi_sample, scene_surface)
        + emissive * character.b.w;
    if sheer {
        // The far side: the sun where it reaches the cloth's back (through
        // the window; another sheer in the way takes its share), the lamps
        // behind (above), and the indirect light there (the baked volume
        // looked up with the opposite normal, else the open sky). It comes
        // out on this side in every direction: a backlit curtain glows.
        let towards_sun = normalize(shadow.towards_light.xyz);
        let behind_cos = dot(-geometric, towards_sun);
        if behind_cos > 0.0 && count > 0u && !probed {
            let sun_behind = sun_visibility(in.world, -geometric, in.clip.xy);
            sheer_behind += sample_light(lights[0], in.world).radiance * (sun_behind * behind_cos);
        }
        var indirect_behind = max(sh_eval(env.sh, -n), vec3<f32>(0.0)) * character.a.w * probe / BRDF_PI * character.a.z;
        if gi_volume_on() {
            indirect_behind = gi_volume_irradiance(in.world, -n) * screen_gi.rt.w;
        }
        color += sheer_color * (SHEER_GLOW * sheer_t) * (sheer_behind / BRDF_PI * character.a.z + indirect_behind);
        // What passes but is not seen straight through the weave (below)
        // arrives without its shapes, the cloth blurs it: the light behind
        // as a whole. So a sheer in front of a bright window is bright
        // even where the sun is not on it.
        color += sheer_color * max(sheer_t - sheer_see, 0.0) * indirect_behind;
    }
    if clear_coat {
        // Glaze / lacquer: a smooth dielectric layer over the base.
        let coat_roughness = 0.04;
        let coat_fresnel = f_schlick(vec3<f32>(0.04), n_dot_v).x;
        let coat_sky = textureSampleLevel(specular_cube, env_sampler, r, 0.0).rgb * character.a.w * probe * character.a.z;
        var coat_in = coat_sky * visibility;
        if reflective {
            coat_in = deferred_prop_reflection(in.world, geometric, r, coat_roughness, coat_sky, visibility, in.clip.xy, gi_sample, sky_share) * reflect_gain;
        }
        color = color * (1.0 - coat_fresnel)
            + coat_in * env_brdf(vec3<f32>(0.04), coat_roughness, n_dot_v) * occlusion
            + coat_direct * character.a.z;
        if dbg_on() {
            // Render debug views: the coat's layers.
            dbg_coat_keep = 1.0 - coat_fresnel;
            dbg_coat_env = coat_in * env_brdf(vec3<f32>(0.04), coat_roughness, n_dot_v) * occlusion;
        }
    }
    if glass {
        // Thin clear glass: reflection (fresnel) over what is behind, which
        // the blend lets through as 1 - opacity, a little tinted.
        let fresnel = env_brdf(vec3<f32>(0.04), roughness, n_dot_v).x;
        let transmit = (1.0 - fresnel) * clamp(dot(base.rgb, vec3<f32>(0.3333)), 0.0, 1.0) * 0.96;
        alpha = clamp(1.0 - transmit, 0.03, 1.0);
        color = color / alpha;
    }
    if sheer {
        // The cloth's own light is whole (the blend multiplies it by alpha
        // again).
        alpha = clamp(1.0 - sheer_see, 0.03, 1.0);
        color = color / alpha;
    }
    var out: FragmentOut;
    out.color = vec4<f32>(color, alpha);
    out.part = style_part(alpha);
    out.distance = style_distance(alpha, in.distance);
    // Render debug views (debug_view_mesh.wgsl): the light split into
    // direct, diffuse indirect and reflected (probe / SSR / traced, or the
    // sky's prefiltered cube without reflections).
    if dbg_writes() {
        dbg_sun = sun;
        dbg_direct = (direct + coat_direct) * character.a.z;
        dbg_reflect = select(prefiltered * env_spec * ao_single * character.a.z, reflected, reflective);
        dbg_occlusion = vec3<f32>(occlusion, visibility, ao_single);
        dbg_premult = select(1.0, alpha, glass || sheer);
        dbg_indirect = diffuse_color * irradiance / BRDF_PI * ao_single * (1.0 - sky_share) * character.a.z
            + diffuse_color * screen_gi_bounce(gi_sample, scene_surface);
        let m = dbg_mode();
        if reflective && (m == DBG_RT_RAYS || m == DBG_RT_HITS) {
            let traced = rt_reflection(in.world, geometric, r, roughness);
            if traced.a > 0.0 {
                dbg_rt_hit = rt_hit_distance;
                dbg_rt_rays = select(4.0, 1.0, max(roughness * roughness * 2.0, rt_footprint * 0.5) < 0.004);
            }
        }
        out = dbg_out(out, alpha);
    }
    return out;
}
