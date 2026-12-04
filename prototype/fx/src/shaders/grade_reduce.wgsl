// Second half of the metering (see grade_meter.wgsl for the layout of the
// 4 x 1 texture this writes): statistics of the 64 x 64 picture, followed
// over time, and what the composite needs from them.

struct ReduceParams {
    // x: share of the new measurement taken this frame (1 = at once),
    // y: luminance the average is brought to, z / w: lowest / highest
    // automatic exposure in stops.
    a: vec4<f32>,
    // x: value the bright end is brought down to (the tone curve shows it
    // just under white), y: highlight protection 0..1,
    // z: shadow lift 0..1, w: value the tone curve shows as just not black.
    b: vec4<f32>,
    // xyz: manual white balance (LMS gains), w: strength of the automatic
    // white balance (0 = off).
    c: vec4<f32>,
    // x: manual exposure (2^EV), y: automatic exposure on (0 / 1),
    // z: dead band of the exposure statistics in stops (no change while the
    // measurement stays this close to what is held), w: the same for the
    // light's colour (log2 per channel).
    d: vec4<f32>,
    // The eye ("人眼適應", w = 1): x / y share of the exposure statistics
    // taken this frame when the scene got brighter / darker (fast / slow),
    // z how much less of the light's colour is taken out in dim light.
    e: vec4<f32>,
    // Local exposure (composite bit 5): x / y the compression above / below
    // the global level, z 1 when it runs. The highlight and shadow curves
    // are made for the ends as the local exposure leaves them.
    f: vec4<f32>,
}

// An end of the histogram (log2, exposed) as the local exposure moves it
// (the same as composite.wgsl `local_exposure` does to a large area there).
fn local_end(l: f32) -> f32 {
    if reduce.f.z < 0.5 {
        return l;
    }
    let b = l - log2(reduce.a.y);
    let scale = select(reduce.f.y, reduce.f.x, b > 0.0);
    return l + clamp((scale - 1.0) * b, -4.0, 4.0);
}

@group(0) @binding(0) var meter: texture_2d<f32>;
@group(0) @binding(1) var previous: texture_2d<f32>;
@group(0) @binding(2) var<uniform> reduce: ReduceParams;

const METER_SIZE: i32 = 64;
const BINS: i32 = 128;
const LOG_MIN: f32 = -14.0;
const LOG_MAX: f32 = 8.0;

struct Measured {
    illuminant_log: vec3<f32>,
    log_average: f32,
    log_high: f32,
    log_low: f32,
    coverage: f32,
}

fn bin_log(bin: f32) -> f32 {
    return LOG_MIN + bin * (LOG_MAX - LOG_MIN) / f32(BINS);
}

