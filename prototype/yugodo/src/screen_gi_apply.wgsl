// Screen-space ambient occlusion and bounced light in the scene pass (see
// screen_gi.rs). Appended to shader.wgsl. The result was made from the
// previous frame; a surface point finds itself there through that frame's
// camera (`screen_gi.view_proj`), and the 2x2 half-resolution texels
// around it count only where their depth matches (no halos at edges).

struct ScreenGi {
    // The camera of the frame the result belongs to.
    view_proj: mat4x4<f32>,
    view: mat4x4<f32>,
    // full width, full height, half width, half height
    size: vec4<f32>,
    // x: occlusion strength (0 = off), y: bounced light (0 = off),
    // z: share of bounced light characters get, w: result usable (1/0).
    params: vec4<f32>,
    // Screen-space reflections (reflection_apply.wgsl): x strength (0 off),
    // y farthest ray (m), z last mip of `ssr_color`.
    ssr: vec4<f32>,
    // Ray-traced result (rt_gi.rs): x 1 when the light is the whole
    // diffuse light (sky through the windows included) instead of a bounce
    // on top of the open-sky ambient, y its strength. z 1 when the baked
    // irradiance volume (render/gi_volume.rs) is that light instead, w its
    // strength.
    rt: vec4<f32>,
};

@group(3) @binding(0) var screen_gi_light: texture_2d<f32>;
@group(3) @binding(1) var screen_gi_depth: texture_2d<f32>;
@group(3) @binding(2) var<uniform> screen_gi: ScreenGi;
// The baked irradiance volume of the feature props (render/gi_volume.rs):
// a header (the grid count; per grid origin + spacing, dims + first probe,
// first z slice), the probes' L2 SH and probe_info (offset, valid) in a 3D
// texture of eight y slabs, their octahedral visibility in a 2D atlas.
@group(3) @binding(5) var<storage, read> gi_volume: array<vec4<u32>>;
@group(3) @binding(6) var gi_volume_sh: texture_3d<f32>;
@group(3) @binding(7) var gi_volume_vis: texture_2d<f32>;
@group(3) @binding(8) var gi_volume_sampler: sampler;
// The baked AO fields (bake::ao_field, screen_gi.rs `ao_field_words`): the
// still room's at word 0, each moving prop's own (in its own space) after
// it; per field a 16-word header (origin, cell, brick dims, on, where its
// values and its brick index start), a slot per 4x4x4 brick, two words per
// cell of six visibility bytes (+x, -x, +y, -y, +z, -z; 0 none).
@group(3) @binding(22) var<storage, read> ao_bake: array<u32>;

// The traced occlusion at full resolution (screen_gi.wgsl "full-resolution
// traced occlusion"): r accumulated visibility, g linear depth, b what is
// shown (with the characters' capsules); made from last frame's
// camera like the rest of group 3. A 1x1 stand-in when not traced.
@group(3) @binding(24) var ao_full: texture_2d<f32>;

// Full-resolution traced visibility at world `p` (2x2 around where it
// lands, only texels at about its depth); -1 where none fits.
fn screen_gi_ao_full(p: vec3<f32>) -> f32 {
    let size = vec2<i32>(textureDimensions(ao_full));
    if size.x < 2 {
        return -1.0;
    }
    let clip = screen_gi.view_proj * vec4<f32>(p, 1.0);
    if clip.w <= 1e-4 {
        return -1.0;
    }
    let ndc = clip.xy / clip.w;
    let uv = vec2<f32>(ndc.x * 0.5 + 0.5, 0.5 - ndc.y * 0.5);
    if any(uv < vec2<f32>(0.0)) || any(uv > vec2<f32>(1.0)) {
        return -1.0;
    }
    let z = -(screen_gi.view * vec4<f32>(p, 1.0)).z;
    let px = uv * vec2<f32>(size) - 0.5;
    let base = floor(px);
    let f = px - base;
    var sum = 0.0;
    var weights = 0.0;
    for (var k = 0; k < 4; k++) {
        let off = vec2<i32>(k & 1, k >> 1u);
        let q = clamp(vec2<i32>(base) + off, vec2<i32>(0), size - 1);
        let t = textureLoad(ao_full, q, 0);
        let bw = select(1.0 - f.x, f.x, off.x == 1) * select(1.0 - f.y, f.y, off.y == 1);
        if t.g > 0.0 && abs(t.g - z) < 0.02 * z + 0.02 {
            sum += t.b * (bw + 1e-3);
            weights += bw + 1e-3;
        }
    }
    return select(-1.0, sum / max(weights, 1e-6), weights > 1e-3);
}

