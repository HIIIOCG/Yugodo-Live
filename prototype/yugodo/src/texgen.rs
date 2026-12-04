//! Procedural surface textures for feature-pack parts (the `material`
//! field): base-colour variation (near white, tinted by the part's
//! `color`), metallic-roughness and normal maps, generated in code (no
//! downloaded assets).
//!
//! Every map tiles (the noise lattices wrap at the edge, periodic terms use
//! whole periods) and is deterministic. A set is made once per (material,
//! size) for the whole process and PNG-encoded once ([`set`]); the GPU side
//! keeps one texture per image name (names start with [`NAME_PREFIX`], see
//! `Gpu::upload_inner`), so thirty features with wooden parts share one
//! wood texture on the GPU.

use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::sync::{Arc, Mutex, OnceLock};

/// Texture size (square) the feature packs use.
pub const SIZE: u32 = 512;

/// Image names of generated maps start with this (`<prefix><material>/<size>/<map>`).
pub const NAME_PREFIX: &str = "yugodo-proc:";

/// A part's surface.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Material {
    /// Flat colour, today's look (no textures).
    #[default]
    Plain,
    Wood,
    WoodDark,
    Fabric,
    Leather,
    MetalBrushed,
    MetalPainted,
    Concrete,
    Plaster,
    Marble,
    PlasticGlossy,
    Rubber,
    GlassFrosted,
    Carpet,
    Paper,
    /// Mirror-like metal (taps, kettles, chrome trim).
    Chrome,
    /// Stainless steel / polished brass (tint with `color`).
    MetalPolished,
    /// A flat glass mirror.
    Mirror,
    /// Clear window / table / vase glass: see-through with reflections.
    GlassClear,
    /// Glazed mug, vase or tiles (clear coat over a dielectric).
    CeramicGlossy,
    /// Glossy painted wood / furniture (clear coat).
    Lacquer,
    /// Sheer curtain cloth (voile): a thin open weave that lets light
    /// through and scatters it. Light on its back makes it glow, and the
    /// sun and lamps behind it arrive weaker and soft (the part's
    /// `transmission`; see `character_pbr.wgsl` and `rt_props.rs`).
    Sheer,
}

impl Material {
    pub const ALL: [Material; 22] = [
        Material::Plain,
        Material::Wood,
        Material::WoodDark,
        Material::Fabric,
        Material::Leather,
        Material::MetalBrushed,
        Material::MetalPainted,
        Material::Concrete,
        Material::Plaster,
        Material::Marble,
        Material::PlasticGlossy,
        Material::Rubber,
        Material::GlassFrosted,
        Material::Carpet,
        Material::Paper,
        Material::Chrome,
        Material::MetalPolished,
        Material::Mirror,
        Material::GlassClear,
        Material::CeramicGlossy,
        Material::Lacquer,
        Material::Sheer,
    ];

    /// How the PBR prop shader treats it beyond its maps
    /// (`reflection_apply.wgsl`): 0 nothing more, 1 clear coat, 2 clear
    /// glass, 3 mirror, 4 sheer cloth (light passes through and scatters).
    pub fn reflection_kind(self) -> u32 {
        match self {
            Material::Sheer => 4,
            Material::CeramicGlossy | Material::Lacquer => 1,
            Material::GlassClear => 2,
            Material::Mirror => 3,
            _ => 0,
        }
    }

    pub fn is_plain(&self) -> bool {
        *self == Material::Plain
    }

    pub fn id(self) -> &'static str {
        match self {
            Material::Plain => "plain",
            Material::Wood => "wood",
            Material::WoodDark => "wood_dark",
            Material::Fabric => "fabric",
            Material::Leather => "leather",
            Material::MetalBrushed => "metal_brushed",
            Material::MetalPainted => "metal_painted",
            Material::Concrete => "concrete",
            Material::Plaster => "plaster",
            Material::Marble => "marble",
            Material::PlasticGlossy => "plastic_glossy",
            Material::Rubber => "rubber",
            Material::GlassFrosted => "glass_frosted",
            Material::Carpet => "carpet",
            Material::Paper => "paper",
            Material::Chrome => "chrome",
            Material::MetalPolished => "metal_polished",
            Material::Mirror => "mirror",
            Material::GlassClear => "glass_clear",
            Material::CeramicGlossy => "ceramic_glossy",
            Material::Lacquer => "lacquer",
            Material::Sheer => "sheer",
        }
    }

    /// Metres one repeat of the texture covers (at `texture_scale` 1).
    pub fn tile_metres(self) -> f32 {
        match self {
            Material::Plain => 1.0,
            Material::Wood | Material::WoodDark => 0.8,
            Material::Fabric => 0.3,
            Material::Leather => 0.25,
            Material::MetalBrushed => 0.4,
            Material::MetalPainted => 0.5,
            Material::Concrete => 1.2,
            Material::Plaster => 1.5,
            Material::Marble => 1.0,
            Material::PlasticGlossy => 0.5,
            Material::Rubber => 0.15,
            Material::GlassFrosted => 0.3,
            Material::Carpet => 0.35,
            Material::Paper => 0.25,
            Material::Chrome | Material::Mirror => 0.5,
            Material::MetalPolished => 0.6,
            Material::GlassClear => 0.5,
            Material::CeramicGlossy => 0.3,
            Material::Lacquer => 0.8,
            Material::Sheer => 0.12,
        }
    }

    /// Texture size (square) the material is made at: [`SIZE`], doubled
    /// (at most to 2048) until one repeat of `tile_metres` gets at least
    /// `texel_audit::MIN_TEXELS_PER_METRE`. With one size for all, a
    /// material with a big repeat (plaster 1.5 m: 341 texels/m) was
    /// blurry next to a fine one (fabric 0.3 m: 1707) in the same picture;
    /// the size now follows the repeat so every material is drawn at about
    /// the same density (`crate::texel_audit`).
    /// In the window the texture streamer can replace it with the size the
    /// picture needs (`crate::texture_stream`, measured on the GPU).
    pub fn texture_size(self) -> u32 {
        crate::texture_stream::size_of(self).unwrap_or_else(|| self.base_texture_size())
    }

    /// [`Material::texture_size`] by the rule alone (nothing streamed).
    pub fn base_texture_size(self) -> u32 {
        let mut size = SIZE;
        while (size as f32) / self.tile_metres() < crate::texel_audit::MIN_TEXELS_PER_METRE && size < 2048 {
            size *= 2;
        }
        size
    }

    /// Texels per metre the material's maps have on a part with
    /// `texture_scale` 1 (scaled by the prop's own `scale`: divide).
    pub fn texels_per_metre(self) -> f32 {
        self.texture_size() as f32 / self.tile_metres()
    }

    /// Drawn see-through (alpha blended).
    pub fn translucent(self) -> bool {
        matches!(self, Material::GlassFrosted | Material::GlassClear | Material::Sheer)
    }

    /// Normal-map slope per unit of height change per texel (at [`SIZE`];
    /// kept low: this is the fine relief of a flat surface, a few tenths of
    /// a millimetre, not carved shapes).
    /// Fitted (2026-12-02) so every visible size band matches real scans:
    /// `normal-compare` / `references/normal.json`.
    fn bump(self) -> f32 {
        match self {
            Material::Plain => 0.0,
            Material::Wood => 0.52,
            Material::WoodDark => 0.54,
            Material::Fabric => 5.0,
            Material::Leather => 1.95,
            Material::MetalBrushed => 0.8,
            Material::MetalPainted => 2.8,
            Material::Concrete => 3.4,
            Material::Plaster => 1.25,
            Material::Marble => 1.2,
            Material::PlasticGlossy => 1.5,
            Material::Rubber => 22.0,
            Material::GlassFrosted => 3.0,
            Material::Carpet => 4.4,
            Material::Paper => 2.0,
            Material::Chrome | Material::Mirror | Material::GlassClear => 0.3,
            Material::MetalPolished => 0.6,
            Material::CeramicGlossy => 1.0,
            Material::Lacquer => 0.6,
            Material::Sheer => 1.2,
        }
    }
}

