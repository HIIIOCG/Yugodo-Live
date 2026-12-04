// Deferred renderer: temporal anti-aliasing and upscaling, then sharpening
// (render/deferred.rs). Full-screen passes at the output size.
//
// fs_taa: for each output pixel, this frame's samples (drawn at the render
// scale with a sub-pixel jitter) within 1.5 render pixels, weighted by their
// distance (a Gaussian close to Blackman-Harris); last frame's output found
// through the G-buffer's motion vector (of the nearest surface in the 3×3,
// so edges of moving objects take their own motion), read with a
// Catmull-Rom filter; history kept inside the neighbourhood's colour box
// (YCoCg, mean ± 1.25 sigma); rejected where the view depth it was made at
// does not match (disocclusion: what a moving character uncovers). Blended
// in a tone-mapped space (bright pixels do not flicker). The part ID / mask
// target is carried to the output size through the same filter as this
// frame's colour, the distance from the nearest character sample.
// fs_sharpen: contrast-limited unsharp mask on the result.

struct Taa {
    // render width, height, output width, height
    size: vec4<f32>,
    // x, y: this frame's jitter (render pixels, +y down); z history usable
    // (1/0); w near plane (m)
    a: vec4<f32>,
    // x sharpening (0..1), y smallest blend weight of the current frame,
    // z a render debug view with smooth values is shown (1/0): its values
    // in the part target accumulate over frames like the colour; w that
    // view's part history is usable (1/0: not right after switching views)
    b: vec4<f32>,
};

@group(0) @binding(0) var<uniform> taa: Taa;
@group(0) @binding(1) var hdr: texture_2d<f32>;
@group(0) @binding(2) var depth: texture_depth_2d;
@group(0) @binding(3) var motion: texture_2d<f32>;
@group(0) @binding(4) var history: texture_2d<f32>;
@group(0) @binding(5) var part: texture_2d<f32>;
@group(0) @binding(6) var distance: texture_2d<f32>;
@group(0) @binding(7) var linear_sampler: sampler;
// Frames each output pixel has accumulated (r), last frame's.
@group(0) @binding(10) var history_len: texture_2d<f32>;
// Last frame's accumulated debug-view values (the part target's, rgba16f).
@group(0) @binding(11) var part_history: texture_2d<f32>;

struct FullScreen {
    @builtin(position) clip: vec4<f32>,
};

@vertex
fn vs_full(@builtin(vertex_index) i: u32) -> FullScreen {
    let uv = vec2<f32>(f32((i << 1u) & 2u), f32(i & 2u));
    var out: FullScreen;
    out.clip = vec4<f32>(uv * 2.0 - 1.0, 0.0, 1.0);
    return out;
}

struct TaaOut {
    @location(0) history: vec4<f32>,
    @location(1) part: vec4<f32>,
    @location(2) distance: vec4<f32>,
    @location(3) frames: vec4<f32>,
    @location(4) part_history: vec4<f32>,
};

// A render debug view's value (the part target) through time: without this
// each frame's jittered samples showed as they are, so the light, shadow and
// material views stair-stepped and crawled where the final picture (whose
// colour accumulates) is smooth. Last frame's value at `prev_uv` is held
// inside this frame's 3×3 range (`lo`, `hi`) and blended in with `alpha`;
// `ok`: history usable here (same surface, view unchanged).
fn debug_part(current: vec4<f32>, lo: vec4<f32>, hi: vec4<f32>, prev_uv: vec2<f32>, ok: bool, alpha: f32) -> vec4<f32> {
    if taa.b.z < 0.5 || !ok {
        return current;
    }
    let hist = textureSampleLevel(part_history, linear_sampler, prev_uv, 0.0);
    return mix(clamp(hist, lo, hi), current, alpha);
}

fn ycocg(c: vec3<f32>) -> vec3<f32> {
    return vec3<f32>(0.25 * c.r + 0.5 * c.g + 0.25 * c.b, 0.5 * c.r - 0.5 * c.b, -0.25 * c.r + 0.5 * c.g - 0.25 * c.b);
}

