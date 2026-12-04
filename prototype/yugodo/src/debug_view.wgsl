// Render debug views (debug_view.rs): the scene targets into the picture,
// instead of post-processing. Mode numbers as in debug_view_mesh.wgsl.
//
// Inputs (single-sample, resolved): the HDR scene, the part target (a
// view's value from the shaders, alpha 1 where written; or the Yugo style's
// part ID and character mask) and the view distance (characters only, m);
// the deferred renderer's motion vectors (1×1 without it), the noise view's
// state (r: last frame's compressed luminance, g: the accumulated change)
// and the finished picture (the exposure zones, drawn after
// post-processing). The output is linear (the target is sRGB); values the
// shaders stored display-encoded come back through gamma 2.2.
//
// Three entry points share `view`: `fs_debug` (the picture), `fs_probe`
// (the number under the mouse, into a 1×1 float target) and `fs_noise`
// (the noise view's state for the next frame).

struct DebugParams {
    // x mode, y exposure (linear), z depth / distance range (m), w 1 when
    // `gmotion` holds the deferred renderer's motion vectors.
    params: vec4<f32>,
    // xy the pixel under the mouse (the probe), z 1 when the noise state
    // of the last frame is usable.
    pick: vec4<f32>,
    // xy the picture's size (pixels), z tan(the sun disc's radius), w 1
    // when `sun_history` holds the deferred renderer's traced sun.
    size: vec4<f32>,
};

@group(0) @binding(0) var hdr: texture_2d<f32>;
@group(0) @binding(1) var part: texture_2d<f32>;
@group(0) @binding(2) var distance_map: texture_2d<f32>;
@group(0) @binding(3) var<uniform> debug: DebugParams;
@group(0) @binding(4) var gmotion: texture_2d<f32>;
@group(0) @binding(5) var noise_state: texture_2d<f32>;
@group(0) @binding(6) var finished: texture_2d<f32>;
@group(0) @binding(7) var linear_sampler: sampler;
// The deferred renderer's traced sun as its denoiser keeps it (half
// resolution): r visibility, g view depth, b blocker distance (m), a frames
// of history.
@group(0) @binding(8) var sun_history: texture_2d<f32>;

// The Yugo character post's layers (debug_view.rs `YUGO_LAYERS`): how much
// each one alone changes the picture's brightness (display code, signed).
@group(0) @binding(9) var yugo_layers: texture_2d_array<f32>;

fn sun_history_at(p: vec2<i32>) -> vec4<f32> {
    let hsize = vec2<f32>(textureDimensions(sun_history));
    let q = vec2<i32>((vec2<f32>(p) + 0.5) / debug.size.xy * hsize);
    return textureLoad(sun_history, clamp(q, vec2<i32>(0), vec2<i32>(hsize) - 1), 0);
}

@vertex
fn vs_fullscreen(@builtin(vertex_index) index: u32) -> @builtin(position) vec4<f32> {
    let uv = vec2<f32>(f32((index << 1u) & 2u), f32(index & 2u));
    return vec4<f32>(uv * 2.0 - 1.0, 0.0, 1.0);
}

fn luma(c: vec3<f32>) -> f32 {
    return dot(c, vec3<f32>(0.2126, 0.7152, 0.0722));
}

fn heat(t: f32) -> vec3<f32> {
    let x = clamp(t, 0.0, 1.0);
    return clamp(vec3<f32>(1.5 - abs(4.0 * x - 3.0), 1.5 - abs(4.0 * x - 2.0), 1.5 - abs(4.0 * x - 1.0)), vec3<f32>(0.0), vec3<f32>(1.0));
}

fn decode(c: vec3<f32>) -> vec3<f32> {
    return pow(max(c, vec3<f32>(0.0)), vec3<f32>(2.2));
}

// sRGB code values (0..1) to linear, exact (the inverse of an sRGB target).
fn srgb_linear(c: vec3<f32>) -> vec3<f32> {
    let v = clamp(c, vec3<f32>(0.0), vec3<f32>(1.0));
    return select(pow((v + vec3<f32>(0.055)) / 1.055, vec3<f32>(2.4)), v / 12.92, v <= vec3<f32>(0.04045));
}

fn srgb_code(x: f32) -> f32 {
    let v = clamp(x, 0.0, 1.0);
    return select(1.055 * pow(v, 1.0 / 2.4) - 0.055, v * 12.92, v <= 0.0031308);
}

