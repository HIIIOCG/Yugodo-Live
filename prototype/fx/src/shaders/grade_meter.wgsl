// Metering for the automatic white balance and exposure (grade.rs).
//
// fs_meter: the HDR picture down to 64 x 64, 16 taps per texel, twice side
// by side (128 x 64). Characters (the part mask's alpha) are left out:
// rgb = average of the other pixels, a = their share. The right picture
// also leaves out what is outside the region (the street beyond the
// windows): exposure and the light's colour are metered from it while the
// room is in the picture, from the left one (the whole frame) when it is not.
//
// fs_reduce: a 5 x 1 float texture, from the 64 x 64 one:
//   texel 0  rgb = log2 of the colour of the light (luminance 1), a = 1 (valid) + room
//   texel 1  r = log2 average luminance (centre-weighted), g = log2 of the
//            bright end (99.5 %), b = log2 of the dark end (1 %), a = share
//            of the picture that was metered
//   texel 2  rgb = white balance gains (LMS), a = exposure multiplier
//   texel 3  r = highlight knee, g / b = the highlight curve above it
//            (k and room / ln(1 + k span)), a = shadow lift
//   texel 4  r = automatic exposure in stops, g = how much this is a
//            picture of the room (1) or of the outdoors (0): the outdoor
//            grade only applies to the view from the room
// Texels 0 and 1 follow the measurement over time; 2 and 3 are worked out
// from them and the settings each frame, and are what composite.wgsl reads.

@group(0) @binding(0) var scene: texture_2d<f32>;
@group(0) @binding(1) var linear_clamp: sampler;
@group(0) @binding(2) var mask: texture_2d<f32>;
@group(0) @binding(3) var distance: texture_2d<f32>;
@group(0) @binding(4) var<uniform> region: GradeRegion;

const METER_SIZE: i32 = 64;

@fragment
fn fs_meter(in: VertexOutput) -> @location(0) vec4<f32> {
    let in_region = in.position.x >= f32(METER_SIZE);
    let base = floor(in.position.xy) - vec2<f32>(select(0.0, f32(METER_SIZE), in_region), 0.0);
    let mask_size = vec2<f32>(textureDimensions(mask));
    let distance_size = vec2<f32>(textureDimensions(distance));
    var sum = vec3<f32>(0.0);
    var weight = 0.0;
    for (var j = 0; j < 4; j++) {
        for (var i = 0; i < 4; i++) {
            let uv = (base + (vec2<f32>(f32(i), f32(j)) + 0.5) * 0.25) / f32(METER_SIZE);
            // No negatives, no NaN, and one firefly cannot move the average.
            let c = min(max(textureSampleLevel(scene, linear_clamp, uv, 0.0).rgb, vec3<f32>(0.0)), vec3<f32>(64.0));
            let character = textureLoad(mask, vec2<i32>(uv * mask_size), 0).a;
            var w = 1.0 - clamp(character, 0.0, 1.0);
            if in_region {
                w *= region_weight(region, uv, textureLoad(distance, vec2<i32>(uv * distance_size), 0).a);
            }
            sum += c * w;
            weight += w;
        }
    }
    return vec4<f32>(sum / max(weight, 1e-4), weight / 16.0);
}