struct AoMovers {
    // x: moving props with a field (their headers follow the room's).
    count: vec4<u32>,
    // World to each one's own space, this frame.
    to_local: array<mat4x4<f32>, 8>,
};
@group(3) @binding(23) var<uniform> ao_movers: AoMovers;

// One cell's value in the field whose header is at `h`, for facing
// direction `axis`: x 0 none, else 1..255; y where that surface lies along
// the direction from the cell centre, in cells.
fn ao_field_cell(h: u32, c: vec3<i32>, axis: u32) -> vec2<f32> {
    if any(c < vec3<i32>(0)) {
        return vec2<f32>(0.0);
    }
    let dims = vec3<i32>(i32(ao_bake[h + 4u]), i32(ao_bake[h + 5u]), i32(ao_bake[h + 6u]));
    let b = c >> vec3<u32>(2u);
    if any(b >= dims) {
        return vec2<f32>(0.0);
    }
    let slot = ao_bake[ao_bake[h + 9u] + u32((b.z * dims.y + b.y) * dims.x + b.x)];
    if slot == 0xffffffffu {
        return vec2<f32>(0.0);
    }
    let l = c & vec3<i32>(3);
    let local = u32((l.z * 4 + l.y) * 4 + l.x);
    let at = ao_bake[h + 8u] + (slot * 64u + local) * 3u;
    let value = (ao_bake[at + axis / 4u] >> ((axis % 4u) * 8u)) & 255u;
    // Offsets: bytes 6..11 of the cell (axis + 6).
    let o = axis + 6u;
    let byte = (ao_bake[at + o / 4u] >> ((o % 4u) * 8u)) & 255u;
    let offset = f32(i32(byte << 24u) >> 24u) / 127.0 * 1.75;
    return vec2<f32>(f32(value), offset);
}

// Baked visibility at `p` facing `n` from the field at `h` (in its space);
// -1 where it has nothing. Per facing direction weighted by the normal's
// component squared, trilinear over the cells holding a value
// (bake::ao_field `lookup`).
fn ao_field_at(h: u32, p: vec3<f32>, n: vec3<f32>) -> f32 {
    if ao_bake[h + 7u] == 0u {
        return -1.0;
    }
    let origin = vec3<f32>(bitcast<f32>(ao_bake[h]), bitcast<f32>(ao_bake[h + 1u]), bitcast<f32>(ao_bake[h + 2u]));
    let cell = bitcast<f32>(ao_bake[h + 3u]);
    let g = (p - origin) / cell - 0.5;
    // Outside the field's bricks: nothing (skips the 8 x 6 loads).
    let extent = vec3<f32>(f32(ao_bake[h + 4u]), f32(ao_bake[h + 5u]), f32(ao_bake[h + 6u])) * 4.0;
    if any(g < vec3<f32>(-1.0)) || any(g > extent) {
        return -1.0;
    }
    let base = floor(g);
    let f = g - base;
    let bi = vec3<i32>(base);
    var sum = 0.0;
    var total = 0.0;
    for (var axis = 0u; axis < 6u; axis++) {
        var dir = vec3<f32>(0.0);
        dir[axis / 2u] = select(1.0, -1.0, (axis & 1u) == 1u);
        var w = max(dot(n, dir), 0.0);
        w = w * w;
        if w < 1e-3 {
            continue;
        }
        var v = 0.0;
        var vw = 0.0;
        for (var k = 0u; k < 8u; k++) {
            let o = vec3<u32>(k & 1u, (k >> 1u) & 1u, (k >> 2u) & 1u);
            var tw = select(1.0 - f.x, f.x, o.x == 1u) * select(1.0 - f.y, f.y, o.y == 1u) * select(1.0 - f.z, f.z, o.z == 1u);
            let c = bi + vec3<i32>(o);
            let raw = ao_field_cell(h, c, axis);
            // Only cells whose surface is the shaded one (along the
            // direction): full within half a cell, none past one and a half
            // (tighter, a quarter and one, measured worse).
            let here = dot(g - (vec3<f32>(c)), dir);
            tw *= max(1.0 - max(abs(here - raw.y) - 0.5, 0.0), 0.0);
            if raw.x > 0.5 && tw > 0.0 {
                v += (raw.x - 1.0) / 254.0 * tw;
                vw += tw;
            }
        }
        // Trusted only where enough of the eight cells hold this surface:
        // among leaves, a chair's frame, a pot's rim several surfaces share
        // a cell, and the one or two cells left over belong to another
        // (dark blotches); there the real-time term alone.
        if vw > 0.3 {
            sum += w * v / vw;
            total += w;
        }
    }
    return select(-1.0, sum / max(total, 1e-6), total > 0.05);
}