/// One material's maps, RGBA8 rows, plus their PNG files.
pub struct TextureSet {
    pub size: u32,
    /// sRGB; a brightness multiplier (near white) for the part's colour.
    pub base: Vec<u8>,
    /// Linear; G = roughness, B = metallic (glTF), R = 255.
    pub mr: Vec<u8>,
    /// Linear; tangent-space normal, +Z out.
    pub normal: Vec<u8>,
    pub base_png: Vec<u8>,
    pub mr_png: Vec<u8>,
    pub normal_png: Vec<u8>,
    /// Time it took to make (generate + encode), milliseconds.
    pub made_ms: f64,
    /// The base map's dark end as a linear multiplier (2 % of its texels
    /// are darker): how far the texture pulls a part's colour down.
    pub base_low: f32,
}

impl TextureSet {
    /// (map name, PNG bytes) in GLB order: base, metallic-roughness, normal.
    pub fn pngs(&self) -> [(&'static str, &[u8]); 3] {
        [("base", &self.base_png), ("mr", &self.mr_png), ("normal", &self.normal_png)]
    }
}

/// The image name of one map.
pub fn image_name(material: Material, size: u32, map: &str) -> String {
    format!("{NAME_PREFIX}{}/{size}/{map}", material.id())
}

type Cache = Mutex<HashMap<(Material, u32), Arc<TextureSet>>>;

fn cache() -> &'static Cache {
    static CACHE: OnceLock<Cache> = OnceLock::new();
    CACHE.get_or_init(|| Mutex::new(HashMap::new()))
}

/// The cached set of `material` at `size` (made on first use); `None` for
/// `plain`.
pub fn set(material: Material, size: u32) -> Option<Arc<TextureSet>> {
    if material.is_plain() {
        return None;
    }
    let key = (material, size);
    if let Some(s) = cache().lock().unwrap_or_else(|p| p.into_inner()).get(&key) {
        return Some(s.clone());
    }
    // Made outside the lock; two threads racing make it twice at worst.
    let made = Arc::new(make(material, size));
    let mut c = cache().lock().unwrap_or_else(|p| p.into_inner());
    Some(c.entry(key).or_insert(made).clone())
}

/// Forget the sets of `material` at every size but `keep` (the texture
/// streamer moved it to another size).
pub fn forget_other_sizes(material: Material, keep: u32) {
    cache().lock().unwrap_or_else(|p| p.into_inner()).retain(|(m, s), _| *m != material || *s == keep);
}

/// Number of sets made so far and their GPU size (RGBA8 with mips, 3 maps).
pub fn cached_bytes() -> (usize, u64) {
    let c = cache().lock().unwrap_or_else(|p| p.into_inner());
    let bytes = c.values().map(|s| s.size as u64 * s.size as u64 * 4 * 3 * 4 / 3).sum();
    (c.len(), bytes)
}

fn make(material: Material, size: u32) -> TextureSet {
    let started = std::time::Instant::now();
    let (base, mr, normal) = generate(material, size);
    let png = |rgba: &[u8]| {
        use image::ImageEncoder;
        let mut out = Vec::new();
        let encoder = image::codecs::png::PngEncoder::new_with_quality(
            &mut out,
            image::codecs::png::CompressionType::Fast,
            image::codecs::png::FilterType::Sub,
        );
        let _ = encoder.write_image(rgba, size, size, image::ExtendedColorType::Rgba8);
        out
    };
    let (base_png, mr_png, normal_png) = (png(&base), png(&mr), png(&normal));
    let mut tones: Vec<u8> = base.chunks_exact(4).map(|p| p[0]).collect();
    tones.sort_unstable();
    let base_low = tones.get(tones.len() / 50).map_or(1.0, |&t| (t as f32 / 255.0).powf(2.2));
    TextureSet {
        base_low,
        size,
        base,
        mr,
        normal,
        base_png,
        mr_png,
        normal_png,
        made_ms: started.elapsed().as_secs_f64() * 1000.0,
    }
}

/// Point a glTF material (JSON) at a set's three textures, which start at
/// texture index `first` (base, metallic-roughness, normal). The textures
/// hold absolute roughness / metallic, so the factors become 1.
pub fn dress_material(mat: &mut serde_json::Value, material: Material, first: usize) {
    let pbr = &mut mat["pbrMetallicRoughness"];
    pbr["baseColorTexture"] = serde_json::json!({"index": first});
    pbr["metallicRoughnessTexture"] = serde_json::json!({"index": first + 1});
    pbr["metallicFactor"] = serde_json::json!(1.0);
    pbr["roughnessFactor"] = serde_json::json!(1.0);
    if material.translucent() {
        // Clear glass: the PBR shader decides its opacity from the angle
        // (fresnel); this is what other shaders show.
        // (Sheer cloth: `feature::group_glb` writes 1 - `transmission`.)
        let alpha = match material {
            Material::GlassClear => 0.2,
            Material::Sheer => 1.0 - SHEER_TRANSMISSION,
            _ => 0.55,
        };
        pbr["baseColorFactor"][3] = serde_json::json!(alpha);
    }
    if material.translucent() {
        mat["alphaMode"] = serde_json::json!("BLEND");
    }
    mat["normalTexture"] = serde_json::json!({"index": first + 2, "scale": 1.0});
}