fn hash(v: u32) -> vec3<f32> {
    var h = v * 747796405u + 2891336453u;
    h = ((h >> ((h >> 28u) + 4u)) ^ h) * 277803737u;
    h = (h >> 22u) ^ h;
    return vec3<f32>(f32(h & 255u), f32((h >> 8u) & 255u), f32((h >> 16u) & 255u)) / 255.0 * 0.8 + 0.2;
}

fn part_at(p: vec2<i32>) -> vec4<f32> {
    let last = vec2<i32>(textureDimensions(part)) - 1;
    return textureLoad(part, clamp(p, vec2<i32>(0), last), 0);
}

// A triangle edge between two pixels (their facet normals differ) or the
// edge of a surface.
fn edge(a: vec4<f32>, b: vec4<f32>) -> f32 {
    if (a.a > 0.5) != (b.a > 0.5) {
        return 1.0;
    }
    if a.a < 0.5 {
        return 0.0;
    }
    return select(0.0, 1.0, distance(a.rgb, b.rgb) > 0.02);
}

// Light the shaders stored for display (dbg_light) back to EV (0 EV = a
// white surface under the main light).
fn stored_ev(c: vec3<f32>) -> f32 {
    let e = -log(max(vec3<f32>(1.0) - decode(c), vec3<f32>(1e-4)));
    return log2(max(luma(e), 1e-6));
}

// Motion since the last frame at pixel `p`, in pixels of the picture: the
// G-buffer's (camera and the surfaces' own motion, skinning included) with
// the deferred renderer, else the camera's motion the shaders stored.
fn motion_px(p: vec2<i32>) -> vec2<f32> {
    if debug.params.w > 0.5 {
        let gsize = vec2<f32>(textureDimensions(gmotion));
        let q = vec2<i32>((vec2<f32>(p) + 0.5) / debug.size.xy * gsize);
        let mv = textureLoad(gmotion, clamp(q, vec2<i32>(0), vec2<i32>(gsize) - 1), 0).xy;
        return mv * debug.size.xy;
    }
    let v = part_at(p);
    // (A silhouette's blended edge is no motion.)
    if v.a < 0.99 {
        return vec2<f32>(0.0);
    }
    // 8 bits: half a step is no motion.
    let m = (v.rg - vec2<f32>(0.5)) * 64.0;
    return select(m, vec2<f32>(0.0), abs(m) < vec2<f32>(0.2));
}

fn hue(h: f32) -> vec3<f32> {
    return clamp(abs(fract(h + vec3<f32>(0.0, 2.0 / 3.0, 1.0 / 3.0)) * 6.0 - 3.0) - 1.0, vec3<f32>(0.0), vec3<f32>(1.0));
}

// A layer view's linear value (scene-referred, before exposure; rgb and
// whether anything is there): the shaders stored its largest channel in
// the distance target and the colour over it in the part target. The
// picture before post-processing (54) is the HDR target itself.
fn linear_value(mode: u32, p: vec2<i32>) -> vec4<f32> {
    let size = vec2<i32>(textureDimensions(hdr));
    let q = clamp(p, vec2<i32>(0), size - 1);
    if mode == 54u {
        return vec4<f32>(max(textureLoad(hdr, q, 0).rgb, vec3<f32>(0.0)), 1.0);
    }
    let v = part_at(p);
    let top = textureLoad(distance_map, clamp(p, vec2<i32>(0), vec2<i32>(textureDimensions(distance_map)) - 1), 0).r;
    return vec4<f32>(v.rgb * max(top, 0.0) * step(0.5, v.a), step(0.5, v.a));
}

struct View {
    // The picture's colour (linear).
    colour: vec3<f32>,
    // The numbers under the mouse (what they are: debug_view.rs
    // `probe_text`), w 1 where the view has a value.
    value: vec4<f32>,
};

