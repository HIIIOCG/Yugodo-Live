// Render debug views (debug_view.rs), the character / prop side. Appended
// to shader.wgsl (after screen_gi_apply.wgsl), so fs_main and fs_pbr can
// fill these values while they shade.
//
// `globals.debug`: x which view (0 = the final picture: nothing here runs
// except a few uniform branches), y depth view range (m), z 2^exposure, w
// the crowd's full-detail distance (m).
//
// The views do not touch the HDR colour (screen-space GI, SSR, haze and the
// lamp halos keep their usual input). A view's value goes into the part ID
// target (location 1, RGBA8, alpha 1 = written) and the debug pass
// (debug_view.wgsl) turns it into the picture. Clay, direct and indirect
// light also shade with a grey 0.75 albedo (no textures, no emission), so
// the HDR picture is a clay render then and the bounced light matches.

const DBG_FINAL: u32 = 0u;
const DBG_CLAY: u32 = 1u;
const DBG_DIRECT: u32 = 2u;
const DBG_INDIRECT: u32 = 3u;
const DBG_LUMINANCE: u32 = 4u;
const DBG_REFLECT: u32 = 5u;
const DBG_AO: u32 = 6u;
const DBG_SHADOW: u32 = 7u;
const DBG_SHADOW_SOURCE: u32 = 8u;
const DBG_NORMAL: u32 = 9u;
const DBG_ALBEDO: u32 = 10u;
const DBG_ROUGH_METAL: u32 = 11u;
const DBG_EMISSIVE: u32 = 12u;
const DBG_DEPTH: u32 = 13u;
const DBG_LIGHTS: u32 = 14u;
const DBG_OBJECT: u32 = 15u;
const DBG_MATERIAL: u32 = 16u;
const DBG_PART_MASK: u32 = 17u;
const DBG_DISTANCE: u32 = 18u;
const DBG_MOTION: u32 = 19u;
const DBG_HISTORY: u32 = 20u;
const DBG_RT_RAYS: u32 = 21u;
const DBG_RT_HITS: u32 = 22u;
const DBG_WIRE: u32 = 23u;
const DBG_TRI_DENSITY: u32 = 24u;
const DBG_CROWD_LOD: u32 = 25u;
const DBG_TEXEL: u32 = 26u;
const DBG_GI_PROBES: u32 = 27u;
const DBG_ROUGHNESS: u32 = 28u;
const DBG_METALLIC: u32 = 29u;
const DBG_SPECULAR: u32 = 30u;
const DBG_DIFFUSE: u32 = 31u;
const DBG_SUN_ONLY: u32 = 32u;
const DBG_LAMPS_ONLY: u32 = 33u;
const DBG_SKY_BOUNCE: u32 = 34u;
const DBG_ALBEDO_CHECK: u32 = 35u;
const DBG_NOISE: u32 = 36u;
const DBG_PENUMBRA: u32 = 37u;
const DBG_HISTORY_LEN: u32 = 38u;
const DBG_OVERDRAW: u32 = 39u;
const DBG_COST: u32 = 40u;
const DBG_EXPOSURE: u32 = 41u;
const DBG_SHADOW_LAYERS: u32 = 42u;
// The layers the picture is the sum of (linear, as shaded; the debug pass
// shows them through the final picture's own display transform), and the
// difference between the picture and their sum.
const DBG_L_SUN_D: u32 = 44u;
const DBG_L_SUN_S: u32 = 45u;
const DBG_L_LAMP_D: u32 = 46u;
const DBG_L_LAMP_S: u32 = 47u;
const DBG_L_CHAR: u32 = 48u;
const DBG_L_IND_D: u32 = 49u;
const DBG_L_IND_S: u32 = 50u;
const DBG_L_EMIT: u32 = 51u;
const DBG_L_OCC: u32 = 52u;
const DBG_L_SUM: u32 = 53u;
const DBG_BEAUTY: u32 = 54u;
const DBG_REBUILD: u32 = 55u;
const DBG_POST_DIFF: u32 = 56u;
const DBG_YUGO: u32 = 57u;
// TOON (scene-lit MToon characters, `mtoon_scene` in shader.wgsl): its own
// layers, to take apart and put together again elsewhere.
const DBG_TOON_LAYERS: u32 = 59u;
const DBG_TOON_LIT: u32 = 60u;
const DBG_TOON_SHADE2: u32 = 61u;
const DBG_TOON_CAST: u32 = 62u;
const DBG_TOON_LIT_COLOUR: u32 = 63u;
const DBG_TOON_SHADE_COLOUR: u32 = 64u;
const DBG_TOON_LIGHT_MIX: u32 = 65u;
const DBG_TOON_RIM: u32 = 66u;
const DBG_TOON_LIGHT_DIR: u32 = 67u;
// Internal (no button): texture streaming's GPU feedback (texture_stream.rs).
const DBG_TEXEL_FEEDBACK: u32 = 68u;