/// Default `transmission` of a `sheer` part: the share of the light
/// falling on the cloth that comes out the other side.
pub const SHEER_TRANSMISSION: f32 = 0.55;

/// Lowest and highest base colour (sRGB, 0-1) a non-metal surface has:
/// charcoal / black rubber is about 30 of 255, fresh white paint about 240.
/// Outside it the lighting stops adding up (black eats every bounce, pure
/// white never loses energy).
pub const ALBEDO_RANGE: (f32, f32) = (30.0 / 255.0, 240.0 / 255.0);

/// A part's `color` (0-1 per channel, as written) brought into
/// [`ALBEDO_RANGE`], hue kept: too bright is scaled down, too dark scaled up
/// until the colour times the dark end of its material's texture is still
/// in range. Metals (their colour is the reflection's tint) and see-through
/// materials are left alone.
pub fn albedo_in_range(rgb: [f32; 3], material: Material, metallic: f32) -> [f32; 3] {
    let metal = match material {
        Material::Plain => metallic >= 0.5,
        Material::MetalBrushed | Material::Chrome | Material::MetalPolished | Material::Mirror => true,
        _ => false,
    };
    // (Sheer cloth scatters light like any cloth: its colour stays in range.)
    if metal || (material.translucent() && material != Material::Sheer) {
        return rgb;
    }
    // The renderer takes `color` to linear with gamma 2.2 and shows linear
    // values as sRGB: the limits here are linear, the result gamma 2.2 again.
    let linear = |srgb: f32| if srgb <= 0.04045 { srgb / 12.92 } else { ((srgb + 0.055) / 1.055).powf(2.4) };
    let texture_low = set(material, SIZE).map_or(1.0, |s| s.base_low).clamp(0.3, 1.0);
    // (5 % over the lower limit: 8-bit rounding on the way to the screen.)
    let (lo, hi) = (linear(ALBEDO_RANGE.0) * 1.05 / texture_low, linear(ALBEDO_RANGE.1));
    let mut c = rgb.map(|v| v.clamp(0.0, 1.0).powf(2.2));
    let max = c[0].max(c[1]).max(c[2]);
    if max > hi {
        c = c.map(|v| v * hi / max);
    }
    let y = 0.2126 * c[0] + 0.7152 * c[1] + 0.0722 * c[2];
    if y < lo {
        c = if y < 1e-6 { [lo; 3] } else { c.map(|v| (v * lo / y).min(hi)) };
    }
    if c == rgb.map(|v| v.clamp(0.0, 1.0).powf(2.2)) {
        return rgb;
    }
    c.map(|v| v.powf(1.0 / 2.2))
}

/// Give a textured part's mesh box-projected UVs in texture repeats: each
/// triangle is projected along the axis its face points most along, the
/// texture's u running along the part's longer side of that plane (wood
/// grain follows a board's length), scaled by real size (metres /
/// `tile_metres` x `texture_scale`) so nothing stretches. Triangles get
/// their own vertices (normals kept, so shading stays smooth). Plain parts
/// come back unchanged.
pub fn project_uvs(m: crate::shapes::Mesh, material: Material, texture_scale: f32, half: glam::Vec3) -> crate::shapes::Mesh {
    project_uvs_at(m, material, texture_scale, half, glam::Vec3::ZERO)
}

/// [`project_uvs`] for a part whose centre is at `origin` in its prop, so
/// neighbouring parts do not all show the same piece of the texture:
/// boards (wood, lacquer) each take their own random piece (every plank of
/// a floor is a different board); the other materials continue across
/// parts that lie side by side (a wall built from several boxes shows one
/// unbroken plaster).
pub fn project_uvs_at(m: crate::shapes::Mesh, material: Material, texture_scale: f32, half: glam::Vec3, origin: glam::Vec3) -> crate::shapes::Mesh {
    if material.is_plain() || m.idx.len() < 3 {
        return m;
    }
    let boards = matches!(material, Material::Wood | Material::WoodDark | Material::Lacquer);
    let shift = if origin == glam::Vec3::ZERO {
        (glam::Vec3::ZERO, [0.0, 0.0])
    } else if boards {
        let q = (origin * 1000.0).round().as_ivec3();
        let h = hash(q.x as u32 ^ (q.z as u32).rotate_left(16), q.y as u32, 7);
        (glam::Vec3::ZERO, [(h & 0xff) as f32 / 256.0, ((h >> 8) & 0xff) as f32 / 256.0])
    } else {
        (origin, [0.0, 0.0])
    };
    let repeats = texture_scale.clamp(0.01, 100.0) / material.tile_metres();
    let mut out = crate::shapes::Mesh { pos: Vec::new(), nrm: Vec::new(), uv: Vec::new(), idx: Vec::new() };
    let size = half * 2.0;
    for tri in m.idx.chunks_exact(3) {
        let p = [0, 1, 2].map(|k| glam::Vec3::from_array(m.pos[tri[k] as usize]));
        let face = (p[1] - p[0]).cross(p[2] - p[0]);
        let a = face.abs();
        // Plane axes (u, v) for the dominant axis; v is up where it can be.
        let (mut ua, mut va) = if a.y >= a.x && a.y >= a.z {
            (0, 2)
        } else if a.x >= a.z {
            (2, 1)
        } else {
            (0, 1)
        };
        if size[va] > size[ua] {
            std::mem::swap(&mut ua, &mut va);
        }
        for (k, &i) in tri.iter().enumerate() {
            out.pos.push(m.pos[i as usize]);
            out.nrm.push(m.nrm[i as usize]);
            out.uv.push([(p[k][ua] + shift.0[ua]) * repeats + shift.1[0], -(p[k][va] + shift.0[va]) * repeats + shift.1[1]]);
            out.idx.push(out.idx.len() as u32);
        }
    }
    out
}

// ---------------------------------------------------------------------------
// Tileable noise. `u`, `v` in [0, 1) cover one tile; lattices wrap.

fn hash(x: u32, y: u32, seed: u32) -> u32 {
    let mut h = x.wrapping_mul(0x8da6_b343) ^ y.wrapping_mul(0xd816_3841) ^ seed.wrapping_mul(0xcb1a_b31f);
    h ^= h >> 13;
    h = h.wrapping_mul(0x5bd1_e995);
    h ^= h >> 15;
    h
}

fn rand01(x: u32, y: u32, seed: u32) -> f32 {
    (hash(x, y, seed) & 0xff_ffff) as f32 / 16_777_216.0
}

fn wrap(i: f32, period: u32) -> u32 {
    (i as i64).rem_euclid(period as i64) as u32
}

