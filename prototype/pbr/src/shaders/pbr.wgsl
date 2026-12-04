// glTF 2.0 metallic-roughness shading (spec Appendix B BRDF) with
// KHR_lights_punctual lights and image-based ambient light. Output is linear
// HDR radiance multiplied by the frame's pre-exposure.
//
// Units: directional light intensity is illuminance (lux), point and spot
// light intensity is luminous intensity (candela); the environment is in the
// same units (see env.rs). pre_exposure turns them into display-relative
// values (1.0 = a white Lambert surface under the reference illuminance).

struct Frame {
    view_proj: mat4x4<f32>,
    inverse_view_proj: mat4x4<f32>,
    // xyz: camera position, w: pre-exposure.
    camera: vec4<f32>,
    // x: light count, y: debug mode, z: specular-occlusion on (1/0),
    // w: baked lightmap in use (1/0).
    counts: vec4<u32>,
    // Cutaway box (the characters): xyz min, w 1 when on; xyz max.
    cut_min: vec4<f32>,
    cut_max: vec4<f32>,
}


struct Palette {
    model: mat4x4<f32>,
    normal: mat4x4<f32>,
}


struct Material {
    base_color: vec4<f32>,
    // rgb: emissive factor (strength included), w: emissive texCoord set.
    emissive: vec4<f32>,
    // metallic, roughness, normal scale, occlusion strength.
    factors: vec4<f32>,
    // alpha cutoff, alpha mode (0 opaque, 1 mask, 2 blend), unlit, double sided.
    alpha: vec4<f32>,
    // texCoord set of base, metallic-roughness, normal, occlusion textures.
    tex_coord: vec4<f32>,
    // Which textures exist: base, mr, normal, occlusion (1/0).
    has_a: vec4<f32>,
    // emissive (1/0), -, -, -.
    has_b: vec4<f32>,
    // KHR_texture_transform rows (u' = row0 . (u, v, 1), v' = row1 . ...)
    // for base, mr, normal, occlusion, emissive.
    transform: array<vec4<f32>, 10>,
}

@group(0) @binding(0) var<uniform> frame: Frame;
@group(0) @binding(1) var<storage, read> lights: array<Light>;
@group(0) @binding(2) var<storage, read> palette: array<Palette>;
// Main-light shadows (shadow.rs).
@group(0) @binding(3) var shadow_static: texture_depth_2d;
@group(0) @binding(4) var shadow_dynamic: texture_depth_2d;
@group(0) @binding(5) var shadow_sampler: sampler_comparison;
@group(0) @binding(6) var<uniform> shadow: Shadow;

@group(1) @binding(0) var specular_cube: texture_cube<f32>;
@group(1) @binding(1) var env_sampler: sampler;
@group(1) @binding(2) var<uniform> env: Env;

@group(2) @binding(0) var<uniform> material: Material;
@group(2) @binding(1) var base_tex: texture_2d<f32>;
@group(2) @binding(2) var base_sampler: sampler;
@group(2) @binding(3) var mr_tex: texture_2d<f32>;
@group(2) @binding(4) var mr_sampler: sampler;
@group(2) @binding(5) var normal_tex: texture_2d<f32>;
@group(2) @binding(6) var normal_sampler: sampler;
@group(2) @binding(7) var occlusion_tex: texture_2d<f32>;
@group(2) @binding(8) var occlusion_sampler: sampler;
@group(2) @binding(9) var emissive_tex: texture_2d<f32>;
@group(2) @binding(10) var emissive_sampler: sampler;

// Baked lightmap (irradiance / π, RGBA16F) at TEXCOORD_1.
@group(3) @binding(0) var lightmap_tex: texture_2d<f32>;
@group(3) @binding(1) var lightmap_sampler: sampler;

struct VertexIn {
    @location(0) position: vec3<f32>,
    @location(1) normal: vec3<f32>,
    @location(2) uv0: vec2<f32>,
    @location(3) uv1: vec2<f32>,
    @location(4) color: vec4<f32>,
    @location(5) tangent: vec4<f32>,
    @location(6) palette_index: u32,
}

struct VertexOut {
    // Invariant: the depth prepass and the shading pass must agree exactly.
    @invariant @builtin(position) clip: vec4<f32>,
    @location(0) world: vec3<f32>,
    @location(1) normal: vec3<f32>,
    @location(2) uv0: vec2<f32>,
    @location(3) uv1: vec2<f32>,
    @location(4) color: vec4<f32>,
    @location(5) tangent: vec4<f32>,
}

@vertex
fn vs_main(in: VertexIn) -> VertexOut {
    let p = palette[in.palette_index];
    let world = p.model * vec4<f32>(in.position, 1.0);
    var out: VertexOut;
    out.clip = frame.view_proj * world;
    out.world = world.xyz;
    out.normal = (p.normal * vec4<f32>(in.normal, 0.0)).xyz;
    out.uv0 = in.uv0;
    out.uv1 = in.uv1;
    out.color = in.color;
    // w = 0 marks "no tangent": the fragment derives one from the UVs.
    out.tangent = vec4<f32>((p.model * vec4<f32>(in.tangent.xyz, 0.0)).xyz, in.tangent.w);
    return out;
}