// What the shading found, for the view (only filled when a view is on).
var<private> dbg_direct: vec3<f32> = vec3<f32>(0.0);
// TOON layers (mtoon_scene fills them; nothing else draws these views).
var<private> dbg_toon_on: bool = false;
var<private> dbg_toon_lit: f32 = 0.0;
var<private> dbg_toon_shade2: f32 = 0.0;
var<private> dbg_toon_cast: f32 = 0.0;
var<private> dbg_toon_lit_colour: vec3<f32> = vec3<f32>(0.0);
var<private> dbg_toon_shade_colour: vec3<f32> = vec3<f32>(0.0);
var<private> dbg_toon_mix: vec3<f32> = vec3<f32>(0.0);
var<private> dbg_toon_rim: vec3<f32> = vec3<f32>(0.0);
var<private> dbg_toon_dir: vec3<f32> = vec3<f32>(0.0, 1.0, 0.0);
var<private> dbg_indirect: vec3<f32> = vec3<f32>(0.0);
var<private> dbg_reflect: vec3<f32> = vec3<f32>(0.0);
var<private> dbg_emissive: vec3<f32> = vec3<f32>(0.0);
// Lights reaching the point (radiance above a threshold, before shadows),
// their luminance and the share of it their shadows let through.
var<private> dbg_lights: f32 = 0.0;
var<private> dbg_light_sum: f32 = 0.0;
var<private> dbg_light_seen: f32 = 0.0;
var<private> dbg_lamp_block: f32 = 0.0;
var<private> dbg_sun: f32 = 1.0;
// The sun's share of the light that arrives (luminance after shadows), and
// where the shader knows them exactly (dbg_split, "PBR" shading): the
// sun's part of the direct light and the direct light's specular part.
var<private> dbg_sun_seen: f32 = 0.0;
var<private> dbg_sun_part: vec3<f32> = vec3<f32>(0.0);
var<private> dbg_spec: vec3<f32> = vec3<f32>(0.0);
var<private> dbg_split_known: bool = false;
// The layers ("PBR" shading; exposure applied): the lamps' direct light
// and its specular part, the sun's specular part, the clear coat's
// highlight per source, how much of the base shows through the coat, the
// coat's reflection of the surroundings, the occlusion applied (material
// map, screen-space term, the one used) and the alpha the colour was
// divided by (glass, sheer cloth).
var<private> dbg_lamp_part: vec3<f32> = vec3<f32>(0.0);
var<private> dbg_sun_spec: vec3<f32> = vec3<f32>(0.0);
var<private> dbg_lamp_spec: vec3<f32> = vec3<f32>(0.0);
var<private> dbg_sun_coat: vec3<f32> = vec3<f32>(0.0);
var<private> dbg_lamp_coat: vec3<f32> = vec3<f32>(0.0);
var<private> dbg_coat_keep: f32 = 1.0;
var<private> dbg_coat_env: vec3<f32> = vec3<f32>(0.0);
var<private> dbg_occlusion: vec3<f32> = vec3<f32>(1.0);
var<private> dbg_premult: f32 = 1.0;
// Shadow layers: the brightest lamp reaching the point (the key lamp: its
// luminance and how much of it is blocked) and the other lamps together
// (luminance, blocked luminance).
var<private> dbg_key_y: f32 = 0.0;
var<private> dbg_key_block: f32 = 0.0;
var<private> dbg_other_y: f32 = 0.0;
var<private> dbg_other_block: f32 = 0.0;
// Reflection rays traced here and the hit distance (-1 not traced, 1e9 miss).
var<private> dbg_rt_rays: f32 = 0.0;
var<private> dbg_rt_hit: f32 = -1.0;
// The surface.
var<private> dbg_world: vec3<f32> = vec3<f32>(0.0);
var<private> dbg_n: vec3<f32> = vec3<f32>(0.0, 1.0, 0.0);
var<private> dbg_albedo: vec3<f32> = vec3<f32>(0.0);
var<private> dbg_rough_metal: vec2<f32> = vec2<f32>(0.0);
var<private> dbg_distance: f32 = 0.0;
var<private> dbg_uv: vec2<f32> = vec2<f32>(0.0);
var<private> dbg_pixel: vec2<f32> = vec2<f32>(0.0);
// Screen-space derivatives (taken first, in uniform control flow): the
// triangle's own normal and texels of the base texture per pixel.
var<private> dbg_facet: vec3<f32> = vec3<f32>(0.0, 0.0, 1.0);
var<private> dbg_texel: f32 = 0.0;
var<private> dbg_texel_metre: f32 = 0.0;