fn view(mode: u32, p: vec2<i32>) -> View {
    let size = vec2<i32>(textureDimensions(hdr));
    let scene = textureLoad(hdr, clamp(p, vec2<i32>(0), size - 1), 0).rgb;
    let exposure = debug.params.y;
    // Where no view value was written (sky, a scene file): the picture,
    // grey and dim.
    let y = luma(scene) * exposure;
    let backdrop = vec3<f32>(y / (1.0 + y) * 0.3);
    let v = part_at(p);
    var out: View;
    out.colour = mix(backdrop, decode(v.rgb), v.a);
    out.value = vec4<f32>(v.rgb, v.a);
    switch mode {
        case 4u: {
            // Luminance in EV (1.0 = a white surface under the main light =
            // 0 EV): -8 blue ... +4 red, a line at every whole EV.
            let ev = log2(max(y, 1e-6));
            let t = (ev + 8.0) / 12.0;
            let f = fract(ev);
            let w = fwidth(ev);
            let line = 1.0 - smoothstep(0.0, max(w * 1.5, 1e-4), min(f, 1.0 - f));
            out.colour = heat(t) * (1.0 - 0.35 * line);
            out.value = vec4<f32>(ev, 0.0, 0.0, 1.0);
        }
        case 2u, 3u, 5u, 12u, 30u, 31u, 32u, 33u, 34u: {
            // Light: the number is its EV.
            out.value = vec4<f32>(stored_ev(v.rgb), 0.0, 0.0, v.a);
        }
        case 9u: {
            out.value = vec4<f32>(v.rgb * 2.0 - 1.0, v.a);
        }
        case 10u: {
            // Base colour as sRGB values (the shaders stored gamma 2.2).
            let c = decode(v.rgb);
            out.value = vec4<f32>(srgb_code(c.r), srgb_code(c.g), srgb_code(c.b), v.a) * vec4<f32>(255.0, 255.0, 255.0, 1.0);
        }
        case 13u: {
            out.value = vec4<f32>(v.r * debug.params.z, 0.0, 0.0, v.a);
        }
        case 17u: {
            // The style's part ID (rg) and character slot (b), mask in alpha:
            // the character layer's coverage after occlusion. Where
            // something translucent (glass, a sheer curtain) is in front,
            // the mask is partly covered: the ID fades and turns red by
            // how much is hidden. Fully hidden: nothing (the backdrop).
            let hidden = select(0.0, 1.0 - v.a, v.a > 0.004 && v.a < 0.996 && dot(v.rgb, vec3<f32>(1.0)) > 0.0);
            out.colour = mix(out.colour, vec3<f32>(1.0, 0.05, 0.02), hidden * 0.75);
            out.value = vec4<f32>(v.a, 0.0, 0.0, 1.0);
        }
        case 18u: {
            let d = textureLoad(distance_map, p, 0).r;
            out.value = vec4<f32>(d, 0.0, 0.0, 1.0);
            if d > 1000.0 || d <= 0.0 {
                out.colour = backdrop;
                out.value = vec4<f32>(0.0);
            } else {
                out.colour = vec3<f32>(1.0 - clamp(d / debug.params.z, 0.0, 1.0));
            }
        }
        case 26u: {
            // Texel density (debug_view_mesh.wgsl DBG_TEXEL): r log2
            // texels/pixel (-4..4), g log2 texels/metre / 16, b checker
            // (0 = no texture). Heat: 1/4 blue, 1 green, 4 red.
            let per_px = exp2(v.r * 8.0 - 4.0);
            let per_m = exp2(v.g * 16.0);
            let textured = v.b > 0.3;
            let c = select(vec3<f32>(0.2), decode(heat(v.r * 2.0 - 0.5) * v.b), textured);
            out.colour = mix(backdrop, c, v.a);
            out.value = vec4<f32>(per_px, per_m, select(1.0, 0.0, textured), v.a);
        }
        case 68u: {
            // Texture streaming's feedback (debug_view_mesh.wgsl
            // DBG_TEXEL_FEEDBACK): the stored bytes as they are, read back
            // by texture_stream.rs (undo the target's sRGB encoding);
            // black where nothing was measured.
            out.colour = select(vec3<f32>(0.0), srgb_linear(v.rgb), v.a > 0.5);
            out.value = vec4<f32>(0.0);
        }
        case 14u: {
            out.colour = mix(backdrop, heat(v.r * 16.0 / 8.0), v.a);
            out.value = vec4<f32>(v.r * 16.0, 0.0, 0.0, v.a);
        }
        case 21u: {
            out.colour = mix(backdrop, heat(v.r * 64.0 / 32.0), v.a);
            out.value = vec4<f32>(v.r * 64.0, 0.0, 0.0, v.a);
        }
        case 15u, 16u: {
            if v.a < 0.99 {
                out.colour = backdrop;
            } else {
                let b = vec3<u32>(round(v.rgb * 255.0));
                let id = b.x | (b.y << 8u) | (b.z << 16u);
                out.colour = hash(id + 1u);
            }
        }
        case 19u: {
            // Motion: the direction as a hue, brighter the faster (16
            // pixels a frame and more: full); still: dark grey.
            let m = motion_px(p);
            let speed = length(m);
            let covered = select(step(0.99, v.a), 1.0, debug.params.w > 0.5);
            let c = mix(vec3<f32>(0.03), hue(atan2(m.y, m.x) / 6.2831853), clamp(speed / 16.0, 0.0, 1.0));
            out.colour = mix(backdrop, select(c, vec3<f32>(0.03), speed < 0.05), covered);
            out.value = vec4<f32>(m, speed, covered);
        }
        case 23u: {
            let e = max(edge(v, part_at(p + vec2<i32>(1, 0))), edge(v, part_at(p + vec2<i32>(0, 1))));
            let base = select(backdrop, decode(v.rgb) * 0.35, v.a > 0.5);
            out.colour = mix(base, vec3<f32>(0.2, 1.0, 0.5), e);
            out.value = vec4<f32>(0.0);
        }
        case 24u: {
            // Triangle edges within 7 x 7 pixels: blue few, red many.
            var edges = 0.0;
            for (var j = -3; j <= 3; j++) {
                for (var i = -3; i <= 3; i++) {
                    let q = p + vec2<i32>(i, j);
                    let a = part_at(q);
                    edges += max(edge(a, part_at(q + vec2<i32>(1, 0))), edge(a, part_at(q + vec2<i32>(0, 1))));
                }
            }
            out.colour = select(heat(edges / 24.0), backdrop, v.a < 0.5);
            out.value = vec4<f32>(edges, 0.0, 0.0, v.a);
        }
        case 35u: {
            // Base colour range check. r: luminance as an sRGB value, g:
            // metal. Non-metals 30-240, metals 180-255: grey in range,
            // red too dark, blue too bright.
            let code = v.r * 255.0;
            let metal = v.g > 0.5;
            let lo = select(30.0, 180.0, metal);
            let hi = select(240.0, 255.5, metal);
            let grey = vec3<f32>(pow(v.r, 2.2)) * 0.6 + 0.02;
            var c = grey;
            var verdict = 0.0;
            if code < lo - 0.5 {
                c = vec3<f32>(0.9, 0.04, 0.02) * (0.55 + 0.45 * v.r * 255.0 / lo);
                verdict = -1.0;
            } else if code > hi + 0.5 {
                c = vec3<f32>(0.05, 0.25, 1.0);
                verdict = 1.0;
            }
            out.colour = mix(backdrop, c, v.a);
            out.value = vec4<f32>(code, v.g, verdict, v.a);
        }
        case 36u: {
            // Noise: how much the picture's brightness changes from frame
            // to frame here (share of the display range, averaged over
            // about 8 frames); blue steady, red 4 % and more.
            let s = textureLoad(noise_state, clamp(p, vec2<i32>(0), vec2<i32>(textureDimensions(noise_state)) - 1), 0);
            out.colour = heat(s.g / 0.04);
            out.value = vec4<f32>(s.g * 100.0, 0.0, 0.0, 1.0);
        }
        case 37u: {
            // Penumbra width (r × 32 cm); g 0 lit, 0.5 blocker, 1 no
            // answer, 0.3 the deferred renderer's history has it.
            var width_cm = v.r * 32.0;
            var blocker_m = v.b * 20.0;
            var state = v.g;
            if v.g > 0.2 && v.g < 0.4 {
                state = 1.0;
                if debug.size.w > 0.5 {
                    let h = sun_history_at(p);
                    blocker_m = h.b;
                    width_cm = h.b * 2.0 * debug.size.z * 100.0;
                    state = select(0.0, 0.5, h.b > 0.0);
                }
            }
            var c = vec3<f32>(0.10) + backdrop;
            if state > 0.75 {
                let stripe = step(0.5, fract(f32(p.x + p.y) / 12.0));
                c = vec3<f32>(0.012 + 0.012 * stripe);
            } else if state > 0.25 {
                c = heat(width_cm / 32.0);
            }
            out.colour = mix(backdrop, c, v.a);
            out.value = vec4<f32>(width_cm, blocker_m, state, v.a);
        }
        case 38u: {
            // History length (r × 24 frames): red none, yellow 12, green
            // 24. b 1: nothing keeps a history here; b 0.5: the deferred
            // renderer's traced sun does (its history has the count).
            var frames = v.r * 24.0;
            var none = v.b > 0.75;
            if v.b > 0.25 && v.b < 0.75 {
                if debug.size.w > 0.5 {
                    frames = sun_history_at(p).a;
                } else {
                    none = true;
                }
            }
            let t = clamp(frames / 24.0, 0.0, 1.0);
            var c = mix(vec3<f32>(0.9, 0.05, 0.03), vec3<f32>(0.9, 0.8, 0.05), clamp(t * 2.0, 0.0, 1.0));
            c = mix(c, vec3<f32>(0.05, 0.75, 0.15), clamp(t * 2.0 - 1.0, 0.0, 1.0));
            if none {
                c = vec3<f32>(0.05);
            }
            out.colour = mix(backdrop, c, v.a);
            out.value = vec4<f32>(frames, select(0.0, 1.0, none), 0.0, v.a);
        }
        case 39u: {
            // Fragments shaded at the pixel (the blend added them up).
            let n = v.r * 255.0;
            // 1 blue, 2 light blue, 4 green, 6 orange, 8 and more red.
            out.colour = select(heat(n / 8.0), backdrop, n < 0.5);
            out.value = vec4<f32>(n, 0.0, 0.0, select(0.0, 1.0, n >= 0.5));
        }
        case 40u: {
            // Shading cost: lights evaluated + rays traced, every shaded
            // fragment added up.
            let n = v.r * 255.0;
            out.colour = select(heat(n / 40.0), backdrop, n < 0.5);
            out.value = vec4<f32>(n, 0.0, 0.0, select(0.0, 1.0, n >= 0.5));
        }
        case 41u: {
            // Exposure zones of the finished picture (false colour).
            let fsize = vec2<i32>(textureDimensions(finished));
            let c = textureLoad(finished, clamp(p, vec2<i32>(0), fsize - 1), 0).rgb;
            let code = srgb_code(luma(c));
            let top = srgb_code(max(c.r, max(c.g, c.b)));
            let grey = vec3<f32>(luma(c));
            var zone = 0.0;
            var z = grey;
            if top >= 0.985 {
                z = vec3<f32>(1.0, 0.02, 0.02);
                zone = 5.0;
            } else if code >= 0.90 {
                z = vec3<f32>(1.0, 0.85, 0.0);
                zone = 4.0;
            } else if code >= 0.38 && code <= 0.56 {
                z = vec3<f32>(0.05, 0.6, 0.1);
                zone = 3.0;
            } else if top <= 0.025 {
                z = vec3<f32>(0.35, 0.0, 0.6);
                zone = 1.0;
            } else if code <= 0.10 {
                z = vec3<f32>(0.0, 0.12, 0.8);
                zone = 2.0;
            }
            out.colour = z;
            out.value = vec4<f32>(code * 100.0, zone, 0.0, 1.0);
        }
        case 6u, 7u, 11u, 28u, 29u: {
            // Stored as they are (0-1).
            out.value = vec4<f32>(v.rgb, v.a);
        }
        case 44u, 45u, 46u, 47u, 48u, 49u, 50u, 51u, 52u, 53u, 54u: {
            // The layers: linear (drawn through post-processing's own
            // display transform, debug_view.rs).
            let l = linear_value(mode, p);
            out.colour = l.rgb;
            out.value = l;
        }
        case 55u: {
            // Rebuild error: |picture - sum of the layers|, largest
            // channel, on a logarithmic heat scale: blue 1/4096 of white
            // and less (float error), red 1/16 and more.
            let l = linear_value(mode, p);
            let e = max(l.r, max(l.g, l.b));
            out.colour = select(backdrop, heat((log2(max(e, 1e-6)) + 12.0) / 8.0), l.a > 0.5);
            out.value = vec4<f32>(e, e / max(luma(scene), 1e-4) * 100.0, 0.0, l.a);
        }
        case 56u: {
            // Post difference: the finished picture against the same
            // picture without the character post (`noise_state` holds it):
            // red where the post darkens, green where it brightens, on a
            // dim grey; blue marks the character mask.
            let fsize = vec2<i32>(textureDimensions(finished));
            let after = textureLoad(finished, clamp(p, vec2<i32>(0), fsize - 1), 0).rgb;
            let before = textureLoad(noise_state, clamp(p, vec2<i32>(0), vec2<i32>(textureDimensions(noise_state)) - 1), 0).rgb;
            let d = srgb_code(luma(after)) - srgb_code(luma(before));
            // (The Yugo style's part target: characters carry their part
            // colour and slot, everything else is black.)
            let who = step(0.5, v.a) * step(0.004, max(v.r, max(v.g, v.b)));
            var c = vec3<f32>(luma(after) * 0.2 + 0.01) + vec3<f32>(0.0, 0.0, 0.12) * who;
            c += vec3<f32>(1.0, 0.03, 0.03) * clamp(-d * 8.0, 0.0, 1.0) + vec3<f32>(0.05, 1.0, 0.1) * clamp(d * 8.0, 0.0, 1.0);
            out.colour = c;
            out.value = vec4<f32>(d * 100.0, who, 0.0, 1.0);
        }
        case 57u: {
            // The character post's layers, each in its tint by how much it
            // alone changes the brightness, over the picture without them.
            let fsize = vec2<i32>(textureDimensions(finished));
            let base = textureLoad(finished, clamp(p, vec2<i32>(0), fsize - 1), 0).rgb;
            var tints = array<vec3<f32>, 9>(
                vec3<f32>(0.1, 0.25, 1.0), vec3<f32>(1.0, 0.9, 0.2), vec3<f32>(0.55, 0.55, 0.55),
                vec3<f32>(0.1, 0.9, 0.9), vec3<f32>(0.6, 0.3, 1.0), vec3<f32>(1.0, 1.0, 1.0),
                vec3<f32>(1.0, 0.1, 0.1), vec3<f32>(1.0, 0.45, 0.0), vec3<f32>(0.2, 1.0, 0.3));
            let lsize = vec2<i32>(textureDimensions(yugo_layers));
            let q = clamp(p, vec2<i32>(0), lsize - 1);
            var c = vec3<f32>(luma(base) * 0.2 + 0.01);
            var most = 0.0;
            var which = -1.0;
            var total = 0.0;
            for (var k = 0; k < 9; k++) {
                let d = textureLoad(yugo_layers, q, k, 0).r;
                // (Under 1 %: the renderer's own frame-to-frame grain, the
                // layers being measured on different frames.)
                c += tints[k] * clamp((abs(d) - 0.01) * 8.0, 0.0, 1.0);
                total += d;
                if abs(d) > abs(most) {
                    most = d;
                    which = f32(k);
                }
            }
            out.colour = c;
            out.value = vec4<f32>(which, most * 100.0, total * 100.0, 1.0);
        }
        default: {
        }
    }
    return out;
}

