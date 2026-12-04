// Shared physically based shading: the lights, the environment and the
// glTF BRDF (spec Appendix B). Used by this crate's scene shader and by
// viewers that shade their own meshes with the same light (exported as
// `pbr::SHADING_WGSL`; bind `Light` and `Env` data from the renderer).
//
// Units: directional light intensity is illuminance (lux), point and spot
// light intensity is luminous intensity (candela); the environment is in the
// same units.

const BRDF_PI: f32 = 3.14159265359;

struct Light {
    // xyz: position (point / spot), w: kind (0 directional, 1 point, 2 spot).
    position: vec4<f32>,
    // xyz: direction the light travels, w: range (0 = infinite).
    direction: vec4<f32>,
    // rgb: color * intensity, a: unused.
    color: vec4<f32>,
    // x: spot angle scale, y: spot angle offset.
    spot: vec4<f32>,
}

struct Env {
    sh: array<vec4<f32>, 9>,
    // x: specular mip count, y: radiance mip count, z: sky scale.
    params: vec4<f32>,
}

// --- glTF BRDF ---
fn d_ggx(n_dot_h: f32, alpha: f32) -> f32 {
    let a2 = alpha * alpha;
    let d = n_dot_h * n_dot_h * (a2 - 1.0) + 1.0;
    return a2 / (BRDF_PI * d * d);
}

// Height-correlated Smith visibility (includes the 1 / (4 NdotL NdotV)).
fn v_smith(n_dot_l: f32, n_dot_v: f32, alpha: f32) -> f32 {
    let a2 = alpha * alpha;
    let gv = n_dot_l * sqrt(n_dot_v * n_dot_v * (1.0 - a2) + a2);
    let gl = n_dot_v * sqrt(n_dot_l * n_dot_l * (1.0 - a2) + a2);
    let s = gv + gl;
    return select(0.0, 0.5 / s, s > 0.0);
}

fn f_schlick(f0: vec3<f32>, v_dot_h: f32) -> vec3<f32> {
    return f0 + (vec3<f32>(1.0) - f0) * pow(clamp(1.0 - v_dot_h, 0.0, 1.0), 5.0);
}

// Karis' analytic fit of the split-sum environment BRDF (mobile, 2014).
fn env_brdf(f0: vec3<f32>, roughness: f32, n_dot_v: f32) -> vec3<f32> {
    let c0 = vec4<f32>(-1.0, -0.0275, -0.572, 0.022);
    let c1 = vec4<f32>(1.0, 0.0425, 1.04, -0.04);
    let r = roughness * c0 + c1;
    let a004 = min(r.x * r.x, exp2(-9.28 * n_dot_v)) * r.x + r.y;
    let ab = vec2<f32>(-1.04, 1.04) * a004 + r.zw;
    return f0 * ab.x + ab.y;
}


// KHR_lights_punctual range window.
fn range_attenuation(distance: f32, range: f32) -> f32 {
    if range <= 0.0 {
        return 1.0 / max(distance * distance, 1e-4);
    }
    let ratio = distance / range;
    let window = clamp(1.0 - ratio * ratio * ratio * ratio, 0.0, 1.0);
    return window * window / max(distance * distance, 1e-4);
}

// SH irradiance (order 2, cosine-convolved) towards normal n.
fn sh_eval(s: array<vec4<f32>, 9>, n: vec3<f32>) -> vec3<f32> {
    return s[0].rgb * 0.282095
        + s[1].rgb * (0.488603 * n.y)
        + s[2].rgb * (0.488603 * n.z)
        + s[3].rgb * (0.488603 * n.x)
        + s[4].rgb * (1.092548 * n.x * n.y)
        + s[5].rgb * (1.092548 * n.y * n.z)
        + s[6].rgb * (0.315392 * (3.0 * n.z * n.z - 1.0))
        + s[7].rgb * (1.092548 * n.x * n.z)
        + s[8].rgb * (0.546274 * (n.x * n.x - n.y * n.y));
}

// Direction towards one light and the radiance arriving at `world`.
struct LightSample {
    l: vec3<f32>,
    radiance: vec3<f32>,
}

// A strip (kind 3) with a `direction` shines into that half only, like an
// LED strip on the underside of a desk: nothing reaches the far side (it
// casts no shadow, so without this it lit the inside of a PC case standing
// on the desk through the desktop). Zero direction, or a bulb (half = 0):
// all around. `l` points from the surface to the strip.
fn strip_facing(light: Light, l: vec3<f32>) -> f32 {
    let d = light.direction.xyz;
    if dot(d, d) < 0.25 || dot(light.spot.xyz, light.spot.xyz) < 1e-8 {
        return 1.0;
    }
    return smoothstep(-0.05, 0.2, dot(normalize(d), -l));
}