// Baked visibility at world `p` facing `n`: the still room's field times
// each moving prop's own field where it is now (different occluders
// multiply; prototype/research/ao-principles.md); -1 where none has a value
// (characters, outside).
fn ao_baked_at(p: vec3<f32>, n: vec3<f32>) -> f32 {
    var v = ao_field_at(0u, p, n);
    let movers = min(min(ao_bake[10u], ao_movers.count.x), 8u);
    for (var i = 0u; i < movers; i++) {
        let m = ao_movers.to_local[i];
        let local_n = normalize((m * vec4<f32>(n, 0.0)).xyz);
        let own = ao_field_at(ao_bake[11u] + i * 16u, (m * vec4<f32>(p, 1.0)).xyz, local_n);
        if own >= 0.0 {
            v = select(own, v * own, v >= 0.0);
        }
    }
    return v;
}

// The world position `screen_gi_at` was last asked for (the baked AO is
// looked up there, with `gi_normal`).
var<private> screen_gi_world: vec3<f32> = vec3<f32>(0.0);

// Share of the screen-space occlusion characters take ("a little": the
// contact under the chin and hair, not the dirt of full strength).
const CHARACTER_AO: f32 = 0.35;
// Share of their own per-vertex occlusion characters take.
const CHARACTER_VERTEX_AO: f32 = 1.0;
// The character's own occlusion at this pixel (the vertices' `ao`,
// interpolated), set by the mesh shaders before `screen_gi_at` (1: none).
var<private> screen_gi_vertex_ao: f32 = 1.0;

// The last `screen_gi_at` found a result (not the open, unlit default).
var<private> screen_gi_found: bool = false;

// Surface normal the baked volume is looked up with: set it before
// `screen_gi_at` (up when nobody did).
var<private> gi_normal: vec3<f32> = vec3<f32>(0.0, 1.0, 0.0);

// The baked volume is this frame's diffuse indirect light.
fn gi_volume_on() -> bool {
    return screen_gi.rt.z > 0.5;
}