/// Value noise with `px` x `py` cells per tile, 0..1.
fn vnoise(u: f32, v: f32, px: u32, py: u32, seed: u32) -> f32 {
    let (x, y) = (u * px as f32, v * py as f32);
    let (xf, yf) = (x.floor(), y.floor());
    let (fx, fy) = (x - xf, y - yf);
    let (x0, y0) = (wrap(xf, px), wrap(yf, py));
    let (x1, y1) = ((x0 + 1) % px, (y0 + 1) % py);
    let s = |t: f32| t * t * (3.0 - 2.0 * t);
    let (sx, sy) = (s(fx), s(fy));
    let a = rand01(x0, y0, seed) + (rand01(x1, y0, seed) - rand01(x0, y0, seed)) * sx;
    let b = rand01(x0, y1, seed) + (rand01(x1, y1, seed) - rand01(x0, y1, seed)) * sx;
    a + (b - a) * sy
}

/// Octaves of value noise (each twice the cells of the last), 0..1.
fn fbm(u: f32, v: f32, px: u32, py: u32, octaves: u32, seed: u32) -> f32 {
    let (mut sum, mut amp, mut norm) = (0.0, 0.5, 0.0);
    for o in 0..octaves {
        sum += amp * vnoise(u, v, px << o, py << o, seed.wrapping_add(o * 101));
        norm += amp;
        amp *= 0.5;
    }
    sum / norm
}

/// Cellular noise with `cells` x `cells` points per tile: distances (in
/// cells) to the nearest and second-nearest point.
fn worley(u: f32, v: f32, cells: u32, seed: u32) -> (f32, f32) {
    let (x, y) = (u * cells as f32, v * cells as f32);
    let (xf, yf) = (x.floor(), y.floor());
    let (mut d1, mut d2) = (f32::MAX, f32::MAX);
    for dy in -1..=1 {
        for dx in -1..=1 {
            let (cx, cy) = (xf + dx as f32, yf + dy as f32);
            let (wx, wy) = (wrap(cx, cells), wrap(cy, cells));
            let px = cx + rand01(wx, wy, seed);
            let py = cy + rand01(wx, wy, seed ^ 0x9e37_79b9);
            let d = ((px - x).powi(2) + (py - y).powi(2)).sqrt();
            if d < d1 {
                d2 = d1;
                d1 = d;
            } else if d < d2 {
                d2 = d;
            }
        }
    }
    (d1, d2)
}

fn smooth(e0: f32, e1: f32, x: f32) -> f32 {
    let t = ((x - e0) / (e1 - e0)).clamp(0.0, 1.0);
    t * t * (3.0 - 2.0 * t)
}