fn uv_for(uv_set: f32, slot: u32, in: VertexOut) -> vec2<f32> {
    let uv = select(in.uv0, in.uv1, uv_set > 0.5);
    let r0 = material.transform[slot * 2u];
    let r1 = material.transform[slot * 2u + 1u];
    return vec2<f32>(dot(r0.xyz, vec3<f32>(uv, 1.0)), dot(r1.xyz, vec3<f32>(uv, 1.0)));
}


// Cutaway: true when the line of sight from the camera through this point
// still reaches the characters' box behind it, i.e. this point hides them.
// Points inside the box (the floor under their feet) and anything beside
// or behind it stay.
fn hides_the_characters(world: vec3<f32>) -> bool {
    if frame.cut_min.w < 0.5 {
        return false;
    }
    let eye = frame.camera.xyz;
    let d = world - eye;
    // Keep zero components away from a division by zero.
    let safe = select(d, vec3<f32>(1e-7), abs(d) < vec3<f32>(1e-7));
    let t0 = (frame.cut_min.xyz - eye) / safe;
    let t1 = (frame.cut_max.xyz - eye) / safe;
    let lo = min(t0, t1);
    let hi = max(t0, t1);
    let enter = max(max(lo.x, lo.y), lo.z);
    let exit = min(min(hi.x, hi.y), hi.z);
    return enter <= exit && enter > 1.0;
}