// Irradiance / pi (display units) at `p` facing `n` from grid `g`; w = 1
// when some probe counts, 0 when none does (no light). The probe weights
// follow DDGI: trilinear, a wrap-around backface term, a soft Chebyshev
// test against the probe's octahedral visibility map (less light through
// walls; soft because the 8 x 8 maps are coarse: a hard test drew probe-
// spaced crosses on thin surfaces). The SH is then fetched once, hardware trilinear, at
// the position whose trilinear weights have the same per-axis sums (exact
// when the weights split by axis: a wall, floor or room corner along the
// grid). Mirrored on the CPU by gi_volume.rs `lookup`.
fn gi_volume_grid(g: u32, p: vec3<f32>, n: vec3<f32>) -> vec4<f32> {
    let h = gi_grid_header(g);
    let a = bitcast<vec4<f32>>(gi_volume[h]);
    let b = gi_volume[h + 1u];
    let z0 = i32(gi_volume[h + 2u].x);
    let origin = a.xyz;
    let spacing = max(a.w, 1e-3);
    let dims = vec3<i32>(b.xyz);
    let last = max(dims - 1, vec3<i32>(0));
    let slab = i32(textureDimensions(gi_volume_sh).y) / 8;
    // DDGI's surface bias: along the normal and towards the camera (a
    // grazing wall seen from the room looks up the probes on the room's side).
    let to_eye = gi_eye.xyz - p;
    let v = select(n, to_eye / max(length(to_eye), 1e-4), gi_eye.w > 0.5 && dot(to_eye, to_eye) > 1e-8);
    // gi_volume.rs `Tuning::default` (measured: tests/gi_volume_quality.rs).
    let biased = p + (n * 0.5 + v * 0.5) * (0.5 * spacing);
    let g_pos = clamp((biased - origin) / spacing, vec3<f32>(0.0), vec3<f32>(last));
    let base = clamp(vec3<i32>(floor(g_pos)), vec3<i32>(0), max(last - 1, vec3<i32>(0)));
    let f = clamp(g_pos - vec3<f32>(base), vec3<f32>(0.0), vec3<f32>(1.0));
    var total = 0.0;
    // Weight of the corners on the +1 side of each axis.
    var axis = vec3<f32>(0.0);
    // The best weight of a probe before the trilinear factor.
    var seen = 0.0;
    for (var corner = 0; corner < 8; corner++) {
        let o = vec3<i32>(corner & 1, (corner >> 1u) & 1, (corner >> 2u) & 1);
        let c = min(base + o, last);
        // Meta slab: offset (spacings) and 1 where the probe is not inside geometry.
        let probe_info = textureLoad(gi_volume_sh, vec3<i32>(c.x, 7 * slab + c.y, z0 + c.z), 0);
        if probe_info.w < 0.5 {
            continue;
        }
        let tri = mix(1.0 - f, f, vec3<f32>(o));
        let trilinear = tri.x * tri.y * tri.z;
        if gi_smooth {
            // Characters: plain trilinear over the valid probes.
            seen = 1.0;
            total += trilinear;
            axis += vec3<f32>(o) * trilinear;
            continue;
        }
        let probe = origin + (vec3<f32>(c) + probe_info.xyz) * spacing;
        let towards = probe - p;
        let towards_len = length(towards);
        var w = 1.0;
        if towards_len > 1e-4 {
            let back = (dot(towards / towards_len, n) + 1.0) * 0.5;
            w = back * back + 0.2;
        }
        let away = biased - probe;
        let dist = length(away);
        if dist > 1e-4 {
            let m = gi_volume_depth(b.w + u32((c.z * dims.y + c.y) * dims.x + c.x), away / dist);
            if dist > m.x {
                let variance = max(abs(m.y - m.x * m.x), 0.1 * spacing * spacing);
                let over = dist - m.x;
                let cheb = variance / (variance + over * over);
                w *= max(cheb, 0.0);
            }
        }
        w = max(w, 1e-6);
        seen = max(seen, w);
        w *= trilinear;
        if w > 1e-7 {
            total += w;
            axis += vec3<f32>(o) * w;
        }
    }
    if total <= 0.0 {
        // No valid probe around: no light.
        return vec4<f32>(0.0);
    }
    let u = select(axis / total, vec3<f32>(0.0), last == vec3<i32>(0));
    let size = vec3<f32>(textureDimensions(gi_volume_sh));
    let at = (vec3<f32>(base) + u + 0.5) / size;
    let dy = f32(slab) / size.y;
    let zs = f32(z0) / size.z;
    let s0 = gi_volume_sh_at(vec3<f32>(at.x, at.y, at.z + zs));
    let s1 = gi_volume_sh_at(vec3<f32>(at.x, at.y + dy, at.z + zs));
    let s2 = gi_volume_sh_at(vec3<f32>(at.x, at.y + 2.0 * dy, at.z + zs));
    let s3 = gi_volume_sh_at(vec3<f32>(at.x, at.y + 3.0 * dy, at.z + zs));
    let s4 = gi_volume_sh_at(vec3<f32>(at.x, at.y + 4.0 * dy, at.z + zs));
    let s5 = gi_volume_sh_at(vec3<f32>(at.x, at.y + 5.0 * dy, at.z + zs));
    let s6 = gi_volume_sh_at(vec3<f32>(at.x, at.y + 6.0 * dy, at.z + zs));
    // 27 values c0.rgb ... c8.rgb, four a slab.
    let c0 = s0.xyz;
    let c1 = vec3<f32>(s0.w, s1.xy);
    let c2 = vec3<f32>(s1.zw, s2.x);
    let c3 = s2.yzw;
    let c4 = s3.xyz;
    let c5 = vec3<f32>(s3.w, s4.xy);
    let c6 = vec3<f32>(s4.zw, s5.x);
    let c7 = s5.yzw;
    let c8 = s6.xyz;
    let w_luma = vec3<f32>(0.2126, 0.7152, 0.0722);
    gi_grid_l1 = vec3<f32>(dot(c3, w_luma), dot(c1, w_luma), dot(c2, w_luma)) * 0.488603;
    gi_grid_l0 = dot(c0, w_luma) * 0.282095;
    let e = c0 * 0.282095
        + (c1 * n.y + c2 * n.z + c3 * n.x) * 0.488603
        + (c4 * (n.x * n.y) + c5 * (n.y * n.z) + c7 * (n.x * n.z)) * 1.092548
        + c6 * (0.315392 * (3.0 * n.z * n.z - 1.0))
        + c8 * (0.546274 * (n.x * n.x - n.y * n.y));
    // No probe sees the point (it is inside geometry: a wall's face inside
    // a ceiling slab, shown only by a cut-away camera): no light reaches it.
    // Fading by the best probe's weight, not a hard switch to a plain blend,
    // keeps it continuous (no probe-spaced zig-zag).
    return vec4<f32>(max(e, vec3<f32>(0.0)) * clamp(seen / 0.01, 0.0, 1.0), 1.0);
}

// (Declared after gi_volume_grid, inside the part deferred.rs copies.) The last volume
// lookup's SH linear band as a luminance vector (world axes: where the
// light comes from; its length the directional part) and its constant
// term: MToon characters split light / shade along it. Per grid, then
// blended over the grids.
var<private> gi_last_l1: vec3<f32> = vec3<f32>(0.0);
var<private> gi_last_l0: f32 = 0.0;
var<private> gi_grid_l1: vec3<f32> = vec3<f32>(0.0);
var<private> gi_grid_l0: f32 = 0.0;