/// Texel of a material at (u, v): (height 0..1, albedo multiplier 0..1,
/// roughness 0..1, metallic 0..1).
///
/// Roughness ranges are the measured ones of the real surface (a varnished
/// floor 0.3-0.45, lacquer 0.15-0.3, leather 0.35-0.55, cloth 0.75-0.95,
/// wall paint 0.6-0.8 ...), and inside the range it follows what the
/// surface is made of: open pores and worn paths are rougher, polished
/// tops and glaze smoother, smudges and fingerprints dull a gloss.
fn sample(m: Material, u: f32, v: f32) -> (f32, f32, f32, f32) {
    use std::f32::consts::{PI, TAU};
    match m {
        Material::Plain => (0.5, 1.0, 0.5, 0.0),
        Material::Wood | Material::WoodDark => {
            // Grain runs along u. Growth rings: 30 across the tile, pushed
            // around by a slow warp (arches where the warp turns), each a
            // soft early wood that hardens into a thin dark late wood.
            let warp = fbm(u, v, 1, 3, 3, 11);
            let wobble = vnoise(u, v, 4, 24, 12);
            let rings = v * 30.0 + warp * 2.2 + wobble * 0.25;
            let t = rings.rem_euclid(1.0);
            // (Each ring a little different: some years grew faster.)
            let year = 0.55 + 0.45 * rand01(wrap(rings.floor(), 30), 0, 10);
            let late = smooth(0.45, 0.9, t) * (1.0 - smooth(0.9, 1.0, t)) * year;
            // Fibres (long streaks), pores (short open dashes), a slow
            // change of tone along the board.
            let fibre = 0.6 * vnoise(u, v, 5, 192, 13) + 0.4 * vnoise(u, v, 12, 256, 16);
            let pore = smooth(0.74, 0.93, vnoise(u, v, 40, 256, 14));
            let tone = fbm(u, v, 2, 2, 3, 15);
            // Fine scratches across the grain.
            let scratch = smooth(0.94, 0.99, vnoise(u, v, 192, 6, 18)) * smooth(0.4, 0.6, vnoise(u, v, 3, 3, 20));
            // The finish levels the rings: pores and scratches are the fine
            // relief; boards are never dead flat (a slow few-cm waviness,
            // measured on scanned floors, references/normal.json).
            let wavy = fbm(u, v, 8, 8, 3, 25);
            // Fine fibres across the grain (1-2 mm): what the scans show
            // under the finish even where there are no pores.
            let fine = vnoise(u, v, 24, 512, 26);
            let h = 0.6 + 0.15 * fibre - 0.12 * pore - 0.25 * scratch + 1.0 * wavy + 0.12 * fine;
            if m == Material::Wood {
                // A varnished floor: the varnish is matt where feet wore it.
                // (Kept to small patches: the traced and the probe reflections
                // disagree in brightness and blend by roughness, 0.27-0.45, so
                // a floor half worn shows as stains. See rt_reflect.wgsl.)
                let wear = smooth(0.3, 0.7, fbm(u, v, 2, 3, 3, 17));
                let a = 1.0 - 0.20 * late - 0.07 * fibre - 0.10 * pore - 0.08 * tone - 0.03 * wear;
                // (The finish is one even coat: the rings below do not show in it.)
                let r = 0.27 + 0.02 * fibre + 0.07 * pore + 0.10 * wear + 0.06 * scratch;
                (h, a, r.min(0.5), 0.0)
            } else {
                // Lacquered dark wood (a desk top, a cabinet): glossy, with
                // dull smudges where hands rest.
                let smudge = smooth(0.4, 0.62, fbm(u, v, 3, 3, 4, 19));
                let a = 1.0 - 0.34 * late - 0.12 * fibre - 0.14 * pore - 0.10 * tone;
                let r = 0.17 + 0.02 * fibre + 0.06 * pore + 0.11 * smudge + 0.05 * scratch;
                (h, a, r.min(0.38), 0.0)
            }
        }
        Material::Fabric => {
            // Plain weave: threads cross over and under.
            let n = 64.0;
            let (cu, cv) = (u * n, v * n);
            let (iu, iv) = (cu.floor() as i64, cv.floor() as i64);
            let (fu, fv) = (cu - cu.floor(), cv - cv.floor());
            let weft_on_top = (iu + iv).rem_euclid(2) == 0;
            let profile = if weft_on_top { (PI * fv).sin() } else { (PI * fu).sin() };
            // Threads are uneven (slubs run along them); the cloth's tone
            // drifts slowly, which is what still shows from across a room.
            let slub = if weft_on_top { vnoise(u, v, 8, 64, 21) } else { vnoise(u, v, 64, 8, 22) };
            let fuzz = vnoise(u, v, 256, 256, 23);
            let drift = fbm(u, v, 3, 3, 3, 24);
            // (The drift is also soft relief: cloth is never pressed flat.)
            let h = 0.7 * profile + 0.2 * slub + 0.1 * fuzz + 0.9 * drift;
            let a = (0.80 + 0.13 * profile + 0.07 * slub) * (0.92 + 0.08 * drift);
            // Thread tops catch a little light, the gaps none.
            // (Worn and crushed areas: the slow drift reaches the sheen too.)
            let r = 0.94 - 0.15 * profile + 0.03 * fuzz - 0.03 * slub + 0.09 * (drift - 0.5);
            (h, a, r.clamp(0.75, 0.96), 0.0)
        }
        Material::Leather => {
            // Pebbled grain between fine creases, a few long wrinkles, and
            // patches polished by use.
            let (f1, f2) = worley(u, v, 36, 31);
            let pebble = smooth(0.0, 0.22, f2 - f1);
            let (g1, g2) = worley(u, v, 5, 34);
            let wrinkle = 1.0 - smooth(0.0, 0.05, g2 - g1);
            let fine = fbm(u, v, 32, 32, 2, 32);
            let tone = fbm(u, v, 3, 3, 3, 33);
            let polish = smooth(0.38, 0.62, tone);
            // Soft swells of the hide between the creases (scans: the
            // 30-60 mm relief is as strong as the 16 mm grain).
            let swell = fbm(u, v, 3, 3, 3, 35);
            let h = 0.2 * pebble + 0.15 * fine - 0.3 * wrinkle + 3.5 * swell;
            let a = (0.80 + 0.13 * pebble + 0.07 * tone) * (1.0 - 0.10 * wrinkle);
            let r = 0.56 - 0.09 * pebble - 0.08 * pebble * polish - 0.05 * polish + 0.03 * fine + 0.02 * wrinkle;
            (h, a, r.clamp(0.33, 0.58), 0.0)
        }
        Material::MetalBrushed => {
            // Streaks along u, long and short, with dull smudges.
            let s = 0.5 * vnoise(u, v, 2, 256, 41) + 0.3 * vnoise(u, v, 5, 256, 42) + 0.2 * vnoise(u, v, 16, 256, 44);
            let smudge = smooth(0.4, 0.62, fbm(u, v, 3, 3, 3, 43));
            (s, 0.88 + 0.08 * s + 0.04 * (1.0 - smudge), 0.21 + 0.16 * s + 0.06 * smudge, 1.0)
        }
        Material::MetalPainted => {
            // Sprayed enamel: orange peel, duller where it is handled.
            let peel = fbm(u, v, 48, 48, 2, 51);
            let tone = fbm(u, v, 4, 4, 3, 52);
            let smudge = smooth(0.4, 0.62, fbm(u, v, 3, 3, 3, 53));
            // Relief: a faint peel on the slow waviness of the sheet below.
            let sheet = fbm(u, v, 6, 6, 3, 54);
            (0.15 * peel + 0.85 * sheet, 0.93 + 0.07 * tone, 0.33 + 0.08 * peel + 0.07 * smudge, 0.0)
        }
        Material::Concrete => {
            let base = fbm(u, v, 6, 6, 5, 61);
            let (f1, _) = worley(u, v, 40, 62);
            let pore = 1.0 - smooth(0.0, 0.12, f1);
            let grit = vnoise(u, v, 256, 256, 63);
            // Old water stains: darker and a little sealed (smoother).
            let stain = smooth(0.45, 0.65, fbm(u, v, 2, 2, 4, 64));
            let h = 0.5 * base + 0.2 * grit - 0.5 * pore;
            let a = 0.76 + 0.22 * base - 0.18 * pore + 0.04 * grit - 0.12 * stain;
            let r = 0.84 + 0.06 * base + 0.05 * pore - 0.13 * stain;
            (h, a, r.clamp(0.68, 0.93), 0.0)
        }
        Material::Plaster => {
            // A painted wall: the roller's stipple, slow unevenness of the
            // plaster below, and bands where roller passes overlap.
            let uneven = fbm(u, v, 3, 3, 4, 71);
            let stipple = fbm(u, v, 96, 96, 2, 72);
            let grit = vnoise(u, v, 256, 256, 73);
            let band = vnoise(u, v, 7, 1, 74);
            // Relief: the roller's stipple is a few mm (scanned painted
            // walls, references/normal.json), much finer than the 1.6 cm
            // cells the sheen uses.
            let fine = fbm(u, v, 192, 192, 1, 75);
            let grit2 = vnoise(u, v, 512, 512, 76);
            let h = 0.45 * uneven + 0.4 * fine + 0.1 * grit2;
            let a = 0.93 + 0.04 * uneven + 0.03 * stipple;
            // Stipple tops are a touch glossier than the hollows. (The
            // stipple's cells are 1.6 cm: at full strength they read as
            // specks from across the room, `rough_check` grain. The sheen's
            // fine part is the sub-centimetre grit; roller bands and the
            // uneven coat are the slow part.)
            let r = 0.70 - 0.06 * (stipple - 0.5) - 0.08 * (grit - 0.5) + 0.12 * (band - 0.5) + 0.12 * (uneven - 0.5);
            (h, a, r.clamp(0.6, 0.82), 0.0)
        }
        Material::Marble => {
            let t = 2.0 * u + v + 1.8 * fbm(u, v, 3, 3, 5, 81);
            let vein = (1.0 - (PI * t).sin().abs()).powf(14.0);
            let t2 = u - 2.0 * v + 1.2 * fbm(u, v, 4, 4, 4, 82);
            let vein2 = (1.0 - (PI * 2.0 * t2).sin().abs()).powf(30.0);
            let cloud = fbm(u, v, 4, 4, 4, 83);
            let a = (0.9 + 0.1 * cloud - 0.42 * vein - 0.22 * vein2).max(0.0);
            // Polished; the softer veins take a little less polish.
            let r = 0.08 + 0.05 * cloud + 0.09 * vein + 0.04 * vein2;
            (0.5 - 0.3 * vein - 0.15 * vein2, a, r, 0.0)
        }
        Material::PlasticGlossy => {
            // Moulded gloss with fingerprints and fine handling scratches.
            let n = fbm(u, v, 16, 16, 3, 91);
            let smudge = smooth(0.42, 0.64, fbm(u, v, 3, 3, 4, 92));
            let scratch = smooth(0.95, 0.99, vnoise(u, v, 5, 224, 93));
            (n - 0.3 * scratch, 0.96 + 0.04 * n, 0.11 + 0.04 * n + 0.08 * smudge + 0.05 * scratch, 0.0)
        }
        Material::Rubber => {
            let n0 = fbm(u, v, 48, 48, 2, 101);
            let low = fbm(u, v, 3, 3, 3, 102);
            let mid = fbm(u, v, 8, 8, 2, 103);
            let n = 0.2 * n0 + 0.45 * mid + 0.4 * low;
            // (Handled / sun-faded areas: the slow part.)
            (n, 0.9 + 0.1 * low, 0.78 + 0.10 * n0 + 0.10 * (low - 0.5), 0.0)
        }
        Material::GlassFrosted => {
            let n = fbm(u, v, 64, 64, 3, 111);
            // Uneven etching / handled patches.
            let patch = fbm(u, v, 3, 3, 3, 112);
            (n, 0.96 + 0.04 * n, 0.38 + 0.16 * n + 0.16 * (patch - 0.5), 0.0)
        }
        Material::Carpet => {
            let (f1, _) = worley(u, v, 96, 121);
            let tuft = 1.0 - smooth(0.0, 0.6, f1);
            let low = fbm(u, v, 4, 4, 4, 122);
            let fibre = vnoise(u, v, 512, 512, 123);
            // Tufts gather in clumps and the pile lies in slow swirls.
            let (c1, _) = worley(u, v, 24, 124);
            let clump = 1.0 - smooth(0.0, 0.7, c1);
            let h = 0.25 * tuft + 0.1 * fibre + 0.55 * clump + 1.1 * low;
            let a = (0.66 + 0.2 * tuft + 0.1 * low) * (0.92 + 0.08 * fibre);
            // (Walked paths: the pile lies flat and shines a little.)
            (h, a, 0.9 + 0.08 * fibre - 0.04 * tuft * low + 0.10 * (low - 0.5), 0.0)
        }
        Material::Paper => {
            let fib = fbm(u, v, 32, 32, 4, 131);
            let low = fbm(u, v, 4, 4, 3, 132);
            (fib, 0.93 + 0.04 * fib + 0.03 * low, 0.74 + 0.12 * fib + 0.10 * (low - 0.5), 0.0)
        }
        // Reflective presets: nearly flat, low roughness, faint smudges so
        // the highlights are not perfectly clean.
        Material::Chrome => {
            let smudge = fbm(u, v, 4, 4, 3, 141);
            (0.5 + 0.1 * smudge, 0.97, 0.035 + 0.05 * smudge, 1.0)
        }
        Material::MetalPolished => {
            let s = 0.6 * vnoise(u, v, 2, 192, 151) + 0.4 * fbm(u, v, 4, 4, 3, 152);
            let smudge = fbm(u, v, 3, 3, 3, 153);
            (s, 0.92 + 0.06 * s, 0.11 + 0.07 * s + 0.10 * (smudge - 0.5), 1.0)
        }
        Material::Mirror => {
            let smudge = fbm(u, v, 3, 3, 3, 161);
            (0.5, 0.95, 0.015 + 0.035 * smudge, 1.0)
        }
        Material::GlassClear => {
            let smudge = fbm(u, v, 4, 4, 3, 171);
            (0.5 + 0.05 * smudge, 0.98, 0.025 + 0.045 * smudge, 0.0)
        }
        Material::CeramicGlossy => {
            // Glaze over a slightly uneven body (the clear coat's own
            // highlight is in the shader); specks dull it a little.
            let body = fbm(u, v, 6, 6, 4, 181);
            let speck = smooth(0.82, 0.95, vnoise(u, v, 96, 96, 182));
            let smudge = fbm(u, v, 2, 2, 3, 183);
            (0.5 * body, 0.95 - 0.05 * speck + 0.04 * body, 0.07 + 0.06 * body + 0.03 * speck + 0.08 * (smudge - 0.5), 0.0)
        }
        Material::Sheer => {
            // Voile: a fine open plain weave. Thin threads with gaps
            // between them (the gaps are what lets light through), a few
            // thicker threads (slubs) and a slow drift of how dense the
            // weave is, which is what reads from across a room.
            let n = 96.0;
            let (cu, cv) = (u * n, v * n);
            let (iu, iv) = (cu.floor() as i64, cv.floor() as i64);
            let (fu, fv) = (cu - cu.floor(), cv - cv.floor());
            // Each thread is a ridge across its cell; warp and weft cross.
            let thick_u = 0.55 + 0.25 * rand01(wrap(iu as f32, 96), 0, 201);
            let thick_v = 0.55 + 0.25 * rand01(0, wrap(iv as f32, 96), 202);
            let warp = (1.0 - ((fu - 0.5).abs() * 2.0 / thick_u).min(1.0)).powf(0.7);
            let weft = (1.0 - ((fv - 0.5).abs() * 2.0 / thick_v).min(1.0)).powf(0.7);
            let over = (iu + iv).rem_euclid(2) == 0;
            let thread = if over { warp.max(weft * 0.8) } else { weft.max(warp * 0.8) };
            let drift = fbm(u, v, 3, 3, 3, 203);
            let fuzz = vnoise(u, v, 256, 256, 204);
            let h = 0.75 * thread + 0.15 * drift + 0.1 * fuzz;
            // (Bright overall: the tint is the part's `color`.)
            let a = (0.86 + 0.12 * thread) * (0.95 + 0.05 * drift);
            let r = 0.82 - 0.10 * thread + 0.04 * fuzz + 0.14 * (drift - 0.5);
            (h, a, r.clamp(0.68, 0.9), 0.0)
        }
        Material::Lacquer => {
            // Painted wood: faint grain under the paint, hand smudges.
            let warp = fbm(u, v, 3, 2, 3, 191);
            let ring = 0.5 + 0.5 * (TAU * (v * 5.0 + warp * 1.6)).sin();
            let smudge = smooth(0.4, 0.62, fbm(u, v, 3, 3, 4, 192));
            (0.3 * ring + 0.2 * warp, 0.94 + 0.04 * warp, 0.16 + 0.04 * ring + 0.09 * smudge, 0.0)
        }
    }
}

