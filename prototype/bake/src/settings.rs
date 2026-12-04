//! What a bake depends on, and the key that identifies its result.

use glam::Vec3;

/// The main light (sun): a directional light with a small angular size, so
/// its baked shadows have soft edges.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct SunLight {
    /// Direction the light travels (from the sun into the scene), like a
    /// glTF light's -Z and `pbr::PunctualLight::direction`.
    pub direction: Vec3,
    /// Linear RGB.
    pub color: Vec3,
    /// Illuminance on a surface facing the sun, in the scene's light units
    /// (yugodo uses 1.0; KHR_lights_punctual uses lux).
    pub illuminance: f32,
    /// Angular radius in radians (the real sun: 0.0047).
    pub angular_radius: f32,
}

impl Default for SunLight {
    fn default() -> Self {
        SunLight {
            direction: -Vec3::new(0.35, 0.75, 0.55).normalize(),
            color: Vec3::ONE,
            illuminance: 1.0,
            angular_radius: 0.01,
        }
    }
}

/// Which hardware path to use.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Backend {
    /// GPU ray query when the device has it, otherwise the CPU.
    Auto,
    /// GPU ray query only (error when unavailable).
    Gpu,
    /// CPU path tracer (BVH), no GPU needed.
    Cpu,
}

/// Everything that changes the baked result. The cache key hashes all of
/// it except `backend`, so a GPU bake and a CPU bake of the same settings
/// share one cache entry.
#[derive(Clone, Debug, PartialEq)]
pub struct BakeSettings {
    /// The main light. `None`: no sun (night, or a closed room lit only by
    /// the scene's own lights and emissive surfaces).
    pub sun: Option<SunLight>,
    /// Procedural sky and its illuminance, exactly as `pbr` builds its
    /// environment (the ground below the horizon included). `None`: black.
    pub sky: Option<pbr::EnvironmentSettings>,
    /// Bake the file's KHR_lights_punctual lights (point, spot, directional).
    pub scene_lights: bool,
    /// Multiplies the file's lights (yugodo: 1/300, its sun is 1 where
    /// the files' lamps are in candela for interiors of about 300 lux).
    pub scene_light_scale: f32,
    /// Emissive surfaces light their surroundings.
    pub emissive_lights: bool,
    /// Lightmap resolution target, texels per meter.
    pub texels_per_meter: f32,
    /// Largest atlas edge; the resolution drops until everything fits.
    pub max_atlas_size: u32,
    /// Gutter around every chart, in texels (filled by dilation).
    pub padding: u32,
    /// Gather rays per texel in the final pass (earlier bounce passes use a
    /// quarter, at least 16).
    pub samples: u32,
    /// Gather passes: 1 = direct light and sky only, 2 = plus one
    /// interreflection, 3 = two, ...
    pub bounces: u32,
    /// Edge-aware filtering of the indirect light, and light filtering of
    /// the direct light.
    pub denoise: bool,
    /// Probe grid spacing in meters (raised when the grid would exceed
    /// `max_probes`).
    pub probe_spacing: f32,
    pub max_probes: u32,
    /// Rays per probe.
    pub probe_rays: u32,
    /// Which hardware to bake on; not part of the cache key.
    pub backend: Backend,
    /// Point and spot lights besides the file's, in the scene's space and
    /// final units (not scaled by `scene_light_scale`): a viewer's own lamps
    /// (yugodo's feature-prop lamps).
    pub lights: Vec<crate::lights::Light>,
    /// The probes take the point and spot lights' direct light too. Off
    /// when a renderer lights everything with those lamps live and wants
    /// the probes to hold the indirect light only (their bounce stays).
    pub probe_direct_lights: bool,
    /// Largest radiance one probe ray counts (rgb scaled down to it; 0: no
    /// limit). Small, very bright emitters otherwise turn into fireflies,
    /// probe-sized blotches.
    pub probe_ray_clamp: f32,
    /// Where the lightmap keeps `texels_per_meter`: meshes centred outside
    /// this box get `outside_detail` times that (a city around a room
    /// would otherwise take the atlas and leave the room's 12 mm floor
    /// planks without texels). `None`: everything alike.
    pub detail_box: Option<(Vec3, Vec3)>,
    pub outside_detail: f32,
}