// `offset` 0: the whole frame (left picture); METER_SIZE: only what is
// inside the region (right picture).
fn measure(offset: i32) -> Measured {
    var bins: array<f32, 128>;
    for (var i = 0; i < BINS; i++) {
        bins[i] = 0.0;
    }
    var sum_log = 0.0;
    var sum_weight = 0.0;
    var cover = 0.0;
    for (var y = 0; y < METER_SIZE; y++) {
        for (var x = 0; x < METER_SIZE; x++) {
            let t = textureLoad(meter, vec2<i32>(x + offset, y), 0);
            let l = log2(clamp(luminance(t.rgb), 6.2e-5, 250.0));
            // Centre-weighted: the corners count about an eighth.
            let d = (vec2<f32>(f32(x), f32(y)) + 0.5) / f32(METER_SIZE) - 0.5;
            let w = t.a * exp(-4.0 * dot(d, d));
            sum_log += w * l;
            sum_weight += w;
            cover += t.a;
            let bin = clamp(i32((l - LOG_MIN) / (LOG_MAX - LOG_MIN) * f32(BINS)), 0, BINS - 1);
            bins[bin] += t.a;
        }
    }
    var m: Measured;
    m.coverage = cover / f32(METER_SIZE * METER_SIZE);
    m.log_average = sum_log / max(sum_weight, 1e-4);
    // The dark end (1 %) and the bright end (99.5 %) of the histogram.
    let want_low = cover * 0.01;
    let want_high = cover * 0.995;
    var low = m.log_average;
    var high = m.log_average;
    var seen = 0.0;
    var have_low = false;
    var have_high = false;
    for (var i = 0; i < BINS; i++) {
        let n = bins[i];
        let next = seen + n;
        if !have_low && n > 0.0 && next >= want_low {
            low = bin_log(f32(i) + clamp((want_low - seen) / n, 0.0, 1.0));
            have_low = true;
        }
        if !have_high && n > 0.0 && next >= want_high {
            high = bin_log(f32(i) + clamp((want_high - seen) / n, 0.0, 1.0));
            have_high = true;
        }
        seen = next;
    }
    m.log_low = low;
    m.log_high = high;

    // The colour of the light: the average colour (per unit of luminance) of
    // the mid-bright pixels, then twice more among only those that are close
    // to grey once that colour is taken out (a wall, not a neon sign).
    let average = exp2(m.log_average);
    var e = vec3<f32>(1.0);
    var trust = 0.0;
    for (var pass_index = 0; pass_index < 3; pass_index++) {
        var sum = vec3<f32>(0.0);
        var sum_w = 0.0;
        for (var y = 0; y < METER_SIZE; y++) {
            for (var x = 0; x < METER_SIZE; x++) {
                let t = textureLoad(meter, vec2<i32>(x + offset, y), 0);
                let lum = luminance(t.rgb);
                let rel = lum / max(average, 1e-6);
                var w = t.a * smoothstep(0.2, 0.5, rel) * (1.0 - smoothstep(3.0, 6.0, rel));
                if pass_index > 0 {
                    let n = t.rgb / e;
                    let hi = max3(n);
                    let lo = min(n.r, min(n.g, n.b));
                    w *= 1.0 - smoothstep(0.2, 0.45, (hi - lo) / max(hi, 1e-6));
                }
                sum += t.rgb * (w / max(lum, 1e-6));
                sum_w += w;
            }
        }
        if sum_w > 4.0 {
            e = max(sum / sum_w, vec3<f32>(1e-4));
            // Only colours a light can have: no further from white than a
            // candle or a deep blue sky.
            e = vec3<f32>(clamp(e.r / e.g, 0.4, 2.5), 1.0, clamp(e.b / e.g, 0.2, 2.5));
            e = e / luminance(e);
        }
        trust = smoothstep(8.0, 80.0, sum_w);
    }
    m.illuminant_log = log2(e) * trust;
    return m;
}

// The part of a difference that is outside the dead band.
fn follow(d: f32, band: f32) -> f32 {
    return sign(d) * max(abs(d) - band, 0.0);
}

fn follow3(d: vec3<f32>, band: f32) -> vec3<f32> {
    return vec3<f32>(follow(d.x, band), follow(d.y, band), follow(d.z, band));
}