// (Inside the part deferred.rs copies.) Look the baked volume up without the per-probe visibility and backface
// weights (plain trilinear over the valid probes). Characters set it: they
// are small next to the probe spacing, and those weights change from pixel
// to pixel over a face as each probe passes behind the head or a cheek,
// which drew blocks of light and shade there (and turned the MToon
// environment's light direction with them).
var<private> gi_smooth: bool = false;

fn gi_volume_sh_at(uvw: vec3<f32>) -> vec4<f32> {
    return textureSampleLevel(gi_volume_sh, gi_volume_sampler, uvw, 0.0);
}

// Irradiance / pi (display units, before the strength) from the baked
// volume: finest first (the room, the street, then the coarse grid over
// everything): each grid takes what the finer ones left, blended over its
// outer cell.
fn gi_volume_irradiance(p: vec3<f32>, n: vec3<f32>) -> vec3<f32> {
    let count = min(gi_volume[0].x, 3u);
    var e = vec3<f32>(0.0);
    var left = 1.0;
    gi_last_l1 = vec3<f32>(0.0);
    gi_last_l0 = 0.0;
    for (var g = 0u; g < count; g++) {
        let share = select(gi_volume_share(g, p), 1.0, g + 1u == count);
        let take = left * share;
        if take > 0.0 {
            gi_grid_l1 = vec3<f32>(0.0);
            gi_grid_l0 = 0.0;
            e += gi_volume_grid(g, p, n).rgb * take;
            gi_last_l1 += gi_grid_l1 * take;
            gi_last_l0 += gi_grid_l0 * take;
        }
        left -= take;
        if left <= 0.0 {
            break;
        }
    }
    return e;
}

// Header word of grid `g` (render/gi_volume.rs: three words a grid after the count).
fn gi_grid_header(g: u32) -> u32 {
    return 1u + 3u * g;
}

// How far inside grid `g` the point is, in cells, clamped to 0..1.
fn gi_volume_share(g: u32, p: vec3<f32>) -> f32 {
    let h = gi_grid_header(g);
    let a = bitcast<vec4<f32>>(gi_volume[h]);
    let dims = vec3<f32>(gi_volume[h + 1u].xyz);
    let local = (p - a.xyz) / max(a.w, 1e-3);
    let inside = min(min(local.x, local.y), min(local.z, min(min(dims.x - 1.0 - local.x, dims.y - 1.0 - local.y), dims.z - 1.0 - local.z)));
    return clamp(inside, 0.0, 1.0);
}

// (mean, mean square) ray length of probe `probe`'s octahedral visibility
// map (8 x 8, bake's `probes::oct_encode`, one tile of the atlas) towards
// `dir`, bilinear (the hardware's, within the tile).
fn gi_volume_depth(probe: u32, dir: vec3<f32>) -> vec2<f32> {
    var o = dir.xy / max(abs(dir.x) + abs(dir.y) + abs(dir.z), 1e-6);
    if dir.z < 0.0 {
        o = (vec2<f32>(1.0) - abs(o.yx)) * select(vec2<f32>(-1.0), vec2<f32>(1.0), o >= vec2<f32>(0.0));
    }
    let t = clamp((o * 0.5 + 0.5) * 8.0 - 0.5, vec2<f32>(0.0), vec2<f32>(7.0));
    let size = vec2<f32>(textureDimensions(gi_volume_vis));
    let tiles = u32(size.x) / 8u;
    let tile = vec2<f32>(f32(probe % tiles), f32(probe / tiles)) * 8.0;
    return textureSampleLevel(gi_volume_vis, gi_volume_sampler, (tile + t + 0.5) / size, 0.0).xy;
}

// The camera position for the lookup's view bias (w = 1 when set; the
// mesh shaders set it in `screen_gi_at`, other users leave it: normal only).
var<private> gi_eye: vec4<f32> = vec4<f32>(0.0);