fn from_ycocg(c: vec3<f32>) -> vec3<f32> {
    return vec3<f32>(c.x + c.y - c.z, c.x + c.z, c.x - c.y - c.z);
}

fn luma(c: vec3<f32>) -> f32 {
    return dot(c, vec3<f32>(0.2126, 0.7152, 0.0722));
}

// Tone-mapped (Karis) space for blending: 1 / (1 + luma).
fn compress(c: vec3<f32>) -> vec3<f32> {
    return c / (1.0 + luma(c));
}

fn expand(c: vec3<f32>) -> vec3<f32> {
    return c / max(1.0 - luma(c), 1e-4);
}

// Last frame's output at `uv` with a Catmull-Rom filter (5 bilinear taps).
fn history_catmull(uv: vec2<f32>) -> vec4<f32> {
    let size = taa.size.zw;
    let pos = uv * size;
    let c1 = floor(pos - 0.5) + 0.5;
    let f = pos - c1;
    let w0 = f * (-0.5 + f * (1.0 - 0.5 * f));
    let w1 = 1.0 + f * f * (-2.5 + 1.5 * f);
    let w2 = f * (0.5 + f * (2.0 - 1.5 * f));
    let w3 = f * f * (-0.5 + 0.5 * f);
    let w12 = w1 + w2;
    let t0 = (c1 - 1.0) / size;
    let t3 = (c1 + 2.0) / size;
    let t12 = (c1 + w2 / w12) / size;
    var sum = vec4<f32>(0.0);
    sum += textureSampleLevel(history, linear_sampler, vec2<f32>(t12.x, t0.y), 0.0) * (w12.x * w0.y);
    sum += textureSampleLevel(history, linear_sampler, vec2<f32>(t0.x, t12.y), 0.0) * (w0.x * w12.y);
    sum += textureSampleLevel(history, linear_sampler, vec2<f32>(t12.x, t12.y), 0.0) * (w12.x * w12.y);
    sum += textureSampleLevel(history, linear_sampler, vec2<f32>(t3.x, t12.y), 0.0) * (w3.x * w12.y);
    sum += textureSampleLevel(history, linear_sampler, vec2<f32>(t12.x, t3.y), 0.0) * (w12.x * w3.y);
    let weight = w12.x * w0.y + w0.x * w12.y + w12.x * w12.y + w3.x * w12.y + w12.x * w3.y;
    return sum / max(weight, 1e-4);
}