@fragment
fn fs_main(in: VertexOut, @builtin(front_facing) front: bool) -> @location(0) vec4<f32> {
    if hides_the_characters(in.world) {
        discard;
    }
    var base = material.base_color * in.color;
    if material.has_a.x > 0.5 {
        base *= textureSample(base_tex, base_sampler, uv_for(material.tex_coord.x, 0u, in));
    }
    if material.alpha.y > 0.5 && material.alpha.y < 1.5 && base.a < material.alpha.x {
        discard;
    }
    let alpha_out = select(1.0, base.a, material.alpha.y > 1.5);
    let exposure = frame.camera.w;

    var emissive = material.emissive.rgb;
    if material.has_b.x > 0.5 {
        emissive *= textureSample(emissive_tex, emissive_sampler, uv_for(material.emissive.w, 4u, in)).rgb;
    }
    if material.alpha.z > 0.5 {
        // KHR_materials_unlit: base color is the output radiance.
        return vec4<f32>((base.rgb + emissive) * exposure, alpha_out);
    }

    var metallic = material.factors.x;
    var roughness = material.factors.y;
    if material.has_a.y > 0.5 {
        let mr = textureSample(mr_tex, mr_sampler, uv_for(material.tex_coord.y, 1u, in));
        roughness *= mr.g;
        metallic *= mr.b;
    }
    roughness = clamp(roughness, 0.03, 1.0);
    metallic = clamp(metallic, 0.0, 1.0);

    // Normal: geometric, flipped for back faces of double-sided materials.
    var n = normalize(in.normal);
    if !front {
        n = -n;
    }
    if material.has_a.z > 0.5 {
        let uv = uv_for(material.tex_coord.z, 2u, in);
        // Derivatives in uniform control flow, used when there is no tangent.
        let dp1 = dpdx(in.world);
        let dp2 = dpdy(in.world);
        let duv1 = dpdx(uv);
        let duv2 = dpdy(uv);
        let sample = textureSample(normal_tex, normal_sampler, uv).xyz * 2.0 - 1.0;
        var t: vec3<f32>;
        var b: vec3<f32>;
        if abs(in.tangent.w) > 0.5 {
            t = normalize(in.tangent.xyz - n * dot(n, in.tangent.xyz));
            b = cross(n, t) * in.tangent.w;
        } else {
            // Cotangent frame from screen-space derivatives (Schüler 2013).
            // His formula assumes OpenGL's upward screen y; wgpu's dpdy points
            // down, which negates the whole frame. glTF's v axis also points
            // down the image while the normal map's +Y points up. Together:
            // T is negated and B is used as is (checked by tests/gpu.rs).
            let dp2perp = cross(dp2, n);
            let dp1perp = cross(n, dp1);
            t = -(dp2perp * duv1.x + dp1perp * duv2.x);
            b = dp2perp * duv1.y + dp1perp * duv2.y;
            let inv = inverseSqrt(max(max(dot(t, t), dot(b, b)), 1e-20));
            t *= inv;
            b *= inv;
        }
        let scaled = vec3<f32>(sample.xy * material.factors.z, sample.z);
        let mapped = t * scaled.x + b * scaled.y + n * scaled.z;
        if dot(mapped, mapped) > 1e-8 {
            n = normalize(mapped);
        }
    }
    var occlusion = 1.0;
    if material.has_a.w > 0.5 {
        let o = textureSample(occlusion_tex, occlusion_sampler, uv_for(material.tex_coord.w, 3u, in)).r;
        occlusion = 1.0 + material.factors.w * (o - 1.0);
    }

    let v = normalize(frame.camera.xyz - in.world);
    let n_dot_v = clamp(abs(dot(n, v)), 1e-4, 1.0);
    let alpha = roughness * roughness;
    let f0 = mix(vec3<f32>(0.04), base.rgb, metallic);
    let diffuse_color = base.rgb * (1.0 - metallic);

    var direct = vec3<f32>(0.0);
    let count = min(frame.counts.x, arrayLength(&lights));
    // Light 0, when directional, is the main light: it has the shadows.
    var geometric = normalize(in.normal);
    if !front {
        geometric = -geometric;
    }
    var sun = 1.0;
    let sun_is_light0 = count > 0u && u32(lights[0].position.w) == 0u;
    if sun_is_light0 {
        sun = sun_visibility(in.world, geometric, in.clip.xy);
    }
    // Baked lighting: the lightmap holds the diffuse light of the sun (with
    // the scene's shadows), sky, bounces, lamps and emissive surfaces. Live
    // lights add only their specular, darkened by how much of the open
    // sun and sky the lightmap shows here; the live `sun` (the characters'
    // shadow map, or 1) takes the characters' shadow out of the baked sun.
    let baked = frame.counts.w == 1u;
    var lightmap = vec3<f32>(0.0);
    var baked_sun = 1.0;
    var baked_sky = 1.0;
    if baked {
        lightmap = textureSample(lightmap_tex, lightmap_sampler, in.uv1).rgb;
        let lum = vec3<f32>(0.2126, 0.7152, 0.0722);
        let sky = max(sh_eval(env.sh, geometric), vec3<f32>(0.0)) / PI;
        var open_sun = vec3<f32>(0.0);
        if sun_is_light0 {
            let l0 = sample_light(lights[0], in.world);
            open_sun = l0.radiance * max(dot(geometric, l0.l), 0.0) / BRDF_PI;
        }
        let have = dot(lightmap, lum);
        baked_sun = clamp(have / max(dot(open_sun + sky, lum), 1e-5), 0.0, 1.0);
        baked_sky = clamp(have / max(dot(sky, lum), 1e-5), 0.0, 1.0);
        // The characters' shadow: the share of the baked sun they block.
        lightmap = max(lightmap - (1.0 - sun) * open_sun * baked_sun, vec3<f32>(0.0));
    }
    for (var i = 0u; i < count; i++) {
        var light = sample_light(lights[i], in.world);
        if i == 0u {
            light.radiance *= sun;
        }
        if baked {
            if i == 0u {
                light.radiance *= baked_sun;
            }
            direct += direct_light(n, v, n_dot_v, light, vec3<f32>(0.0), f0, alpha);
        } else {
            direct += direct_light(n, v, n_dot_v, light, diffuse_color, f0, alpha);
        }
    }

    // Ambient: SH irradiance (diffuse) and the prefiltered cube (specular).
    let irradiance = max(sh_eval(env.sh, n), vec3<f32>(0.0));
    let r = reflect(-v, n);
    let lod = roughness * (env.params.x - 1.0);
    let prefiltered = textureSampleLevel(specular_cube, env_sampler, r, lod).rgb;
    let brdf = env_brdf(f0, roughness, n_dot_v);
    var specular_occlusion = occlusion;
    if frame.counts.z == 1u {
        // Lagarde & de Rousiers 2014: specular occlusion from ambient occlusion.
        specular_occlusion = clamp(pow(n_dot_v + occlusion, exp2(-16.0 * roughness - 1.0)) - 1.0 + occlusion, 0.0, 1.0);
    }
    var ambient = diffuse_color * irradiance / PI * occlusion + prefiltered * brdf * specular_occlusion;
    if baked {
        ambient = diffuse_color * lightmap + prefiltered * brdf * specular_occlusion * baked_sky;
    }

    var color = direct + ambient + emissive;
    if frame.counts.y == 1u {
        color = n * 0.5 + 0.5; // debug: normals
    } else if frame.counts.y == 2u {
        color = ambient;
    }
    return vec4<f32>(color * select(exposure, 1.0, frame.counts.y == 1u), alpha_out);
}

// Shadow casters: depth only; cut-out (MASK) materials are alpha tested.
// Depth prepass (ray-traced shadows): the cutaway and alpha-mask holes,
// nothing else. The shading pass then runs once per visible pixel.
@fragment
fn fs_depth(in: VertexOut) {
    if hides_the_characters(in.world) {
        discard;
    }
    if material.alpha.y > 0.5 && material.alpha.y < 1.5 {
        var base = material.base_color * in.color;
        if material.has_a.x > 0.5 {
            base *= textureSample(base_tex, base_sampler, uv_for(material.tex_coord.x, 0u, in));
        }
        if base.a < material.alpha.x {
            discard;
        }
    }
}

@fragment
fn fs_shadow(in: VertexOut) {
    if material.alpha.y > 0.5 && material.alpha.y < 1.5 {
        var base = material.base_color * in.color;
        if material.has_a.x > 0.5 {
            base *= textureSample(base_tex, base_sampler, uv_for(material.tex_coord.x, 0u, in));
        }
        if base.a < material.alpha.x {
            discard;
        }
    }
}