// Debug view "gi_probes" (display-encoded): the volume's light on the
// surface (strength 1, soft shoulder), and dots where a probe lies within
// a fifth of the spacing of the surface: green valid, red inside geometry
// (left out of lookups). Magenta: nothing baked.
fn gi_volume_debug(p: vec3<f32>, n: vec3<f32>) -> vec3<f32> {
    let count = min(gi_volume[0].x, 3u);
    if count == 0u {
        return vec3<f32>(0.45, 0.05, 0.45);
    }
    let e = gi_volume_irradiance(p, n);
    var c = pow(vec3<f32>(1.0) - exp(-e), vec3<f32>(1.0 / 2.2));
    // The finest grid the point is in.
    var g = count - 1u;
    for (var k = 0u; k + 1u < count; k++) {
        if gi_volume_share(k, p) > 0.0 {
            g = k;
            break;
        }
    }
    let h = gi_grid_header(g);
    let a = bitcast<vec4<f32>>(gi_volume[h]);
    let dims = vec3<i32>(gi_volume[h + 1u].xyz);
    let cell = clamp(vec3<i32>(round((p - a.xyz) / max(a.w, 1e-3))), vec3<i32>(0), max(dims - 1, vec3<i32>(0)));
    let slab = i32(textureDimensions(gi_volume_sh).y) / 8;
    let probe_info = textureLoad(gi_volume_sh, vec3<i32>(cell.x, 7 * slab + cell.y, i32(gi_volume[h + 2u].x) + cell.z), 0);
    let probe = a.xyz + (vec3<f32>(cell) + probe_info.xyz) * a.w;
    if length(p - probe) < 0.2 * a.w {
        c = select(vec3<f32>(1.0, 0.1, 0.1), vec3<f32>(0.1, 1.0, 0.2), probe_info.w > 0.5);
    }
    return c;
}
// rgb: bounced light (irradiance / pi), a: visibility. Open and unlit
// where there is no result. With the baked volume on, rgb is the volume's
// light (looked up with `gi_normal`) and `a` the screen-space occlusion.
fn screen_gi_at(world: vec3<f32>) -> vec4<f32> {
    screen_gi_world = world;
    var s = screen_gi_screen_at(world);
    if gi_volume_on() {
        gi_eye = vec4<f32>(globals.eye.xyz, 1.0);
        let visibility = select(1.0, s.a, screen_gi_found);
        s = vec4<f32>(gi_volume_irradiance(world, gi_normal), visibility);
        screen_gi_found = true;
    }
    return s;
}

// How the surface moves per full-resolution pixel (dpdx / dpdy of the world
// position), set by the mesh shaders before `screen_gi_at`; zero: unknown.
// With it the half-resolution result is upsampled along the surface's own
// plane (joint bilateral): a texel counts by how far its depth is from
// where this plane would be there, so silhouettes (curtain edges, chair
// legs) do not take the wall's light in half-resolution steps.
var<private> screen_gi_dpx: vec3<f32> = vec3<f32>(0.0);
var<private> screen_gi_dpy: vec3<f32> = vec3<f32>(0.0);