// Pipeline specialisation (render.rs `build_mesh_pipelines`): false in the
// pipelines drawn while no debug view is on (crate::debug_view::
// PIPELINES_KEY), so none of the views costs the final picture registers.
override SHADE_DEBUG: bool = true;

fn dbg_mode() -> u32 {
    if !SHADE_DEBUG {
        return 0u;
    }
    return u32(globals.debug.x + 0.5);
}

fn dbg_on() -> bool {
    return SHADE_DEBUG && globals.debug.x > 0.5;
}

// Clay, direct and indirect light: shade with a grey albedo.
fn dbg_clay() -> bool {
    let m = dbg_mode();
    return m >= DBG_CLAY && m <= DBG_INDIRECT;
}

// The view's value goes into the part target (not clay, luminance, nor the
// two views that show the part / distance targets as they are).
fn dbg_writes() -> bool {
    let m = dbg_mode();
    return m >= DBG_DIRECT && m != DBG_LUMINANCE && m != DBG_PART_MASK && m != DBG_DISTANCE && m != DBG_EXPOSURE && m != DBG_POST_DIFF && m != DBG_YUGO;
}

// One light as the "PBR" shading adds it (exposure applied): all of it,
// its specular part, and the clear coat's highlight on top.
fn dbg_light_layers(sun: bool, total: vec3<f32>, specular: vec3<f32>, coat: vec3<f32>) {
    dbg_split(sun, total, specular);
    if sun {
        dbg_sun_spec += specular;
        dbg_sun_coat += coat;
    } else {
        dbg_lamp_part += total;
        dbg_lamp_spec += specular;
        dbg_lamp_coat += coat;
    }
}

// The fragment's outputs in a debug view. The layer views (and the
// rebuild error) put a linear value in two targets: its largest channel in
// the distance target (float), the colour divided by it in the part target
// (8 bits are enough for the ratios).
fn dbg_out(shaded: FragmentOut, alpha: f32) -> FragmentOut {
    var o = shaded;
    let m = dbg_mode();
    if m < DBG_L_SUN_D || m > DBG_REBUILD {
        o.part = dbg_part(shaded.part, alpha);
        return o;
    }
    // What the picture adds up, as the shading adds it: the base under the
    // coat, the coat on top, all divided by the alpha the blend multiplies
    // back in.
    let keep = dbg_coat_keep;
    let scale = 1.0 / max(dbg_premult, 1e-3);
    var sun_total = dbg_sun_direct();
    var lamp_total = dbg_lamp_part;
    if !dbg_split_known {
        // MToon: the key light is a mix of the lights; by their share.
        lamp_total = max(dbg_direct - sun_total, vec3<f32>(0.0));
    }
    let sun_d = max(sun_total - dbg_sun_spec, vec3<f32>(0.0)) * keep * scale;
    let sun_s = (dbg_sun_spec * keep + dbg_sun_coat) * scale;
    let lamp_d = max(lamp_total - dbg_lamp_spec, vec3<f32>(0.0)) * keep * scale;
    let lamp_s = (dbg_lamp_spec * keep + dbg_lamp_coat) * scale;
    // The character's own lights (fill, rim): the direct light no scene
    // light accounts for.
    let own = (dbg_direct - dbg_sun_coat - dbg_lamp_coat - sun_total - lamp_total) * keep * scale;
    let ind_d = dbg_indirect * keep * scale;
    let ind_s = (dbg_reflect * keep + dbg_coat_env) * scale;
    let emit = dbg_emissive * keep * scale;
    let sum = sun_d + sun_s + lamp_d + lamp_s + own + ind_d + ind_s + emit;
    var v = vec3<f32>(0.0);
    switch m {
        case DBG_L_SUN_D: { v = sun_d; }
        case DBG_L_SUN_S: { v = sun_s; }
        case DBG_L_LAMP_D: { v = lamp_d; }
        case DBG_L_LAMP_S: { v = lamp_s; }
        case DBG_L_CHAR: { v = own; }
        case DBG_L_IND_D: { v = ind_d; }
        case DBG_L_IND_S: { v = ind_s; }
        case DBG_L_EMIT: { v = emit; }
        case DBG_L_OCC: { v = dbg_occlusion; }
        case DBG_L_SUM: { v = sum; }
        case DBG_BEAUTY: { v = shaded.color.rgb; }
        default: { v = abs(shaded.color.rgb - sum); }
    }
    v = max(v, vec3<f32>(0.0));
    let top = max(max(v.r, max(v.g, v.b)), 1e-6);
    let a = select(1.0, alpha, draw.alpha_mode == 2u);
    o.part = vec4<f32>(v / top, a);
    o.distance = vec4<f32>(top, 0.0, 0.0, a);
    return o;
}