/// The height field (0..1, rows of `size`) the normal map of `material`
/// is made from, and the slope per unit height per texel it is scaled by
/// (see `generate`). For `crate::normal_audit`.
pub fn height_field(material: Material, size: u32) -> (Vec<f32>, f32) {
    let n = size.max(1) as usize;
    let mut h = Vec::with_capacity(n * n);
    for y in 0..n {
        for x in 0..n {
            h.push(sample(material, (x as f32 + 0.5) / n as f32, (y as f32 + 0.5) / n as f32).0);
        }
    }
    (h, material.bump() * n as f32 / SIZE as f32)
}

/// The three maps of `material` at `size` x `size`, RGBA8: (base sRGB,
/// metallic-roughness, normal).
pub fn generate(material: Material, size: u32) -> (Vec<u8>, Vec<u8>, Vec<u8>) {
    let n = size.max(1) as usize;
    // Height, albedo, roughness, metallic per texel; rows in parallel.
    let mut fields = vec![[0.0f32; 4]; n * n];
    let threads = std::thread::available_parallelism().map(|t| t.get()).unwrap_or(4).clamp(1, 16);
    let rows_per = n.div_ceil(threads);
    std::thread::scope(|s| {
        for (chunk, rows) in fields.chunks_mut(rows_per * n).enumerate() {
            s.spawn(move || {
                for (i, texel) in rows.iter_mut().enumerate() {
                    let (x, y) = (i % n, chunk * rows_per + i / n);
                    let (u, v) = ((x as f32 + 0.5) / n as f32, (y as f32 + 0.5) / n as f32);
                    let (h, a, r, m) = sample(material, u, v);
                    *texel = [h, a, r, m];
                }
            });
        }
    });
    let srgb = |c: f32| (c.clamp(0.0, 1.0).powf(1.0 / 2.2) * 255.0 + 0.5) as u8;
    let lin = |c: f32| (c.clamp(0.0, 1.0) * 255.0 + 0.5) as u8;
    let mut base = Vec::with_capacity(n * n * 4);
    let mut mr = Vec::with_capacity(n * n * 4);
    let mut normal = Vec::with_capacity(n * n * 4);
    // `bump` is per texel at SIZE: a bigger map has smaller height steps
    // per texel, so the slope is scaled up to keep the same relief.
    let bump = material.bump() * n as f32 / SIZE as f32;
    let h = |x: usize, y: usize| fields[(y % n) * n + (x % n)][0];
    for y in 0..n {
        for x in 0..n {
            let [_, a, r, m] = fields[y * n + x];
            let g = srgb(a);
            base.extend_from_slice(&[g, g, g, 255]);
            mr.extend_from_slice(&[255, lin(r), lin(m), 255]);
            // Central differences, wrapping, so the normal map tiles too.
            let dx = (h(x + 1, y) - h(x + n - 1, y)) * 0.5 * bump;
            let dy = (h(x, y + 1) - h(x, y + n - 1)) * 0.5 * bump;
            let len = (dx * dx + dy * dy + 1.0).sqrt();
            let enc = |c: f32| ((c * 0.5 + 0.5).clamp(0.0, 1.0) * 255.0 + 0.5) as u8;
            // glTF: +Y of the normal map is towards +v going up the image.
            normal.extend_from_slice(&[enc(-dx / len), enc(dy / len), enc(1.0 / len), 255]);
        }
    }
    (base, mr, normal)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn textured() -> impl Iterator<Item = Material> {
        Material::ALL.into_iter().filter(|m| !m.is_plain())
    }

    #[test]
    fn names_round_trip_through_json() {
        for m in Material::ALL {
            let text = serde_json::to_string(&m).unwrap();
            assert_eq!(text, format!("\"{}\"", m.id()));
            assert_eq!(serde_json::from_str::<Material>(&text).unwrap(), m);
        }
        assert!(serde_json::from_str::<Material>("\"velvet\"").is_err());
    }

    #[test]
    fn generators_are_deterministic() {
        for m in textured() {
            assert_eq!(generate(m, 32), generate(m, 32), "{}", m.id());
        }
    }

    #[test]
    fn samples_repeat_one_tile_over() {
        for m in textured() {
            for i in 0..40 {
                let (u, v) = (i as f32 * 0.137 % 1.0, i as f32 * 0.291 % 1.0);
                let a = sample(m, u, v);
                for b in [sample(m, u + 1.0, v), sample(m, u, v + 1.0), sample(m, u - 1.0, v - 1.0)] {
                    let d = (a.0 - b.0).abs() + (a.1 - b.1).abs() + (a.2 - b.2).abs();
                    assert!(d < 2e-3, "{} at ({u}, {v}): {a:?} vs {b:?}", m.id());
                }
            }
        }
    }

    #[test]
    fn maps_have_no_seam_at_the_edge() {
        let n = 128usize;
        for m in textured() {
            let (base, mr, _) = generate(m, n as u32);
            for map in [&base, &mr] {
                let px = |x: usize, y: usize, c: usize| map[(y * n + x) * 4 + c] as f32;
                let (mut seam, mut inner) = (0.0, 0.0);
                for y in 0..n {
                    for c in 0..3 {
                        seam += (px(0, y, c) - px(n - 1, y, c)).abs() + (px(y, 0, c) - px(y, n - 1, c)).abs();
                        inner += (px(n / 2, y, c) - px(n / 2 - 1, y, c)).abs() + (px(y, n / 2, c) - px(y, n / 2 - 1, c)).abs();
                    }
                }
                assert!(seam <= inner * 2.0 + 3.0 * n as f32, "{}: seam {seam} vs inner {inner}", m.id());
            }
        }
    }

    #[test]
    fn maps_are_in_range_and_normals_point_out() {
        for m in textured() {
            let (base, mr, normal) = generate(m, 64);
            assert_eq!(base.len(), 64 * 64 * 4);
            let mean = base.chunks(4).map(|p| p[0] as f32).sum::<f32>() / (64.0 * 64.0);
            assert!(mean > 150.0, "{} too dark a multiplier: {mean}", m.id());
            for p in normal.chunks(4) {
                assert!(p[2] >= 128, "{}: normal points inward", m.id());
            }
            let metal = mr.chunks(4).all(|p| p[2] == 255);
            let metals = [Material::MetalBrushed, Material::Chrome, Material::MetalPolished, Material::Mirror];
            assert_eq!(metal, metals.contains(&m), "{}", m.id());
        }
    }

    #[test]
    fn textured_props_carry_their_maps_into_the_model() {
        let prop: crate::feature::Prop = serde_json::from_str(
            r##"{"id":"t","parts":[
                {"shape":"box","size":[1.2,0.04,0.6],"color":"#C8925A","material":"wood"},
                {"shape":"cylinder","size":[0.05,0.7,0.05],"pos":[0.5,-0.35,0],"material":"wood","texture_scale":2},
                {"shape":"sphere","size":[0.2,0.2,0.2],"material":"glass_frosted"},
                {"shape":"box","size":[0.1,0.1,0.1]}]}"##,
        )
        .unwrap();
        let started = std::time::Instant::now();
        let groups = crate::feature::prop_groups(&prop);
        let first_ms = started.elapsed().as_secs_f64() * 1000.0;
        let started = std::time::Instant::now();
        let groups2 = crate::feature::prop_groups(&prop);
        let again_ms = started.elapsed().as_secs_f64() * 1000.0;
        assert_eq!(groups, groups2, "deterministic");
        let started = std::time::Instant::now();
        let model = crate::feature::group_model(&groups[0].1, "t").unwrap();
        let model_ms = started.elapsed().as_secs_f64() * 1000.0;
        // Two materials, three maps each; wood shared by both wooden parts.
        assert_eq!(model.images.len(), 6);
        assert!(model.images.iter().all(|i| i.name.starts_with(NAME_PREFIX) && i.range.is_some()));
        let wood = &model.materials[0];
        assert!(wood.base_tex.is_some() && wood.pbr.normal_tex.is_some() && wood.pbr.metallic_roughness_tex.is_some());
        assert_eq!(wood.base_tex.unwrap().texture, model.materials[1].base_tex.unwrap().texture);
        assert_eq!(model.materials[2].alpha_mode, crate::vrm::AlphaMode::Blend);
        assert!(model.materials[3].base_tex.is_none(), "plain stays plain");
        println!("glb {first_ms:.1} ms first (generating), {again_ms:.1} ms cached, model {model_ms:.1} ms, {} KB",
            groups[0].1.len() / 1024);
    }

    #[test]
    #[ignore]
    fn cost_of_every_set() {
        let started = std::time::Instant::now();
        for m in textured() {
            let s = set(m, m.texture_size()).unwrap();
            let png: usize = s.pngs().iter().map(|p| p.1.len()).sum();
            println!("{:15} {:5} {:6.1} ms {:5} KB png", m.id(), s.size, s.made_ms, png / 1024);
        }
        println!("all: {:.0} ms, GPU {:.1} MB", started.elapsed().as_secs_f64() * 1000.0, cached_bytes().1 as f64 / 1048576.0);
    }

    #[test]
    fn part_colours_stay_in_the_albedo_range() {
        // What the albedo view shows: gamma 2.2 to linear, linear to sRGB.
        let shown = |c: f32| {
            let l = c.powf(2.2);
            if l <= 0.0031308 { l * 12.92 } else { 1.055 * l.powf(1.0 / 2.4) - 0.055 }
        };
        let y = |c: [f32; 3]| {
            let l = c.map(|v| v.powf(2.2));
            let y = 0.2126 * l[0] + 0.7152 * l[1] + 0.0722 * l[2];
            (if y <= 0.0031308 { y * 12.92 } else { 1.055 * y.powf(1.0 / 2.4) - 0.055 }) * 255.0
        };
        let white = albedo_in_range([1.0, 1.0, 1.0], Material::Plain, 0.0);
        assert!(white.iter().all(|&c| (shown(c) * 255.0 - 240.0).abs() < 0.5), "{white:?}");
        let black = albedo_in_range([0.04, 0.04, 0.045], Material::Rubber, 0.0);
        let rubber_low = set(Material::Rubber, SIZE).unwrap().base_low;
        assert!(y(black.map(|c| c * rubber_low.powf(1.0 / 2.2))) >= 29.5, "{black:?}");
        let navy = albedo_in_range([0.02, 0.03, 0.2], Material::Plain, 0.0);
        assert!(y(navy) >= 29.5 && navy[2] > navy[0] * 3.0, "{navy:?}");
        let mid = [0.65, 0.53, 0.41];
        assert_eq!(albedo_in_range(mid, Material::Wood, 0.0), mid, "in range: untouched");
        for (m, metallic) in [(Material::Chrome, 0.0), (Material::Plain, 1.0), (Material::GlassClear, 0.0)] {
            assert_eq!(albedo_in_range([1.0, 1.0, 1.0], m, metallic), [1.0, 1.0, 1.0], "{}", m.id());
        }
    }

    /// Each preset's roughness sits in the range of the real surface and
    /// varies inside it (not one flat value).
    #[test]
    fn roughness_is_plausible_and_varies() {
        let expect = [
            (Material::Wood, 0.24, 0.5, 0.05),
            (Material::WoodDark, 0.14, 0.4, 0.08),
            (Material::Lacquer, 0.12, 0.32, 0.06),
            (Material::Leather, 0.33, 0.6, 0.1),
            (Material::Fabric, 0.75, 0.97, 0.03),
            (Material::Plaster, 0.58, 0.82, 0.1),
            (Material::MetalBrushed, 0.2, 0.45, 0.06),
            (Material::MetalPainted, 0.3, 0.5, 0.06),
            (Material::PlasticGlossy, 0.08, 0.27, 0.06),
            (Material::Rubber, 0.72, 0.92, 0.04),
            (Material::CeramicGlossy, 0.04, 0.18, 0.02),
            (Material::Concrete, 0.66, 0.94, 0.1),
            (Material::Paper, 0.7, 0.9, 0.04),
        ];
        for (m, lo, hi, spread) in expect {
            let (_, mr, _) = generate(m, 128);
            let mut r: Vec<f32> = mr.chunks(4).map(|p| p[1] as f32 / 255.0).collect();
            r.sort_by(|a, b| a.total_cmp(b));
            let (p2, p98) = (r[r.len() / 50], r[r.len() - 1 - r.len() / 50]);
            assert!(r[0] >= lo && r[r.len() - 1] <= hi, "{}: {}..{} outside {lo}..{hi}", m.id(), r[0], r[r.len() - 1]);
            assert!(p98 - p2 >= spread, "{}: only {p2}..{p98}", m.id());
        }
    }

    #[test]
    fn sets_are_cached_and_encoded() {
        let a = set(Material::Paper, 16).unwrap();
        let b = set(Material::Paper, 16).unwrap();
        assert!(Arc::ptr_eq(&a, &b));
        assert!(set(Material::Plain, 16).is_none());
        for (_, png) in a.pngs() {
            assert_eq!(&png[1..4], b"PNG");
            let img = image::load_from_memory(png).unwrap();
            assert_eq!((img.width(), img.height()), (16, 16));
        }
    }
}