@fragment
fn fs_taa(in: FullScreen) -> TaaOut {
    let rsize = taa.size.xy;
    let osize = taa.size.zw;
    let uv = in.clip.xy / osize;
    // The output pixel's centre in render pixels, in the unjittered image;
    // render pixel i's sample shows the unjittered point i + 0.5 - jitter.
    let q = uv * rsize;
    let jitter = taa.a.xy;
    let centre = vec2<i32>(floor(q + jitter));
    let last = vec2<i32>(rsize) - 1;
    var sum = vec3<f32>(0.0);
    var weights = 0.0;
    var best_w = 0.0;
    var m1 = vec3<f32>(0.0);
    var m2 = vec3<f32>(0.0);
    var lo = vec3<f32>(1e9);
    var hi = vec3<f32>(-1e9);
    var nearest_d = 0.0;
    var nearest_p = clamp(centre, vec2<i32>(0), last);
    // The style's part ID / character mask, resolved with the colour's
    // own filter (it is premultiplied by the mask, so it filters like a
    // colour), and the masked sample that counts most, for the distance.
    var part_sum = vec4<f32>(0.0);
    var part_lo = vec4<f32>(1e9);
    var part_hi = vec4<f32>(-1e9);
    var masked_w = 0.0;
    var masked_p = nearest_p;
    // Scale of the reconstruction filter: one output pixel, at least one
    // render pixel wide.
    let scale = max(rsize.x / osize.x, 1.0);
    for (var y = -1; y <= 1; y++) {
        for (var x = -1; x <= 1; x++) {
            let pi = clamp(centre + vec2<i32>(x, y), vec2<i32>(0), last);
            let c = max(textureLoad(hdr, pi, 0).rgb, vec3<f32>(0.0));
            let s = vec2<f32>(pi) + 0.5 - jitter;
            let d = (s - q) / scale;
            let w = exp(-2.29 * dot(d, d));
            sum += compress(c) * w;
            weights += w;
            best_w = max(best_w, w);
            let pv = textureLoad(part, pi, 0);
            part_sum += pv * w;
            part_lo = min(part_lo, pv);
            part_hi = max(part_hi, pv);
            if pv.a > 0.0 && w > masked_w {
                masked_w = w;
                masked_p = pi;
            }
            let yc = ycocg(compress(c));
            m1 += yc;
            m2 += yc * yc;
            lo = min(lo, yc);
            hi = max(hi, yc);
            // Nearest surface (reverse-Z: larger is nearer) for the motion.
            let dz = textureLoad(depth, pi, 0);
            if dz > nearest_d {
                nearest_d = dz;
                nearest_p = pi;
            }
        }
    }
    let current = sum / max(weights, 1e-5);
    // Glass over this pixel (alpha below 1, see render.rs): what shows is
    // mostly the pane's own reflection over a moving background, whose
    // motion vector is the background's: lean on the current frame.
    let glass = textureLoad(hdr, clamp(centre, vec2<i32>(0), last), 0).a < 0.98;
    let mean = m1 / 9.0;
    let sigma = sqrt(max(m2 / 9.0 - mean * mean, vec3<f32>(0.0)));
    let box_lo = max(lo, mean - sigma * 1.25);
    let box_hi = min(hi, mean + sigma * 1.25);
    let z = select(1e4, taa.a.w / max(nearest_d, 1e-9), nearest_d > 0.0);

    let mv = textureLoad(motion, nearest_p, 0).xy;
    let prev_uv = uv - mv;
    var result = current;
    var alpha = 1.0;
    var frames = 1.0;
    // The debug view's history: usable where the colour's is.
    var part_ok = false;
    if taa.a.z > 0.5 && all(prev_uv >= vec2<f32>(0.0)) && all(prev_uv <= vec2<f32>(1.0)) {
        let hist = history_catmull(prev_uv);
        // Disocclusion: the depth this pixel had last frame (nearest texel)
        // against its depth now.
        let hz = textureLoad(history, clamp(vec2<i32>(prev_uv * osize), vec2<i32>(0), vec2<i32>(osize) - 1), 0).a;
        let same = hz > 0.0 && abs(hz - z) < 0.08 * z + 0.04;
        // Still-frame supersampling: a pixel that does not move (motion
        // under 1/50 pixel) keeps accumulating the jittered samples, up to
        // 128 frames, with a neighbourhood box that widens with its history
        // (variance clipping only), so a static room converges to a
        // many-times supersampled picture at the output size. A history
        // outside even the wide box (a lamp switched, the sun moved) starts
        // over at once.
        let prev_frames = textureLoad(history_len, clamp(vec2<i32>(prev_uv * osize), vec2<i32>(0), vec2<i32>(osize) - 1), 0).r;
        let still = length(mv * osize) < 0.02 && !glass;
        if same && still && prev_frames >= 4.0 {
            let hist_c = ycocg(compress(max(hist.rgb, vec3<f32>(0.0))));
            let gamma = mix(1.25, 3.0, clamp((prev_frames - 4.0) / 60.0, 0.0, 1.0));
            let wide_lo = mean - sigma * gamma - vec3<f32>(0.004);
            let wide_hi = mean + sigma * gamma + vec3<f32>(0.004);
            if all(hist_c >= wide_lo) && all(hist_c <= wide_hi) {
                // A weighted running mean: each frame counts by how close
                // its nearest jittered sample lies to this output pixel's
                // centre (`frames` holds the weight so far, up to 128), so
                // the upscaled result converges to the properly filtered
                // supersampled picture instead of drifting with the jitter
                // pattern.
                let w = max(best_w, 0.05);
                frames = min(prev_frames + w, 128.0);
                let a_still = w / frames;
                var out_s: TaaOut;
                out_s.history = vec4<f32>(expand(mix(from_ycocg(hist_c), current, a_still)), z);
                out_s.frames = vec4<f32>(frames, 0.0, 0.0, 1.0);
                out_s.part = debug_part(part_sum / max(weights, 1e-5), part_lo, part_hi, prev_uv, taa.b.w > 0.5, max(a_still, 1.0 / 32.0));
                out_s.part_history = out_s.part;
                out_s.distance = textureLoad(distance, masked_p, 0);
                return out_s;
            }
        }
        if same {
            frames = min(prev_frames + 1.0, 8.0);
            let held = from_ycocg(clamp(ycocg(compress(max(hist.rgb, vec3<f32>(0.0)))), box_lo, box_hi));
            // Upscaling: a sample right on this pixel counts more than one
            // a render pixel away.
            alpha = clamp(taa.b.y * best_w, 0.02, 1.0);
            // Fast motion: rely more on the current frame.
            let speed = length(mv * osize);
            alpha = mix(alpha, 0.5, clamp(speed / 40.0, 0.0, 1.0));
            if glass {
                // (Moderately: the crowd and traffic behind the panes stay a
                // little calmer, without trails.)
                alpha = max(alpha, 0.3);
            }
            result = mix(held, current, alpha);
            part_ok = taa.b.w > 0.5;
        }
    }
    var out: TaaOut;
    out.history = vec4<f32>(expand(result), z);
    out.frames = vec4<f32>(frames, 0.0, 0.0, 1.0);
    // Part ID and mask: this frame's samples through the colour's filter,
    // so the mask's edge is where the resolved picture's edge is (the
    // nearest sample alone is a render pixel wide and steps with the
    // jitter; the style's outlines and halos stepped with it). Distance:
    // the character sample that counts most here (never an average of a
    // character and "nothing"), else the nearest sample.
    out.part = debug_part(part_sum / max(weights, 1e-5), part_lo, part_hi, prev_uv, part_ok, alpha);
    out.part_history = out.part;
    out.distance = textureLoad(distance, masked_p, 0);
    return out;
}