// One light's direct light (`total`, exposure applied) and the specular
// part of it, as the "PBR" shading adds them up: the specular / diffuse and
// sun / lamps views.
fn dbg_split(sun: bool, total: vec3<f32>, specular: vec3<f32>) {
    dbg_split_known = true;
    dbg_spec += specular;
    if sun {
        dbg_sun_part += total;
    }
}

// Derivatives first (call before any discard).
fn dbg_begin(world: vec3<f32>, uv: vec2<f32>) {
    if !dbg_on() {
        return;
    }
    var f = cross(dpdy(world), dpdx(world));
    if dot(f, f) > 1e-20 {
        f = normalize(f);
        if dot(f, globals.eye.xyz - world) < 0.0 {
            f = -f;
        }
        dbg_facet = f;
    }
    // Texels per pixel as the sampler sees it: the textures are sampled
    // with 8x anisotropic filtering (render.rs `anisotropy_clamp`), so a
    // surface seen at a grazing angle is sampled along its short axis, not
    // its long one (up to 8:1). The long axis alone called every floor
    // seen from standing height "wasted".
    let t = uv * vec2<f32>(textureDimensions(base_texture));
    let tx = dpdx(t);
    let ty = dpdy(t);
    let major = max(length(tx), length(ty));
    let minor = min(length(tx), length(ty));
    dbg_texel = max(minor, major / 8.0);
    // Texels per metre on the surface (does not depend on the camera):
    // texel area over world area of the pixel's footprint.
    let world_area = length(cross(dpdx(world), dpdy(world)));
    let texel_area = abs(tx.x * ty.y - tx.y * ty.x);
    dbg_texel_metre = sqrt(texel_area / max(world_area, 1e-20));
}

fn dbg_surface(world: vec3<f32>, n: vec3<f32>, albedo: vec3<f32>, rough_metal: vec2<f32>, emissive: vec3<f32>, distance: f32, uv: vec2<f32>, pixel: vec2<f32>) {
    if !dbg_on() {
        return;
    }
    dbg_world = world;
    dbg_n = n;
    dbg_albedo = albedo;
    dbg_rough_metal = rough_metal;
    dbg_emissive = emissive;
    dbg_distance = distance;
    dbg_uv = uv;
    dbg_pixel = pixel;
}

// One light at the point: its radiance before shadows and its visibility.
fn dbg_track_light(radiance: vec3<f32>, visibility: f32, lamp: bool) {
    if !dbg_on() {
        return;
    }
    let y = dot(radiance, vec3<f32>(0.2126, 0.7152, 0.0722));
    if y < 1e-4 {
        return;
    }
    dbg_lights += 1.0;
    dbg_light_sum += y;
    dbg_light_seen += y * clamp(visibility, 0.0, 1.0);
    if !lamp {
        dbg_sun_seen += y * clamp(visibility, 0.0, 1.0);
    } else {
        let block = 1.0 - clamp(visibility, 0.0, 1.0);
        if y > dbg_key_y {
            dbg_other_y += dbg_key_y;
            dbg_other_block += dbg_key_y * dbg_key_block;
            dbg_key_y = y;
            dbg_key_block = block;
        } else {
            dbg_other_y += y;
            dbg_other_block += y * block;
        }
    }
    if lamp {
        dbg_lamp_block = max(dbg_lamp_block, 1.0 - clamp(visibility, 0.0, 1.0));
    }
}

// Light for display: exposure, a soft shoulder, gamma 2.2 (the debug pass
// undoes the gamma; the target has 8 bits).
fn dbg_light(c: vec3<f32>) -> vec3<f32> {
    let e = max(c * globals.debug.z, vec3<f32>(0.0));
    return pow(vec3<f32>(1.0) - exp(-e), vec3<f32>(1.0 / 2.2));
}

fn dbg_gamma(c: vec3<f32>) -> vec3<f32> {
    return pow(clamp(c, vec3<f32>(0.0), vec3<f32>(1.0)), vec3<f32>(1.0 / 2.2));
}

// Blue (low) → green → red (high), t in 0..1, display-encoded.
fn dbg_heat(t: f32) -> vec3<f32> {
    let x = clamp(t, 0.0, 1.0);
    let c = clamp(vec3<f32>(1.5 - abs(4.0 * x - 3.0), 1.5 - abs(4.0 * x - 2.0), 1.5 - abs(4.0 * x - 1.0)), vec3<f32>(0.0), vec3<f32>(1.0));
    return c;
}

fn dbg_bytes(v: u32) -> vec3<f32> {
    return vec3<f32>(f32(v & 255u), f32((v >> 8u) & 255u), f32((v >> 16u) & 255u)) / 255.0;
}