@fragment
fn fs_debug(@builtin(position) position: vec4<f32>) -> @location(0) vec4<f32> {
    return vec4<f32>(view(u32(debug.params.x + 0.5), vec2<i32>(position.xy)).colour, 1.0);
}

// A layer view's linear value, for post-processing's display transform.
@fragment
fn fs_linear(@builtin(position) position: vec4<f32>) -> @location(0) vec4<f32> {
    return vec4<f32>(linear_value(u32(debug.params.x + 0.5), vec2<i32>(position.xy)).rgb, 1.0);
}

// One Yugo layer: the brightness (display code) of the picture with only
// that layer (`noise_state`) minus the picture with none (`finished`).
@fragment
fn fs_yugo_store(@builtin(position) position: vec4<f32>) -> @location(0) vec4<f32> {
    let p = vec2<i32>(position.xy);
    let with_layer = textureLoad(noise_state, clamp(p, vec2<i32>(0), vec2<i32>(textureDimensions(noise_state)) - 1), 0).rgb;
    let without = textureLoad(finished, clamp(p, vec2<i32>(0), vec2<i32>(textureDimensions(finished)) - 1), 0).rgb;
    return vec4<f32>(srgb_code(luma(with_layer)) - srgb_code(luma(without)), 0.0, 0.0, 1.0);
}

@fragment
fn fs_probe(@builtin(position) position: vec4<f32>) -> @location(0) vec4<f32> {
    return view(u32(debug.params.x + 0.5), vec2<i32>(debug.pick.xy)).value;
}

// The noise view's state: this frame's brightness (compressed to 0-1 like
// the display) and its change against last frame's at the place the pixel
// came from, averaged over about 8 frames.
@fragment
fn fs_noise(@builtin(position) position: vec4<f32>) -> @location(0) vec4<f32> {
    let p = vec2<i32>(position.xy);
    let y = luma(textureLoad(hdr, p, 0).rgb) * debug.params.y;
    let now = y / (1.0 + y);
    var change = 0.0;
    let before_uv = (position.xy - motion_px(p)) / debug.size.xy;
    if debug.pick.z > 0.5 && all(before_uv >= vec2<f32>(0.0)) && all(before_uv <= vec2<f32>(1.0)) {
        let before = textureSampleLevel(noise_state, linear_sampler, before_uv, 0.0).rg;
        change = mix(before.g, abs(now - before.r), 0.125);
    }
    return vec4<f32>(now, change, 0.0, 1.0);
}