fn sample_light(light: Light, world: vec3<f32>) -> LightSample {
    var out: LightSample;
    out.radiance = light.color.rgb;
    let kind = u32(light.position.w);
    if kind == 0u {
        out.l = -normalize(light.direction.xyz);
    } else if kind == 3u {
        // A strip (or a round lamp, half = 0): the nearest point of the
        // segment position ± spot.xyz, with a soft core of radius² spot.w
        // so a surface the lamp touches is bright, not infinite.
        let half = light.spot.xyz;
        let t = clamp(dot(world - light.position.xyz, half) / max(dot(half, half), 1e-8), -1.0, 1.0);
        let to_light = light.position.xyz + half * t - world;
        let distance = length(to_light);
        out.l = to_light / max(distance, 1e-5);
        var window = 1.0;
        if light.direction.w > 0.0 {
            let ratio = distance / light.direction.w;
            window = clamp(1.0 - ratio * ratio * ratio * ratio, 0.0, 1.0);
            window *= window;
        }
        out.radiance *= window / max(distance * distance + light.spot.w, 1e-4) * strip_facing(light, out.l);
    } else {
        let to_light = light.position.xyz - world;
        let distance = length(to_light);
        out.l = to_light / max(distance, 1e-5);
        if kind == 2u && light.spot.z > 0.0 {
            // A lamp the viewer adds: the soft core radius² in spot.z, as
            // for strips (glTF spots have 0 there and keep the plain law).
            var window = 1.0;
            if light.direction.w > 0.0 {
                let ratio = distance / light.direction.w;
                window = clamp(1.0 - ratio * ratio * ratio * ratio, 0.0, 1.0);
                window *= window;
            }
            out.radiance *= window / max(distance * distance + light.spot.z, 1e-4);
        } else {
            out.radiance *= range_attenuation(distance, light.direction.w);
        }
        if kind == 2u {
            let axis = normalize(light.direction.xyz);
            let cd = dot(axis, -out.l);
            let a = clamp(cd * light.spot.x + light.spot.y, 0.0, 1.0);
            // glTF: a²; the viewer's lamps: smoothstep between the cones.
            out.radiance *= select(a * a, a * a * (3.0 - 2.0 * a), light.spot.z > 0.0);
            if light.spot.w > 0.5 && a > 0.0 {
                out.radiance *= spot_cookie(light, axis, -out.l);
            }
        }
    }
    return out;
}

// --- Spot cookies (patterns projected through a spot; spot.w = code) ---

fn cookie_hash(p: vec2<f32>) -> f32 {
    return fract(sin(dot(p, vec2<f32>(127.1, 311.7))) * 43758.5453);
}

fn cookie_noise(p: vec2<f32>) -> f32 {
    let i = floor(p);
    let f = fract(p);
    let u = f * f * (3.0 - 2.0 * f);
    return mix(
        mix(cookie_hash(i), cookie_hash(i + vec2<f32>(1.0, 0.0)), u.x),
        mix(cookie_hash(i + vec2<f32>(0.0, 1.0)), cookie_hash(i + vec2<f32>(1.0, 1.0)), u.x),
        u.y,
    );
}

// How much of a spot passes its cookie towards direction `d` (unit, from
// the lamp). The pattern covers the outer cone (-1..1 across it) in a frame
// fixed to the spot's axis, so it turns with the lamp.
fn spot_cookie(light: Light, axis: vec3<f32>, d: vec3<f32>) -> f32 {
    // cos(outer) = -offset / scale.
    let cos_outer = clamp(-light.spot.y / max(light.spot.x, 1e-5), 0.05, 0.9999);
    let tan_outer = sqrt(1.0 - cos_outer * cos_outer) / cos_outer;
    let up = select(vec3<f32>(0.0, 1.0, 0.0), vec3<f32>(1.0, 0.0, 0.0), abs(axis.y) > 0.99);
    let u = normalize(cross(up, axis));
    let v = cross(axis, u);
    let along = max(dot(d, axis), 1e-3);
    let p = vec2<f32>(dot(d, u), dot(d, v)) / (along * tan_outer);
    let code = u32(light.spot.w + 0.5);
    if code == 1u {
        // Slats: bars across the cone, light leaking a little between.
        let x = abs(fract(p.y * 3.5) - 0.5) * 2.0;
        return mix(0.06, 1.0, 1.0 - smoothstep(0.5, 0.68, x));
    } else if code == 2u {
        // Dots: a perforated shade.
        let c = fract(p * 5.5) - vec2<f32>(0.5);
        return mix(0.04, 1.0, 1.0 - smoothstep(0.2, 0.3, length(c)));
    } else if code == 3u {
        // Leaf: dappled light through foliage.
        let n = cookie_noise(p * 3.0 + vec2<f32>(7.3, 1.7)) * 0.6 + cookie_noise(p * 7.0) * 0.4;
        return mix(0.12, 1.0, smoothstep(0.45, 0.62, n));
    }
    return 1.0;
}