// The occlusion the shading actually applies here: the screen-space term on
// scene props only (characters never get it, see `screen_gi_visibility`),
// and the material's occlusion map (PBR, `dbg_occlusion.x`), the smaller of
// the two. Showing the raw screen-space term instead drew depth-rebuilt
// triangle facets and hair-card streaks on characters that the picture never
// uses. With a bake, room-scale occlusion lives in the baked light, not here.
fn dbg_applied_ao() -> f32 {
    let s = screen_gi_at(dbg_world);
    return min(screen_gi_visibility(s, draw.part.a < 0.5), dbg_occlusion.x);
}

// The part target's value in a view (`part`: what it holds otherwise).
fn dbg_part(part: vec4<f32>, alpha: f32) -> vec4<f32> {
    let m = dbg_mode();
    let a = select(1.0, alpha, draw.alpha_mode == 2u);
    var c = vec3<f32>(0.0);
    if m >= DBG_TOON_LAYERS && m <= DBG_TOON_LIGHT_DIR {
        // Only scene-lit MToon characters have these layers; elsewhere
        // nothing is written (the dim grey picture shows through).
        if !dbg_toon_on {
            return vec4<f32>(0.0);
        }
        switch m {
            case DBG_TOON_LAYERS: {
                // Lit 1, first shade 0.5, second shade 0.22 (linear).
                let shade_tone = mix(0.5, 0.22, dbg_toon_shade2);
                c = dbg_gamma(vec3<f32>(mix(shade_tone, 1.0, dbg_toon_lit)));
            }
            case DBG_TOON_LIT: { c = dbg_gamma(vec3<f32>(dbg_toon_lit)); }
            case DBG_TOON_SHADE2: { c = dbg_gamma(vec3<f32>(dbg_toon_shade2 * (1.0 - dbg_toon_lit))); }
            case DBG_TOON_CAST: { c = dbg_gamma(vec3<f32>(dbg_toon_cast)); }
            case DBG_TOON_LIT_COLOUR: { c = dbg_light(dbg_toon_lit_colour); }
            case DBG_TOON_SHADE_COLOUR: { c = dbg_light(dbg_toon_shade_colour); }
            case DBG_TOON_LIGHT_MIX: { c = dbg_light(dbg_toon_mix); }
            case DBG_TOON_RIM: { c = dbg_light(dbg_toon_rim); }
            default: { c = dbg_gamma(dbg_toon_dir * 0.5 + vec3<f32>(0.5)); }
        }
        return vec4<f32>(c, a);
    }
    switch m {
        case DBG_DIRECT: {
            c = dbg_light(dbg_direct);
        }
        case DBG_INDIRECT: {
            c = dbg_light(dbg_indirect);
        }
        case DBG_REFLECT: {
            c = dbg_light(dbg_reflect);
        }
        case DBG_AO: {
            c = vec3<f32>(dbg_applied_ao());
        }
        case DBG_SHADOW: {
            var seen = 1.0;
            if dbg_light_sum > 1e-4 {
                seen = dbg_light_seen / dbg_light_sum;
            }
            c = vec3<f32>(seen);
        }
        case DBG_SHADOW_SOURCE: {
            // Tint: which path the sun's shadow takes here; red: blocked by
            // the scene (map or rays), green: by a character (their map),
            // blue: by a lamp's shadow.
            c = vec3<f32>(0.12);
            if shadow.params.w > 0.5 {
                if shadow.rays.x > 0.5 {
                    c = vec3<f32>(0.05, 0.22, 0.25);
                } else if shadow.rays.w < 0.0 {
                    c = vec3<f32>(0.28, 0.18, 0.04);
                } else {
                    c = vec3<f32>(0.18, 0.08, 0.25);
                }
                let chars = shadow_map_pcss(shadow_dynamic, shadow_sampler, shadow.dynamic_view_proj, dbg_world + dbg_n * (shadow.params.y * 2.0), shadow.params.z, shadow.params.y, 0.012, 0.0);
                let scene_block = select(0.0, 1.0 - dbg_sun, dbg_sun < chars - 0.01);
                c += vec3<f32>(scene_block, 1.0 - chars, dbg_lamp_block) * 0.85;
            }
        }
        case DBG_NORMAL: {
            c = dbg_n * 0.5 + 0.5;
        }
        case DBG_ALBEDO: {
            c = dbg_gamma(dbg_albedo);
        }
        case DBG_ROUGH_METAL: {
            c = vec3<f32>(dbg_rough_metal, 0.0);
        }
        case DBG_EMISSIVE: {
            c = dbg_light(dbg_emissive);
        }
        case DBG_DEPTH: {
            c = vec3<f32>(clamp(dbg_distance / max(globals.debug.y, 0.1), 0.0, 1.0));
        }
        case DBG_LIGHTS: {
            c = vec3<f32>(clamp(dbg_lights / 16.0, 0.0, 1.0), 0.0, 0.0);
        }
        case DBG_OBJECT: {
            c = dbg_bytes(u32(max(draw.params.w, 0.0) + 0.5));
        }
        case DBG_MATERIAL: {
            c = vec3<f32>(clamp(draw.emissive.w, 0.0, 255.0), clamp(draw.uv_row0.w, 0.0, 255.0), 0.0) / 255.0;
        }
        case DBG_MOTION: {
            // Camera motion since the last frame (skinning not included;
            // the debug pass takes the G-buffer's motion with the deferred
            // renderer), pixels: rg = 0.5 + motion / 64.
            c = dbg_camera_motion();
        }
        case DBG_HISTORY: {
            // Last frame's result reused here (screen-space and ray-traced
            // GI, AO, SSR history): green yes, orange depth mismatch
            // (disocclusion), red off screen last frame, grey no history.
            c = vec3<f32>(0.25);
            if screen_gi.params.w > 0.5 {
                let clip = screen_gi.view_proj * vec4<f32>(dbg_world, 1.0);
                let ndc = clip.xy / max(clip.w, 1e-4);
                let uv = vec2<f32>(ndc.x * 0.5 + 0.5, 0.5 - ndc.y * 0.5);
                if clip.w <= 1e-4 || any(uv < vec2<f32>(0.0)) || any(uv > vec2<f32>(1.0)) {
                    c = vec3<f32>(1.0, 0.1, 0.1);
                } else {
                    _ = screen_gi_at(dbg_world);
                    c = select(vec3<f32>(1.0, 0.55, 0.0), vec3<f32>(0.15, 0.85, 0.25), screen_gi_found);
                }
            }
        }
        case DBG_RT_RAYS: {
            // Sun rays (two, more in a penumbra) and reflection rays.
            var rays = dbg_rt_rays;
            if shadow.rays.x > 0.5 && shadow.params.w > 0.5 && dot(dbg_n, normalize(shadow.towards_light.xyz)) >= -0.3 {
                rays += 2.0;
                if dbg_sun > 0.002 && dbg_sun < 0.998 {
                    rays += 4.0 * shadow.rays.x;
                }
            }
            c = vec3<f32>(clamp(rays / 64.0, 0.0, 1.0), 0.0, 0.0);
        }
        case DBG_RT_HITS: {
            // Reflection rays: grey not traced, blue miss (sky), hit red
            // (near) to yellow (5 m and more).
            c = dbg_gamma(vec3<f32>(0.12));
            if dbg_rt_hit >= 0.0 {
                if dbg_rt_hit > 1e8 {
                    c = vec3<f32>(0.1, 0.35, 1.0);
                } else {
                    c = mix(vec3<f32>(1.0, 0.0, 0.0), vec3<f32>(1.0, 1.0, 0.0), clamp(dbg_rt_hit / 5.0, 0.0, 1.0));
                }
            }
        }
        case DBG_WIRE, DBG_TRI_DENSITY: {
            c = dbg_facet * 0.5 + 0.5;
        }
        case DBG_CROWD_LOD: {
            // Instanced models (the crowd): green full detail (every frame,
            // springs), orange every other frame. Others grey.
            let shade = 0.25 + 0.2 * clamp(dbg_n.y, 0.0, 1.0);
            c = vec3<f32>(shade);
            if character.palette_stride > 0u {
                c = select(vec3<f32>(1.0, 0.55, 0.1), vec3<f32>(0.2, 0.9, 0.3), dbg_distance <= globals.debug.w) * (0.6 + 0.4 * clamp(dbg_n.y * 0.5 + 0.5, 0.0, 1.0));
            }
        }
        case DBG_TEXEL: {
            // Texels per pixel of the base texture (as the anisotropic
            // sampler sees it) and texels per metre, coded for
            // debug_view.wgsl (case 26u), which paints the heat map and
            // gives the numbers under the mouse. r: log2 texels/pixel from
            // -4 to +4, g: log2 texels/metre / 16, b: the checker (8 per
            // UV unit; 0 = no texture).
            let cells = floor(dbg_uv * 8.0);
            let checker = select(0.6, 1.0, abs(i32(cells.x) + i32(cells.y)) % 2 == 0);
            let size = textureDimensions(base_texture);
            if max(size.x, size.y) <= 1u {
                c = vec3<f32>(0.0);
            } else {
                c = vec3<f32>(
                    clamp((log2(max(dbg_texel, 1e-4)) + 4.0) / 8.0, 0.0, 1.0),
                    clamp(log2(max(dbg_texel_metre, 1.0)) / 16.0, 0.0, 1.0),
                    checker,
                );
            }
        }
        case DBG_TEXEL_FEEDBACK: {
            // Texture streaming's feedback (texture_stream.rs, like
            // Unreal's wanted mips): the size of map this pixel needs for
            // one texel per pixel, as the anisotropic sampler reads it
            // (r: log2 size from 4 to 16 over 0..1), and the generated
            // material (g: code × 8 + 4, robust to a step or two of
            // rounding). Only the `material` presets; see-through draws
            // write nothing (the blend would mix two codes).
            let size = textureDimensions(base_texture);
            let code = u32(clamp(draw.emissive.w, 0.0, 255.0) + 0.5);
            if max(size.x, size.y) <= 1u || code == 0u || code >= 254u || draw.alpha_mode == 2u {
                return vec4<f32>(0.0);
            }
            let need = f32(max(size.x, size.y)) / max(dbg_texel, 1e-6);
            return vec4<f32>(clamp((log2(need) - 4.0) / 12.0, 0.0, 1.0), (f32(code) * 8.0 + 4.0) / 255.0, 1.0, 1.0);
        }
        case DBG_GI_PROBES: {
            // The baked GI volume (render/gi_volume.rs, screen_gi_apply.wgsl):
            // its light on the surface, and where a probe of the grid lies
            // close to the surface a dot, green in the open, red inside
            // geometry (left out); magenta: nothing baked.
            c = gi_volume_debug(dbg_world, dbg_n);
        }
        case DBG_SHADOW_LAYERS: {
            // Each shadow in its own colour, added up on black: the sun's
            // yellow, the key lamp's (the brightest lamp here) cyan, the
            // other lamps' magenta, contact occlusion (AO) grey.
            let ao = dbg_applied_ao();
            let sun_block = select(0.0, 1.0 - clamp(dbg_sun, 0.0, 1.0), shadow.params.w > 0.5);
            let other_block = dbg_other_block / max(dbg_other_y, 1e-5);
            c = vec3<f32>(0.04)
                + vec3<f32>(1.0, 0.85, 0.05) * (sun_block * 0.3)
                + vec3<f32>(0.05, 0.85, 1.0) * (dbg_key_block * 0.8)
                + vec3<f32>(1.0, 0.15, 0.9) * (other_block * 0.8)
                + vec3<f32>(0.5) * (1.0 - ao);
            c = clamp(c, vec3<f32>(0.0), vec3<f32>(1.0));
        }
        case DBG_ROUGHNESS: {
            c = vec3<f32>(dbg_rough_metal.x);
        }
        case DBG_METALLIC: {
            c = vec3<f32>(dbg_rough_metal.y);
        }
        case DBG_SPECULAR: {
            c = dbg_light(dbg_spec);
        }
        case DBG_DIFFUSE: {
            c = dbg_light(max(dbg_direct - dbg_spec, vec3<f32>(0.0)));
        }
        case DBG_SUN_ONLY: {
            c = dbg_light(dbg_sun_direct());
        }
        case DBG_LAMPS_ONLY: {
            c = dbg_light(max(dbg_direct - dbg_sun_direct(), vec3<f32>(0.0)));
        }
        case DBG_SKY_BOUNCE: {
            c = dbg_light(dbg_indirect + dbg_reflect);
        }
        case DBG_ALBEDO_CHECK: {
            // r: the base colour's luminance as an sRGB value, g: metal.
            let y = dot(clamp(dbg_albedo, vec3<f32>(0.0), vec3<f32>(1.0)), vec3<f32>(0.2126, 0.7152, 0.0722));
            c = vec3<f32>(dbg_srgb(y), select(0.0, 1.0, dbg_rough_metal.y > 0.5), 0.0);
        }
        case DBG_NOISE: {
            // The camera's motion, as the motion view (the debug pass uses
            // it where there is no G-buffer motion).
            c = dbg_camera_motion();
        }
        case DBG_PENUMBRA: {
            c = dbg_penumbra();
        }
        case DBG_HISTORY_LEN: {
            // Frames of history / 24. Deferred: the traced sun's (and
            // reflections') accumulated frames, which the debug pass reads
            // from the denoiser's history (b = 0.5 asks for it); forward:
            // only the bounced light / AO reuses last frame (all or
            // nothing).
            var frames = 0.0;
            if dbg_deferred_sun() {
                return vec4<f32>(0.0, 0.0, 0.5, a);
            } else if screen_gi.params.w > 0.5 {
                _ = screen_gi_screen_at(dbg_world);
                frames = select(0.0, 24.0, screen_gi_found);
            } else {
                // Nothing here keeps a history: b = 1 marks it.
                return vec4<f32>(0.0, 0.0, 1.0, a);
            }
            c = vec3<f32>(clamp(frames / 24.0, 0.0, 1.0), 0.0, 0.0);
        }
        case DBG_OVERDRAW: {
            // Added up by the blend (the views' own pipelines): one step
            // per shaded fragment.
            return vec4<f32>(1.0 / 255.0, 0.0, 0.0, 1.0);
        }
        case DBG_COST: {
            // Lights evaluated plus rays traced by this fragment (and one
            // for the fragment itself), added up over every fragment
            // shaded at the pixel.
            return vec4<f32>(min(1.0 + dbg_lights + dbg_ray_count(), 255.0) / 255.0, 0.0, 0.0, 1.0);
        }
        default: {
            return part;
        }
    }
    return vec4<f32>(c, a);
}