impl Default for BakeSettings {
    fn default() -> Self {
        let sun = SunLight::default();
        BakeSettings {
            sun: Some(sun),
            sky: Some(pbr::EnvironmentSettings {
                sky: pbr::SkyParams::default().with_sun_from_light(sun.direction),
                sky_illuminance: 0.3 * sun.illuminance,
                sun_illuminance: sun.illuminance,
            }),
            scene_lights: true,
            scene_light_scale: 1.0,
            emissive_lights: true,
            texels_per_meter: 40.0,
            max_atlas_size: 4096,
            padding: 2,
            samples: 512,
            bounces: 3,
            denoise: true,
            probe_spacing: 0.5,
            max_probes: 32_768,
            probe_rays: 1024,
            backend: Backend::Auto,
            lights: Vec::new(),
            probe_direct_lights: true,
            probe_ray_clamp: 0.0,
            detail_box: None,
            outside_detail: 1.0,
        }
    }
}

impl BakeSettings {
    /// Same sun and sky as `pbr` would use for this main light: the sky's
    /// sun follows the light, the sky illuminance is `ambient` x the sun.
    pub fn with_sun(mut self, sun: SunLight, ambient: f32) -> BakeSettings {
        self.sun = Some(sun);
        self.sky = Some(pbr::EnvironmentSettings {
            sky: self
                .sky
                .map(|s| s.sky)
                .unwrap_or_default()
                .with_sun_from_light(sun.direction),
            sky_illuminance: ambient * sun.illuminance,
            sun_illuminance: sun.illuminance,
        });
        self
    }

    /// Settings for a quick preview bake (fewer rays, lower resolution).
    pub fn draft(mut self) -> BakeSettings {
        self.samples = 64;
        self.bounces = 2;
        self.texels_per_meter = self.texels_per_meter.min(10.0);
        self.probe_rays = 256;
        self
    }

    /// Feeds every field that changes the result into `h`.
    pub fn hash_into(&self, h: &mut Fnv) {
        let f = |h: &mut Fnv, v: f32| h.write(&v.to_bits().to_le_bytes());
        let v3 = |h: &mut Fnv, v: Vec3| {
            for c in v.to_array() {
                h.write(&c.to_bits().to_le_bytes());
            }
        };
        match &self.sun {
            Some(s) => {
                h.write(b"sun");
                v3(h, s.direction);
                v3(h, s.color);
                f(h, s.illuminance);
                f(h, s.angular_radius);
            }
            None => h.write(b"nosun"),
        }
        match &self.sky {
            Some(e) => {
                h.write(b"sky");
                let s = &e.sky;
                v3(h, s.sun_direction);
                for v in [
                    s.turbidity,
                    s.rayleigh,
                    s.mie_coefficient,
                    s.mie_directional_g,
                    s.sun_distance,
                ] {
                    f(h, v);
                }
                v3(h, s.ground_albedo);
                f(h, e.sky_illuminance);
                f(h, e.sun_illuminance);
            }
            None => h.write(b"nosky"),
        }
        h.write(&[
            self.scene_lights as u8,
            self.emissive_lights as u8,
            self.denoise as u8,
        ]);
        // Only when changed, so keys made before this setting stay valid.
        if self.scene_light_scale != 1.0 {
            h.write(b"light scale");
            f(h, self.scene_light_scale);
        }
        // Only when used, so keys made before these settings stay valid.
        if !self.lights.is_empty() {
            h.write(b"extra lights");
            for l in &self.lights {
                v3(h, l.position);
                v3(h, l.direction);
                v3(h, l.color);
                f(h, l.range.unwrap_or(-1.0));
                let (a, b) = l.cone.unwrap_or((-2.0, -3.0));
                f(h, a);
                f(h, b);
                f(h, l.clearance);
            }
        }
        if let Some((lo, hi)) = self.detail_box {
            h.write(b"detail box");
            v3(h, lo);
            v3(h, hi);
            f(h, self.outside_detail);
        }
        if self.probe_ray_clamp > 0.0 {
            h.write(b"probe ray clamp");
            f(h, self.probe_ray_clamp);
        }
        if !self.probe_direct_lights {
            h.write(b"probes indirect only");
        }
        f(h, self.texels_per_meter);
        f(h, self.probe_spacing);
        for v in [
            self.max_atlas_size,
            self.padding,
            self.samples,
            self.bounces,
            self.max_probes,
            self.probe_rays,
        ] {
            h.write(&v.to_le_bytes());
        }
    }
}

/// 64-bit FNV-1a: stable across Rust versions and machines (unlike
/// `DefaultHasher`), which a cache file name needs.
#[derive(Clone, Copy, Debug)]
pub struct Fnv(pub u64);

impl Default for Fnv {
    fn default() -> Self {
        Fnv(0xcbf2_9ce4_8422_2325)
    }
}

impl Fnv {
    pub fn write(&mut self, bytes: &[u8]) {
        for &b in bytes {
            self.0 ^= b as u64;
            self.0 = self.0.wrapping_mul(0x0000_0100_0000_01b3);
        }
    }

    pub fn finish(self) -> u64 {
        self.0
    }
}