// Diffuse + specular reflected towards v from one light (radiance times
// N.L included); zero when the light is behind the surface.
fn direct_light(n: vec3<f32>, v: vec3<f32>, n_dot_v: f32, light: LightSample, diffuse_color: vec3<f32>, f0: vec3<f32>, alpha: f32) -> vec3<f32> {
    let n_dot_l = dot(n, light.l);
    if n_dot_l <= 0.0 {
        return vec3<f32>(0.0);
    }
    let h = normalize(light.l + v);
    let n_dot_h = max(dot(n, h), 0.0);
    let v_dot_h = max(dot(v, h), 0.0);
    let f = f_schlick(f0, v_dot_h);
    let specular = f * d_ggx(n_dot_h, alpha) * v_smith(n_dot_l, n_dot_v, alpha);
    let diffuse = (vec3<f32>(1.0) - f) * diffuse_color / BRDF_PI;
    return (diffuse + specular) * light.radiance * n_dot_l;
}

// --- Shadows of the main light (see shadow.rs) ---

struct Shadow {
    static_view_proj: mat4x4<f32>,
    dynamic_view_proj: mat4x4<f32>,
    // x: world size of a static texel, y: of a dynamic texel, z: PCF
    // radius in dynamic texels, w: 1 when shadows are on.
    params: vec4<f32>,
    // xyz: towards the light.
    towards_light: vec4<f32>,
    // Ray-traced scene shadows: x rays per pixel (0 = maps), y tan of the
    // sun's angular radius, z caster mask.
    rays: vec4<f32>,
    // Sheer cloth among the casters: x its instance mask (0: none), y tan
    // of the angle it spreads the light that passes, z how much passes.
    sheer: vec4<f32>,
}

// PCF over a rotated 12-tap Poisson disc of `radius` texels; 1 outside
// the map.
fn shadow_map_visibility(map: texture_depth_2d, smp: sampler_comparison, view_proj: mat4x4<f32>, world: vec3<f32>, radius: f32, rotation: f32) -> f32 {
    let clip = view_proj * vec4<f32>(world, 1.0);
    let ndc = clip.xyz / clip.w;
    let uv = vec2<f32>(ndc.x * 0.5 + 0.5, 0.5 - ndc.y * 0.5);
    if any(uv < vec2<f32>(0.0)) || any(uv > vec2<f32>(1.0)) || ndc.z < 0.0 || ndc.z > 1.0 {
        return 1.0;
    }
    var taps = array<vec2<f32>, 12>(
        vec2<f32>(-0.326, -0.406), vec2<f32>(-0.840, -0.074), vec2<f32>(-0.696, 0.457),
        vec2<f32>(-0.203, 0.621), vec2<f32>(0.962, -0.195), vec2<f32>(0.473, -0.480),
        vec2<f32>(0.519, 0.767), vec2<f32>(0.185, -0.893), vec2<f32>(0.507, 0.064),
        vec2<f32>(0.896, 0.412), vec2<f32>(-0.322, -0.933), vec2<f32>(-0.792, -0.598),
    );
    let texel = 1.0 / vec2<f32>(textureDimensions(map));
    let s = sin(rotation);
    let c = cos(rotation);
    var sum = 0.0;
    for (var i = 0; i < 12; i++) {
        let t = taps[i];
        let offset = vec2<f32>(c * t.x - s * t.y, s * t.x + c * t.y) * radius * texel;
        sum += textureSampleCompareLevel(map, smp, uv + offset, ndc.z - 0.0002);
    }
    return sum / 12.0;
}