// The sun's part of the direct light: exact where the shader split it,
// else by the sun's share of the light arriving (MToon mixes its lights
// into one key light).
fn dbg_sun_direct() -> vec3<f32> {
    if dbg_split_known {
        return dbg_sun_part;
    }
    return dbg_direct * clamp(dbg_sun_seen / max(dbg_light_seen, 1e-5), 0.0, 1.0);
}

// Linear to the sRGB curve.
fn dbg_srgb(x: f32) -> f32 {
    let v = clamp(x, 0.0, 1.0);
    return select(1.055 * pow(v, 1.0 / 2.4) - 0.055, v * 12.92, v <= 0.0031308);
}

// The deferred renderer's traced sun is what this fragment reads.
fn dbg_deferred_sun() -> bool {
    return deferred_on() && shadow.rays.x > 0.5 && shadow.params.w > 0.5;
}

// Rays this fragment costs: the sun's (two, more in a penumbra; a quarter
// of that when the deferred renderer traces at half resolution) and the
// reflection's.
fn dbg_ray_count() -> f32 {
    var rays = dbg_rt_rays;
    if shadow.rays.x > 0.5 && shadow.params.w > 0.5 && dot(dbg_n, normalize(shadow.towards_light.xyz)) >= -0.3 {
        var sun_rays = 2.0;
        if dbg_sun > 0.002 && dbg_sun < 0.998 {
            sun_rays += 4.0 * shadow.rays.x;
        }
        rays += sun_rays * select(1.0, 0.25, deferred_on());
    }
    return rays;
}