// The screen-space (or ray-traced) result of the last frame.
fn screen_gi_screen_at(world: vec3<f32>) -> vec4<f32> {
    let open = vec4<f32>(0.0, 0.0, 0.0, 1.0);
    screen_gi_found = false;
    if screen_gi.params.w < 0.5 {
        return open;
    }
    let clip = screen_gi.view_proj * vec4<f32>(world, 1.0);
    if clip.w <= 1e-4 {
        return open;
    }
    let ndc = clip.xy / clip.w;
    let seen_uv = vec2<f32>(ndc.x * 0.5 + 0.5, 0.5 - ndc.y * 0.5);
    // Outside the picture the result was made from (the camera turned or
    // the window grew): the nearest edge of it, with the wide search
    // below, instead of the open sky (white bands at the edge that just
    // came into view).
    let outside = any(seen_uv < vec2<f32>(0.0)) || any(seen_uv > vec2<f32>(1.0));
    let uv = clamp(seen_uv, vec2<f32>(0.0), vec2<f32>(1.0));
    let z = -(screen_gi.view * vec4<f32>(world, 1.0)).z;
    let texel = uv * screen_gi.size.xy * 0.5 - 0.25;
    let base = floor(texel);
    let f = texel - base;
    let last = vec2<i32>(screen_gi.size.zw) - 1;
    var sum = vec4<f32>(0.0);
    var weights = 0.0;
    let planar = dot(screen_gi_dpx, screen_gi_dpx) + dot(screen_gi_dpy, screen_gi_dpy) > 1e-14;
    let pixel = uv * screen_gi.size.xy;
    for (var k = 0; k < 4; k++) {
        let off = vec2<i32>(k & 1, k >> 1u);
        let q = clamp(vec2<i32>(base) + off, vec2<i32>(0), last);
        let bilinear = select(1.0 - f.x, f.x, off.x == 1) * select(1.0 - f.y, f.y, off.y == 1);
        let zq = textureLoad(screen_gi_depth, q, 0).r;
        var along = 1.0;
        if planar {
            // Half texel q holds full pixel 2q (its centre at 2q + 0.5).
            let d = vec2<f32>(q * 2) + 0.5 - pixel;
            let there = world + screen_gi_dpx * d.x + screen_gi_dpy * d.y;
            let z_there = -(screen_gi.view * vec4<f32>(there, 1.0)).z;
            along = max(1.0 - abs(zq - z_there) / (0.01 * z + 0.01), 0.0);
        }
        if !outside && zq > 0.0 && abs(zq - z) < 0.04 * z + 0.03 && along > 0.0 {
            let w = bilinear * along + 1e-3;
            sum += textureLoad(screen_gi_light, q, 0) * w;
            weights += w;
        }
    }
    if weights < 1e-3 {
        // Just uncovered (something moved away, e.g. a walking character):
        // the nearest texels a few pixels around at about this depth, so the
        // spot does not flash to the open, unoccluded sky light for a frame.
        for (var y = -3; y <= 3; y++) {
            for (var x = -3; x <= 3; x++) {
                let q = clamp(vec2<i32>(base) + vec2<i32>(x, y), vec2<i32>(0), last);
                let zq = textureLoad(screen_gi_depth, q, 0).r;
                if zq > 0.0 && abs(zq - z) < 0.1 * z + 0.1 {
                    let w = 1.0 / (1.0 + f32(x * x + y * y));
                    sum += textureLoad(screen_gi_light, q, 0) * w;
                    weights += w;
                }
            }
        }
        if weights < 1e-3 {
            // Still nothing (a wide uncovered area, the edge that came into
            // view): a wider, coarser look at about this depth, then any
            // surface around, before the open sky.
            for (var pass_ = 0; pass_ < 2 && weights < 1e-3; pass_++) {
                let tolerance = select(0.3 * z + 0.2, 1e9, pass_ == 1);
                for (var y = -8; y <= 8; y += 2) {
                    for (var x = -8; x <= 8; x += 2) {
                        let q = clamp(vec2<i32>(base) + vec2<i32>(x, y), vec2<i32>(0), last);
                        let zq = textureLoad(screen_gi_depth, q, 0).r;
                        if zq > 0.0 && abs(zq - z) < tolerance {
                            let w = 1.0 / (1.0 + f32(x * x + y * y) + abs(zq - z));
                            sum += textureLoad(screen_gi_light, q, 0) * w;
                            weights += w;
                        }
                    }
                }
            }
        }
        if weights < 1e-3 {
            return open;
        }
    }
    screen_gi_found = true;
    return sum / weights;
}

// `color` with the occlusion taken out of its ambient part (`ambient`: the
// light the surface would get without the direct light) and the bounced
// light added on `albedo`. Scene surfaces get both; characters only their
// share of the bounced light. Unlit surfaces (screens: ambient as bright
// as the albedo) are left alone.
fn screen_gi_apply(color: vec3<f32>, ambient: vec3<f32>, albedo: vec3<f32>, world: vec3<f32>, scene: bool) -> vec3<f32> {
    if (screen_gi.params.w < 0.5 && !gi_volume_on()) || all(ambient >= albedo * 0.98) {
        return color;
    }
    let s = screen_gi_at(world);
    var out = color;
    var share = screen_gi.params.z;
    var strength = screen_gi.params.y;
    if gi_volume_on() {
        // The baked light holds the sky too: MToon keeps its own shade
        // and takes half of it as fill, like the traced light.
        strength = screen_gi.rt.w * 0.5;
    } else if screen_gi_traced() {
        // The traced light holds the sky too: MToon keeps its own shade
        // and takes half of it as fill.
        strength = screen_gi.rt.y * 0.5;
    }
    // Scene surfaces in full, characters a share (`screen_gi_visibility`).
    out -= ambient * (1.0 - screen_gi_visibility(s, scene));
    if scene {
        share = 1.0;
    }
    out += albedo * s.rgb * (strength * share);
    return max(out, vec3<f32>(0.0));
}

// For the PBR prop / character shader (character_pbr.wgsl): how much of the
// ambient light reaches (scene surfaces only), and the bounced light to put
// on the diffuse colour.
// The occlusion term: the full-resolution traced one where it is (and
// fits), else the half-resolution result.
fn screen_gi_occlusion(s: vec4<f32>) -> f32 {
    if screen_gi.params.w > 1.5 {
        let full = screen_gi_ao_full(screen_gi_world);
        if full >= 0.0 {
            return full;
        }
    }
    return s.a;
}