// Contact-hardening PCF (PCSS) on an orthographic map (the sun's): the
// casters found within `search` texels, their average distance above the
// receiver, and a penumbra of `tan_spread` per metre of it (the sun's disc
// and the sky's blur); never sharper than `radius` texels, at most 12.
fn shadow_map_pcss(map: texture_depth_2d, smp: sampler_comparison, view_proj: mat4x4<f32>, world: vec3<f32>, radius: f32, texel_world: f32, tan_spread: f32, rotation: f32) -> f32 {
    let clip = view_proj * vec4<f32>(world, 1.0);
    let ndc = clip.xyz / clip.w;
    let uv = vec2<f32>(ndc.x * 0.5 + 0.5, 0.5 - ndc.y * 0.5);
    if any(uv < vec2<f32>(0.0)) || any(uv > vec2<f32>(1.0)) || ndc.z < 0.0 || ndc.z > 1.0 {
        return 1.0;
    }
    // Characters (`shadow_stable`): one comparison, no filter. The map is
    // fitted to what the camera sees of them (yugodo scene_pbr.rs), so a
    // close-up gets fine texels instead of a blur.
    if shadow_stable {
        return textureSampleCompareLevel(map, smp, uv, ndc.z - 0.0002);
    }
    let size = vec2<f32>(textureDimensions(map));
    // Metres per unit of map depth.
    let depth_scale = 1.0 / max(length(vec3<f32>(view_proj[0][2], view_proj[1][2], view_proj[2][2])), 1e-6);
    let s = sin(rotation);
    let c = cos(rotation);
    let search = 12.0;
    var found = 0.0;
    var above = 0.0;
    for (var i = 0; i < 8; i++) {
        let a = (f32(i) + 0.5) * 0.785398 ;
        let r = sqrt((f32(i) + 0.5) / 8.0) * search;
        let t = vec2<f32>(cos(a), sin(a)) * r;
        let offset = vec2<f32>(c * t.x - s * t.y, s * t.x + c * t.y) / size;
        let q = clamp(vec2<i32>((uv + offset) * size), vec2<i32>(0), vec2<i32>(size) - 1);
        let d = textureLoad(map, q, 0);
        if d < ndc.z - 0.0002 {
            found += 1.0;
            above += (ndc.z - d) * depth_scale;
        }
    }
    if found < 0.5 {
        return 1.0;
    }
    let penumbra = (above / found) * tan_spread;
    let wide = clamp(penumbra / max(texel_world, 1e-6), radius, 12.0);
    return shadow_map_visibility(map, smp, view_proj, world, wide, rotation);
}

// The shadow maps' filters turn their tap pattern per pixel (interleaved
// gradient noise): averaged over frames by TAA, a soft edge. Where nothing
// averages it, or the result is thresholded (anime characters split into
// lit / shade at visibility 0.5), the fixed screen pattern stayed as a
// dotted grid along the edge and crawled as the surface moved under it
// (hair's shadow on a face). `shadow_stable`: no per-pixel pattern; the
// characters' map takes one comparison (shadow_map_pcss), other maps one
// fixed pattern, so the lookup depends on the world position alone.
var<private> shadow_stable: bool = false;

fn shadow_map_rotation(pixel: vec2<f32>) -> f32 {
    if shadow_stable {
        return 0.0;
    }
    return fract(52.9829189 * fract(dot(pixel, vec2<f32>(0.06711056, 0.00583715)))) * 6.2831853;
}

// How much of the main light reaches `world` (normal `n`): the darker of
// the static (scene) and dynamic (characters) maps. `pixel` rotates the
// PCF pattern per pixel (interleaved gradient noise).
fn shadow_visibility(s: Shadow, static_map: texture_depth_2d, dynamic_map: texture_depth_2d, smp: sampler_comparison, world: vec3<f32>, n: vec3<f32>, pixel: vec2<f32>) -> f32 {
    if s.params.w < 0.5 {
        return 1.0;
    }
    let rotation = shadow_map_rotation(pixel);
    // Normal offset: about a texel, more at grazing angles (acne), with
    // only a tiny depth bias left (no peter-panning).
    let grazing = 1.0 + 2.0 * clamp(1.0 - dot(n, s.towards_light.xyz), 0.0, 1.0);
    // `rays.w < 0`: the static map is a whole city's (yugodo), with
    // coarser texels: a little softer.
    let static_radius = max(s.params.z * s.params.y / max(s.params.x, 1e-6), select(1.0, 1.5, s.rays.w < 0.0));
    var visible_static = 1.0;
    if s.rays.w < 0.0 {
        // The city map: soft where the caster is far (a building across
        // the street), sharp where it touches (a window frame on the sill).
        visible_static = shadow_map_pcss(static_map, smp, s.static_view_proj, world + n * (s.params.x * grazing), static_radius, s.params.x, 0.012, rotation);
    } else {
        visible_static = shadow_map_visibility(static_map, smp, s.static_view_proj, world + n * (s.params.x * grazing), static_radius, rotation);
    }
    // The characters' map: contact-hardening too (sharp at the feet and
    // where hair touches the neck, softer on the floor further away).
    let visible_dynamic = shadow_map_pcss(dynamic_map, smp, s.dynamic_view_proj, world + n * (s.params.y * grazing), s.params.z, s.params.y, 0.012, rotation);
    return min(visible_static, visible_dynamic);
}