fn dbg_camera_motion() -> vec3<f32> {
    // Pixels since the last frame: rg = 0.5 + motion / 64.
    var c = vec3<f32>(0.5, 0.5, 1.0);
    if screen_gi.params.w > 0.5 {
        let clip = screen_gi.view_proj * vec4<f32>(dbg_world, 1.0);
        if clip.w > 1e-4 {
            let ndc = clip.xy / clip.w;
            let before = vec2<f32>(ndc.x * 0.5 + 0.5, 0.5 - ndc.y * 0.5) * screen_gi.size.xy;
            let motion = dbg_pixel - before;
            c = vec3<f32>(clamp(vec2<f32>(0.5) + motion / 64.0, vec2<f32>(0.0), vec2<f32>(1.0)), 0.5);
        }
    }
    return c;
}

// The sun's penumbra here. r: its width / 32 cm (blocker distance x the
// sun disc's angular diameter), g: 0 no blocker (fully lit), 0.5 a blocker
// found, 1 no answer (facing away from the sun, sun shadows off or no ray
// tracing), b: blocker distance / 20 m. Where the deferred renderer traces
// the sun, g = 0.3: the debug pass takes the denoiser's own blocker
// distance (what it blurs by) from its history; else rays from here.
fn dbg_penumbra() -> vec3<f32> {
    let l = normalize(shadow.towards_light.xyz);
    if shadow.params.w < 0.5 || shadow.rays.x < 0.5 || dot(dbg_n, l) < 0.0 {
        return vec3<f32>(0.0, 1.0, 0.0);
    }
    var t = 0.0;
    if dbg_deferred_sun() {
        return vec3<f32>(0.0, 0.3, 0.0);
    } else {
        let up = select(vec3<f32>(0.0, 1.0, 0.0), vec3<f32>(1.0, 0.0, 0.0), abs(l.y) > 0.99);
        let b0 = normalize(cross(up, l));
        let origin = dbg_world + dbg_n * 0.01 + l * 0.002;
        let t0 = dbg_blocker(origin, l);
        let t1 = dbg_blocker(origin, normalize(l + b0 * shadow.rays.y));
        let t2 = dbg_blocker(origin, normalize(l - b0 * shadow.rays.y));
        if t0 < 0.0 {
            return vec3<f32>(0.0, 1.0, 0.0);
        }
        t = 1e9;
        if t0 > 0.0 {
            t = min(t, t0);
        }
        if t1 > 0.0 {
            t = min(t, t1);
        }
        if t2 > 0.0 {
            t = min(t, t2);
        }
        if t > 1e8 {
            t = 0.0;
        }
    }
    if t <= 0.0 {
        return vec3<f32>(0.0);
    }
    let width_cm = t * 2.0 * shadow.rays.y * 100.0;
    return vec3<f32>(clamp(width_cm / 32.0, 0.0, 1.0), 0.5, clamp(t / 20.0, 0.0, 1.0));
}