// ---- sharpening --------------------------------------------------------

@group(0) @binding(8) var<uniform> sharpen_params: Taa;
@group(0) @binding(9) var resolved: texture_2d<f32>;

@fragment
fn fs_sharpen(in: FullScreen) -> @location(0) vec4<f32> {
    let p = vec2<i32>(in.clip.xy);
    let last = vec2<i32>(sharpen_params.size.zw) - 1;
    let c = textureLoad(resolved, p, 0);
    let amount = sharpen_params.b.x;
    if amount <= 0.0 {
        return vec4<f32>(c.rgb, 1.0);
    }
    let n = textureLoad(resolved, clamp(p - vec2<i32>(0, 1), vec2<i32>(0), last), 0).rgb;
    let s = textureLoad(resolved, clamp(p + vec2<i32>(0, 1), vec2<i32>(0), last), 0).rgb;
    let w = textureLoad(resolved, clamp(p - vec2<i32>(1, 0), vec2<i32>(0), last), 0).rgb;
    let e = textureLoad(resolved, clamp(p + vec2<i32>(1, 0), vec2<i32>(0), last), 0).rgb;
    // In the tone-mapped space; limited to the neighbours' range (no halos).
    let cc = compress(c.rgb);
    let lo = min(min(compress(n), compress(s)), min(min(compress(w), compress(e)), cc));
    let hi = max(max(compress(n), compress(s)), max(max(compress(w), compress(e)), cc));
    let edge = cc * 4.0 - compress(n) - compress(s) - compress(w) - compress(e);
    let sharp = clamp(cc + edge * (0.25 * amount), lo, hi);
    return vec4<f32>(expand(sharp), 1.0);
}
