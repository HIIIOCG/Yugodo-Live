// Yugo's RGB curves as 256-sample tables (row-major, 256 floats per row);
// see src/yugo_luts.rs for the rows. Outside 0..1 the curves extend
// linearly, like Blender's EXTRAPOLATED mode.

const CURVE_TOON_DARK: u32 = 0u;
const CURVE_TOON_LIGHT: u32 = 1u;
const CURVE_AO: u32 = 2u;
const CURVE_SCENE_BLEND_1: u32 = 3u;
const CURVE_SCENE_BLEND_2: u32 = 4u;
const CURVE_LIGHTEN: u32 = 5u;

fn lut_at(row: u32, i: u32) -> f32 {
    return luts[row * 256u + i];
}

fn curve1(row: u32, x: f32) -> f32 {
    if x <= 0.0 {
        let slope = (lut_at(row, 1u) - lut_at(row, 0u)) * 255.0;
        return lut_at(row, 0u) + x * slope;
    }
    if x >= 1.0 {
        let slope = (lut_at(row, 255u) - lut_at(row, 254u)) * 255.0;
        return lut_at(row, 255u) + (x - 1.0) * slope;
    }
    let f = x * 255.0;
    let i = min(u32(f), 254u);
    return mix(lut_at(row, i), lut_at(row, i + 1u), f - f32(i));
}

// RGB Curves with only the combined (C) curve set: applied per channel.
fn curve(row: u32, c: vec3<f32>) -> vec3<f32> {
    return vec3<f32>(curve1(row, c.r), curve1(row, c.g), curve1(row, c.b));
}