@fragment
fn fs_reduce(in: VertexOutput) -> @location(0) vec4<f32> {
    // With the room in the picture: only what is inside the region (what
    // moves behind the windows, a crowd, a bus, must not move the
    // exposure). With little or nothing of it in the picture (the camera
    // out on the street), the whole frame: a street view is exposed for
    // the street, and its light is daylight (no colour to take out).
    // `room` (0..1, how much this is a picture of the room) follows the
    // share of in-region pixels over time, so flying out through a window
    // has no step in it.
    var m = measure(METER_SIZE);
    let before_room = textureLoad(previous, vec2<i32>(0, 0), 0).a;
    let room_now = smoothstep(0.05, 0.2, m.coverage);
    var room = room_now;
    if before_room > 0.5 {
        room = clamp(before_room - 1.0 + (room_now - (before_room - 1.0)) * clamp(reduce.a.x, 0.0, 1.0), 0.0, 1.0);
    }
    if room < 0.999 {
        let whole = measure(0);
        m.log_average = mix(whole.log_average, m.log_average, room);
        m.log_high = mix(whole.log_high, m.log_high, room);
        m.log_low = mix(whole.log_low, m.log_low, room);
        m.coverage = mix(whole.coverage, m.coverage, room);
        m.illuminant_log = m.illuminant_log * room;
    }
    let before0 = textureLoad(previous, vec2<i32>(0, 0), 0);
    let before1 = textureLoad(previous, vec2<i32>(1, 0), 0);
    // Nothing measured before: take the measurement as it is. Else follow
    // it slowly, and only as far as it leaves the dead band around what is
    // held: a static room gives a constant exposure and colour, whatever
    // flickers in it (a monitor, noise in the bounced light).
    let fresh = before0.a < 0.5;
    let take = select(clamp(reduce.a.x, 0.0, 1.0), 1.0, fresh);
    let band = select(reduce.d.zw, vec2<f32>(0.0), fresh);
    let illuminant_log = clamp(before0.rgb + follow3(m.illuminant_log - before0.rgb, band.y) * take, vec3<f32>(-4.0), vec3<f32>(4.0));
    let measured = vec4<f32>(m.log_average, m.log_high, m.log_low, m.coverage);
    var delta = measured - before1;
    // A scene getting brighter is followed at the full rate (or it would
    // clip), one getting darker at half.
    delta = vec4<f32>(follow(delta.x, band.x), follow(delta.y, 2.0 * band.x), follow(delta.z, 2.0 * band.x), delta.w);
    var rate = vec4<f32>(select(0.5, 1.0, delta.x > 0.0), select(0.5, 1.0, delta.y > 0.0), 1.0, 1.0) * take;
    if reduce.e.w > 0.5 && !fresh {
        // The eye: light adaptation in about half a second, dark
        // adaptation over seconds.
        let up = clamp(reduce.e.x, 0.0, 1.0);
        let down = clamp(reduce.e.y, 0.0, 1.0);
        rate = vec4<f32>(select(down, up, delta.x > 0.0), select(down, up, delta.y > 0.0), select(down, up, delta.z > 0.0), take);
    }
    let stats = clamp(
        before1 + delta * select(rate, vec4<f32>(1.0), fresh),
        vec4<f32>(LOG_MIN, LOG_MIN, LOG_MIN, 0.0),
        vec4<f32>(LOG_MAX, LOG_MAX, LOG_MAX, 1.0),
    );
    let column = i32(in.position.x);
    if column == 0 {
        // Alpha: 1 = valid, plus `room`.
        return vec4<f32>(illuminant_log, 1.0 + room);
    }
    if column == 1 {
        return stats;
    }
    // With almost no scene in the picture (characters on a plain
    // background) there is nothing to meter: leave it alone.
    let sure = smoothstep(0.02, 0.15, stats.a);

    let auto_ev = clamp(log2(reduce.a.y) - stats.r, reduce.a.z, reduce.a.w) * sure * reduce.d.y;
    let scale = reduce.d.x * exp2(auto_ev);
    if column == 2 {
        let e = exp2(illuminant_log);
        let cone = e * RGB_TO_LMS;
        let white = vec3<f32>(1.0) * RGB_TO_LMS;
        // Partial, like the eye (`auto_wb_strength`, about 0.7), and less
        // of it in dim light: warm lamps in a dim room still read warm.
        let dim = 1.0 - reduce.e.z * smoothstep(2.0, 6.0, log2(reduce.a.y) - stats.r);
        var gains = pow(white / max(cone, vec3<f32>(1e-4)), vec3<f32>(reduce.c.w * sure * dim)) * reduce.c.xyz;
        // A surface with the colour of the light keeps its luminance.
        let adapted = (cone * gains) * LMS_TO_RGB;
        gains = gains / max(luminance(adapted), 1e-3);
        return vec4<f32>(gains, scale);
    }
    // Highlights: the bright end is brought down to what the tone curve
    // shows just under white, everything under the knee stays. Above the knee
    // the curve is a logarithm (every stop keeps the same share of what is
    // left, so a window keeps its detail), starting with slope 1:
    //   x' = knee + headroom * ln(1 + k (x - knee)) / ln(1 + k (high - knee))
    let high = exp2(local_end(stats.g + log2(scale)));
    let knee = 0.45 * reduce.b.x;
    // Protection 0..1 moves the target from where the bright end is now
    // down to the limit.
    let headroom = mix(high, reduce.b.x, clamp(reduce.b.y * sure, 0.0, 1.0)) - knee;
    let span = high - knee;
    var k = 0.0;
    var norm = 0.0;
    if span > headroom * 1.001 && headroom > 0.0 {
        // k from slope 1 at the knee: k room = ln(1 + k span).
        k = 2.0 * (span - headroom) / (span * span);
        for (var i = 0; i < 24; i++) {
            k = log(1.0 + k * span) / headroom;
        }
        norm = headroom / log(1.0 + k * span);
    }
    // Shadows: the dark end is brought up to where the tone curve still
    // shows something, with a gamma below mid-grey that fades to none at
    // mid-grey: t' = t ^ (1 - lift (1 - t)), t = luminance / mid-grey.
    // Black stays black (no veil), mid-grey and above stay.
    let low = exp2(local_end(stats.b + log2(scale)));
    var lift = 0.0;
    if low < reduce.b.w {
        let gamma = log(reduce.b.w / SHADOW_PIVOT) / log(low / SHADOW_PIVOT);
        lift = clamp(1.0 - gamma, 0.0, 0.6) * reduce.b.z * sure;
    }
    if column == 3 {
        return vec4<f32>(knee, k, norm, lift);
    }
    // For the readout.
    return vec4<f32>(auto_ev, room, low, sure);
}