fn screen_gi_visibility(s: vec4<f32>, scene: bool) -> f32 {
    // Blended surfaces (sheer curtains, glass) let light through, and the
    // occlusion was made on the opaque depth behind them: a curtain found
    // no texel of its own and took a fallback's darkness, which it then
    // blended over the window behind it (half the error against the
    // reference in views towards the windows).
    if draw.alpha_mode == 2u {
        return 1.0;
    }
    if !scene {
        // Characters: their own occlusion per vertex (vertex_ao.rs: traced
        // in the rest pose against their own triangles; under the hair,
        // the chin, the skirt), and a share of the screen-space term for
        // what the pose and the room add (at full strength the
        // half-resolution depth's flat triangles and the hair cards read as
        // dirt). The smaller one. Not the baked field (still props only).
        if screen_gi.params.x <= 0.0 {
            return 1.0;
        }
        var v = mix(1.0, screen_gi_vertex_ao, CHARACTER_VERTEX_AO);
        if screen_gi.params.w > 0.5 {
            v = min(v, clamp(1.0 - (1.0 - screen_gi_occlusion(s)) * screen_gi.params.x * CHARACTER_AO, 0.0, 1.0));
        }
        return v;
    }
    var v = 1.0;
    if screen_gi.params.w > 0.5 {
        v = clamp(1.0 - (1.0 - screen_gi_occlusion(s)) * screen_gi.params.x, 0.0, 1.0);
    }
    // The baked field (still props, traced to convergence: room-scale and
    // mid-range occlusion with its detail); the screen-space term keeps what
    // moves (the characters' capsules, the swivel chair) and what is finer
    // than a cell. The smaller one: each occlusion once.
    // Traced occlusion (params.w 2) is pixel-true: the baked field (a grid,
    // for GPUs without ray tracing) would only add its blotches. Occlusion
    // off in the quality card (params.x 0): none from the field either.
    if screen_gi.params.w > 1.5 || screen_gi.params.x <= 0.0 {
        return v;
    }
    let baked = ao_baked_at(screen_gi_world, gi_normal);
    if baked >= 0.0 {
        v = min(v, baked);
    }
    return v;
}

// Diffuse colour of the surface being shaded (set by the PBR shader before
// `screen_gi_bounce`; white when nobody did): the occlusion's colour.
var<private> screen_gi_albedo: vec3<f32> = vec3<f32>(1.0);
// The material's own occlusion map at this point (1: none), set by the PBR
// shader: the indirect light's occlusion is the smaller of it and the
// screen-space term.
var<private> screen_gi_material_ao: f32 = 1.0;

// The occlusion on indirect light with its own bounces (Jimenez et al.
// 2016, "multi-bounce" fit): light trapped in a crevice of a bright, warm
// surface bounces back out, so contact shadows are not grey-black but a
// darker shade of the surface's own colour.
fn screen_gi_ao_colour(s: vec4<f32>, scene: bool) -> vec3<f32> {
    let v = min(screen_gi_visibility(s, scene), screen_gi_material_ao);
    let albedo = clamp(screen_gi_albedo, vec3<f32>(0.0), vec3<f32>(1.0));
    let a = 2.0404 * albedo - 0.3324;
    let b = -4.7951 * albedo + 0.6417;
    let c = 2.7552 * albedo + 0.6903;
    return max(vec3<f32>(v), ((v * a + b) * v + c) * v);
}

fn screen_gi_bounce(s: vec4<f32>, scene: bool) -> vec3<f32> {
    if gi_volume_on() {
        // The baked light, under the screen-space occlusion on props. It is
        // the whole diffuse light where the point is (sky through the
        // windows included): characters take all of it too, not the
        // `gi_characters` share plus the open, unoccluded sky (which made
        // them bluish in a lamp-lit room).
        return s.rgb * screen_gi.rt.w * screen_gi_ao_colour(s, scene);
    }
    if screen_gi_traced() {
        return s.rgb * (screen_gi.rt.y * select(screen_gi.params.z, 1.0, scene));
    }
    return s.rgb * (screen_gi.params.y * select(screen_gi.params.z, 1.0, scene));
}

// The result is ray-traced (rt_gi.rs): the whole diffuse light of the
// surface, so the open-sky ambient is replaced (see `screen_gi_sky_share`).
fn screen_gi_traced() -> bool {
    return (screen_gi.params.w > 0.5 && screen_gi.rt.x > 0.5) || gi_volume_on();
}

// Share of the open-sky diffuse ambient the traced light replaces: all of
// it on scene surfaces, the characters' bounce share on characters.
fn screen_gi_sky_share(s: vec4<f32>, scene: bool) -> f32 {
    if gi_volume_on() {
        return 1.0;
    }
    if !screen_gi_traced() || !screen_gi_found {
        return 0.0;
    }
    return select(screen_gi.params.z, 1.0, scene);
}