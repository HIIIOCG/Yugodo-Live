//! Shadows of the main light (the sun): two orthographic shadow maps.
//!
//! - **Static map** (`STATIC_SIZE`²): the scene's opaque and cut-out
//!   geometry, around a region of interest (the characters). Drawn only
//!   when the light, the scene or its placement changes, or the region
//!   moves more than a quarter of its radius ([`ShadowMaps::static_dirty`]).
//! - **Dynamic map** (`DYNAMIC_SIZE`²): fitted tightly around the
//!   characters, redrawn every frame by the viewer with only them (their
//!   self-shadowing and their shadows on the floor).
//!
//! A receiver takes the darker of the two ([`SHADING_WGSL`]'s
//! `shadow_visibility`): scene on scene, scene on characters, characters on
//! the scene and on themselves. Filtering is PCF over a rotated Poisson
//! disc; acne and peter-panning are kept down with a slope-scaled depth bias
//! in the caster pipelines plus a normal offset of about one texel at the
//! receiver, which needs only a small constant bias.
//!
//! [`SHADING_WGSL`]: crate::SHADING_WGSL

use bytemuck::{Pod, Zeroable};
use glam::{Mat4, Vec3, Vec4};

pub const SHADOW_FORMAT: wgpu::TextureFormat = wgpu::TextureFormat::Depth32Float;
/// Size of the static (scene) map.
pub const STATIC_SIZE: u32 = 4096;
/// Size of the dynamic (characters) map. 4096² (64 MB): with the map
/// fitted to what the camera sees of the characters ([`visible_fit`]), a
/// face close-up gets texels finer than its pixels.
pub const DYNAMIC_SIZE: u32 = 4096;

/// How soft the shadows are and whether they are drawn.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ShadowSettings {
    pub enabled: bool,
    /// PCF radius in texels of the dynamic map (the static map's radius
    /// follows in world units).
    pub softness: f32,
    /// Radius (metres) of the static map's region around the characters.
    pub static_radius: f32,
    /// Whether the scene's shell (walls, ceiling, floor, terrain; see
    /// [`crate::renderer::is_shell`]) casts. Off by default, so a room's
    /// ceiling does not put everything inside in shadow.
    pub shell_casts: bool,
}

impl Default for ShadowSettings {
    fn default() -> Self {
        ShadowSettings { enabled: true, softness: 2.0, static_radius: 20.0, shell_casts: false }
    }
}

/// `Shadow` in the shared WGSL.
#[repr(C)]
#[derive(Clone, Copy, Pod, Zeroable, Debug, PartialEq)]
pub struct ShadowUniform {
    pub static_view_proj: [[f32; 4]; 4],
    pub dynamic_view_proj: [[f32; 4]; 4],
    /// x: world size of a static texel, y: of a dynamic texel, z: PCF
    /// radius in dynamic texels, w: 1 when shadows are on.
    pub params: [f32; 4],
    /// xyz: unit vector towards the light.
    pub towards_light: [f32; 4],
    /// Ray-traced scene shadows ([`SUN_RAY_WGSL`]): x rays per pixel (0 =
    /// the static map), y tangent of the sun's angular radius (soft edge), z
    /// instance mask of the casters (1 = props, 3 = props and the shell),
    /// w below 0: the static map holds a whole city (yugodo; slightly
    /// wider PCF for its coarser texels).
    ///
    /// [`SUN_RAY_WGSL`]: crate::shadow::SUN_RAY_WGSL
    pub rays: [f32; 4],
    /// Sheer cloth in the acceleration structure (yugodo's `material:
    /// "sheer"`): x its instance mask (0: none), y tangent of the angle it
    /// spreads the light that passes, z how much passes (0-1).
    pub sheer: [f32; 4],
}

/// `sun_visibility(world, n, pixel)` from the shadow maps. Expects the
/// bindings `shadow`, `shadow_static`, `shadow_dynamic`, `shadow_sampler`
/// in the including module.
pub const SUN_MAP_WGSL: &str = include_str!("shaders/sun_map.wgsl");

/// `sun_visibility(world, n, pixel)` with ray-traced scene shadows when
/// `shadow.rays.x > 0` (the characters stay on their map), else the maps.
/// Expects the same bindings plus `scene_accel: acceleration_structure`, and
/// the module must start with `enable wgpu_ray_query;`.
pub const SUN_RAY_WGSL: &str = include_str!("shaders/sun_ray.wgsl");

/// Rays per pixel and the sun's size for ray-traced scene shadows.
pub fn with_rays(mut uniform: ShadowUniform, rays: u32, sun_radius_degrees: f32, shell_casts: bool) -> ShadowUniform {
    uniform.rays = [rays as f32, sun_radius_degrees.to_radians().tan(), if shell_casts { 3.0 } else { 1.0 }, 0.0];
    uniform
}

/// An orthographic light view around a sphere: (view-projection, world
/// size of one texel). Depth covers `depth_min..depth_max` along the light
/// (distances from `center`, negative towards the light), so casters
/// outside the sphere but between it and the light still cast.
pub fn light_view_proj(towards_light: Vec3, center: Vec3, radius: f32, depth: (f32, f32), size: u32) -> (Mat4, f32) {
    let dir = towards_light.normalize_or(Vec3::Y);
    let up = if dir.y.abs() > 0.99 { Vec3::Z } else { Vec3::Y };
    let radius = radius.max(0.01);
    let texel = 2.0 * radius / size as f32;
    // Snap the centre to the texel grid in light space, so the map does not
    // shimmer when the region moves.
    let rotation = glam::camera::rh::view::look_at_mat4(Vec3::ZERO, -dir, up);
    let local = rotation.transform_point3(center);
    let snapped = Vec3::new((local.x / texel).floor() * texel, (local.y / texel).floor() * texel, local.z);
    let center = rotation.inverse().transform_point3(snapped);
    let (near, far) = (depth.0.min(-radius), depth.1.max(radius));
    let eye = center + dir * (-near + 1.0);
    let view = glam::camera::rh::view::look_at_mat4(eye, center, up);
    let proj = glam::camera::rh::proj::directx::orthographic(-radius, radius, -radius, radius, 0.0, far - near + 2.0);
    (proj * view, texel)
}

/// Holds a shadow map's sphere still while what it must cover moves inside
/// it. Refitting every frame to a box that breathes with the characters'
/// arms changes the texel size each frame (shadow edges crawl on still
/// walls and floors) and moves the map's edge (shadows near it pop on and
/// off). The held sphere has some margin and a radius on a 0.25 m grid; it
/// is refitted only when the wanted sphere leaves it or it grows much too
/// big for it.
#[derive(Clone, Copy, Debug, Default)]
pub struct StableFit {
    held: Option<(Vec3, f32)>,
}

impl StableFit {
    /// The sphere to use for a wanted sphere (`center`, `radius`).
    pub fn fit(&mut self, center: Vec3, radius: f32) -> (Vec3, f32) {
        if !center.is_finite() || !radius.is_finite() {
            return (center, radius);
        }
        if let Some((held_center, held_radius)) = self.held {
            if held_center.distance(center) + radius <= held_radius && held_radius <= radius * 1.8 + 0.5 {
                return (held_center, held_radius);
            }
        }
        let held_radius = ((radius * 1.3) / 0.25).ceil() * 0.25;
        self.held = Some((center, held_radius));
        (center, held_radius)
    }
}

impl StableFit {
    /// Like [`StableFit::fit`], for a region that follows the camera's zoom
    /// ([`visible_fit`]): the held half-size is on a ×1.2 grid (from 5 cm), and
    /// is kept while the wanted square stays inside it and the held one is at
    /// most 1.6× too big. Zooming in or out then changes the texel size in a
    /// few steps, not every frame (shadow edges would crawl).
    pub fn fit_zoom(&mut self, center: Vec3, radius: f32) -> (Vec3, f32) {
        if !center.is_finite() || !radius.is_finite() {
            return (center, radius);
        }
        if let Some((held_center, held_radius)) = self.held {
            if held_center.distance(center) + radius <= held_radius && held_radius <= radius * 1.6 {
                return (held_center, held_radius);
            }
        }
        const STEP: f32 = 1.2;
        const BASE: f32 = 0.05;
        let steps = ((radius.max(BASE) * 1.15 / BASE).ln() / STEP.ln()).ceil();
        let held_radius = BASE * STEP.powf(steps);
        self.held = Some((center, held_radius));
        (center, held_radius)
    }
}

/// The square (in the light's view) that holds what the camera sees of a
/// box: the box clipped by the camera's frustum (`view_proj`: reverse-Z,
/// near plane at depth 1, as yugodo's camera), measured across the light
/// direction. Returns (centre, half-size) for [`light_view_proj`], or `None`
/// when none of the box is in view.
///
/// A caster and its shadow share the light-view position, so a map over the
/// visible casters holds every shadow they throw on what is on screen; what
/// is left out are shadows of off-screen parts on visible receivers outside
/// the square (lit there), which only a tight close-up can show.
pub fn visible_fit(towards_light: Vec3, view_proj: Mat4, min: Vec3, max: Vec3) -> Option<(Vec3, f32)> {
    let rows = [view_proj.row(0), view_proj.row(1), view_proj.row(2), view_proj.row(3)];
    // Inside where plane · (p, 1) >= 0: left, right, bottom, top, near.
    let planes = [rows[3] + rows[0], rows[3] - rows[0], rows[3] + rows[1], rows[3] - rows[1], rows[3] - rows[2]];
    let inside = |p: Vec3, plane: Vec4| plane.dot(p.extend(1.0));
    let corner = |i: usize| {
        Vec3::new(
            if i & 1 == 0 { min.x } else { max.x },
            if i & 2 == 0 { min.y } else { max.y },
            if i & 4 == 0 { min.z } else { max.z },
        )
    };
    // The six faces, each clipped by the planes (Sutherland–Hodgman).
    const FACES: [[usize; 4]; 6] = [[0, 1, 3, 2], [4, 5, 7, 6], [0, 1, 5, 4], [2, 3, 7, 6], [0, 2, 6, 4], [1, 3, 7, 5]];
    let mut points: Vec<Vec3> = Vec::new();
    for face in FACES {
        let mut poly: Vec<Vec3> = face.iter().map(|&i| corner(i)).collect();
        for plane in planes {
            let mut out = Vec::with_capacity(poly.len() + 2);
            for k in 0..poly.len() {
                let (a, b) = (poly[k], poly[(k + 1) % poly.len()]);
                let (da, db) = (inside(a, plane), inside(b, plane));
                if da >= 0.0 {
                    out.push(a);
                }
                if (da >= 0.0) != (db >= 0.0) {
                    out.push(a + (b - a) * (da / (da - db)));
                }
            }
            poly = out;
            if poly.is_empty() {
                break;
            }
        }
        points.extend(poly);
    }
    // The near plane's corners inside the box (the eye in it).
    let inverse = view_proj.inverse();
    for (x, y) in [(-1.0, -1.0), (1.0, -1.0), (-1.0, 1.0), (1.0, 1.0)] {
        let p = inverse.project_point3(Vec3::new(x, y, 1.0));
        if p.is_finite() && p.cmpge(min).all() && p.cmple(max).all() {
            points.push(p);
        }
    }
    if points.is_empty() {
        return None;
    }
    let dir = towards_light.normalize_or(Vec3::Y);
    let up = if dir.y.abs() > 0.99 { Vec3::Z } else { Vec3::Y };
    let rotation = glam::camera::rh::view::look_at_mat4(Vec3::ZERO, -dir, up);
    let (mut lo, mut hi) = (Vec3::splat(f32::INFINITY), Vec3::splat(f32::NEG_INFINITY));
    for p in &points {
        let l = rotation.transform_point3(*p);
        lo = lo.min(l);
        hi = hi.max(l);
    }
    let center = rotation.inverse().transform_point3((lo + hi) * 0.5);
    let half = ((hi.x - lo.x).max(hi.y - lo.y) * 0.5).max(0.01);
    Some((center, half))
}

/// Distances (min, max) of a box's corners along `towards_light` from
/// `center` (negative = towards the light), for [`light_view_proj`].
pub fn box_depth(towards_light: Vec3, center: Vec3, min: Vec3, max: Vec3) -> (f32, f32) {
    let dir = towards_light.normalize_or(Vec3::Y);
    let mut range = (f32::INFINITY, f32::NEG_INFINITY);
    for i in 0..8 {
        let corner = Vec3::new(
            if i & 1 == 0 { min.x } else { max.x },
            if i & 2 == 0 { min.y } else { max.y },
            if i & 4 == 0 { min.z } else { max.z },
        );
        // Along -dir (from the light into the scene).
        let d = (corner - center).dot(-dir);
        range = (range.0.min(d), range.1.max(d));
    }
    if range.0.is_finite() { range } else { (0.0, 0.0) }
}

/// What the static map was drawn for.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct StaticKey {
    pub towards_light: Vec3,
    pub center: Vec3,
    pub radius: f32,
    /// Changes when the scene or its placement changes.
    pub scene: u64,
}

/// Whether a static map drawn for `old` must be drawn again for `new`: a
/// different scene (or placement), light turned by more than 0.1°, another
/// radius, or the region moved more than a quarter of its radius.
pub fn needs_redraw(old: Option<&StaticKey>, new: &StaticKey) -> bool {
    match old {
        None => true,
        Some(old) => {
            old.scene != new.scene
                || old.towards_light.angle_between(new.towards_light) > 0.1_f32.to_radians()
                || (old.radius - new.radius).abs() > 1e-3
                || old.center.distance(new.center) > old.radius * 0.25
        }
    }
}

/// The two maps, their sampler and uniform.
pub struct ShadowMaps {
    pub static_view: wgpu::TextureView,
    pub dynamic_view: wgpu::TextureView,
    pub sampler: wgpu::Sampler,
    pub uniform: wgpu::Buffer,
    pub settings: ShadowSettings,
    /// Last values written to `uniform`.
    pub current: ShadowUniform,
    /// What the static map holds, `None` before it is first drawn.
    pub static_key: Option<StaticKey>,
}

impl ShadowMaps {
    pub fn new(device: &wgpu::Device) -> ShadowMaps {
        let map = |label: &str, size: u32| {
            device
                .create_texture(&wgpu::TextureDescriptor {
                    label: Some(label),
                    size: wgpu::Extent3d { width: size, height: size, depth_or_array_layers: 1 },
                    mip_level_count: 1,
                    sample_count: 1,
                    dimension: wgpu::TextureDimension::D2,
                    format: SHADOW_FORMAT,
                    usage: wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::TEXTURE_BINDING,
                    view_formats: &[],
                })
                .create_view(&Default::default())
        };
        let sampler = device.create_sampler(&wgpu::SamplerDescriptor {
            label: Some("shadow"),
            mag_filter: wgpu::FilterMode::Linear,
            min_filter: wgpu::FilterMode::Linear,
            compare: Some(wgpu::CompareFunction::LessEqual),
            ..Default::default()
        });
        let uniform = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("shadow"),
            size: size_of::<ShadowUniform>() as u64,
            usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        ShadowMaps {
            static_view: map("shadow static", STATIC_SIZE),
            dynamic_view: map("shadow dynamic", DYNAMIC_SIZE),
            sampler,
            uniform,
            settings: ShadowSettings::default(),
            current: ShadowUniform::zeroed(),
            static_key: None,
        }
    }

    /// Whether the static map must be drawn again for `key`.
    pub fn static_dirty(&self, key: &StaticKey) -> bool {
        needs_redraw(self.static_key.as_ref(), key)
    }

    /// The uniform written last asks for ray-traced scene shadows.
    pub fn traced(&self) -> bool {
        self.current.rays[0] > 0.5
    }

    /// Write the uniform (only when it changed).
    pub fn write(&mut self, queue: &wgpu::Queue, uniform: ShadowUniform) {
        if uniform != self.current {
            queue.write_buffer(&self.uniform, 0, bytemuck::bytes_of(&uniform));
            self.current = uniform;
        }
    }
}

/// The uniform for maps drawn with these views.
pub fn shadow_uniform(settings: &ShadowSettings, towards_light: Vec3, static_view: (Mat4, f32), dynamic_view: (Mat4, f32)) -> ShadowUniform {
    let dir = towards_light.normalize_or(Vec3::Y);
    ShadowUniform {
        static_view_proj: static_view.0.to_cols_array_2d(),
        dynamic_view_proj: dynamic_view.0.to_cols_array_2d(),
        params: [static_view.1, dynamic_view.1, settings.softness.max(0.0), f32::from(u8::from(settings.enabled))],
        towards_light: Vec4::from((dir, 0.0)).to_array(),
        rays: [0.0; 4],
        sheer: [0.0; 4],
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_stable_fit_holds_while_the_subject_moves_inside_it() {
        let mut fit = StableFit::default();
        let (c0, r0) = fit.fit(Vec3::new(0.0, 1.0, 0.0), 1.0);
        assert_eq!(r0, 1.5);
        // Arms swing, the box breathes a little: the same map.
        for (dx, r) in [(0.05, 1.02), (-0.1, 0.97), (0.2, 1.1)] {
            assert_eq!(fit.fit(Vec3::new(dx, 1.0, 0.0), r), (c0, r0));
        }
        // Walked off: refitted around the new place, still covering it.
        let (c1, r1) = fit.fit(Vec3::new(2.0, 1.0, 0.0), 1.0);
        assert!(c1 != c0 && r1 >= 1.0);
        // Shrunk a lot (one character left): refitted smaller.
        let (_, r2) = fit.fit(c1, 0.3);
        assert!(r2 < r1);
    }

    #[test]
    fn the_visible_fit_shrinks_to_what_the_camera_sees() {
        let towards = Vec3::new(0.3, 1.0, 0.5).normalize();
        let (min, max) = (Vec3::new(-0.3, 0.0, -0.2), Vec3::new(0.3, 1.6, 0.2));
        let proj = |eye: Vec3, target: Vec3| {
            let view = glam::camera::rh::view::look_at_mat4(eye, target, Vec3::Y);
            glam::camera::rh::proj::directx::perspective_infinite_reverse(30f32.to_radians(), 1.6, 0.05) * view
        };
        // Whole body in view: about the box.
        let (_, far) = visible_fit(towards, proj(Vec3::new(0.0, 0.9, 5.0), Vec3::new(0.0, 0.8, 0.0)), min, max).unwrap();
        // Face close-up: much smaller.
        let (_, near) = visible_fit(towards, proj(Vec3::new(0.0, 1.45, 0.7), Vec3::new(0.0, 1.45, 0.0)), min, max).unwrap();
        assert!(far > 0.6 && near < far * 0.6, "far {far} near {near}");
        // Looking away: nothing.
        assert!(visible_fit(towards, proj(Vec3::new(0.0, 1.0, 2.0), Vec3::new(0.0, 1.0, 5.0)), min, max).is_none());
        // The zoom hold: a step grid, kept while it fits.
        let mut fit = StableFit::default();
        let (c, r) = fit.fit_zoom(Vec3::ZERO, 0.3);
        assert!(r >= 0.3 * 1.15 - 1e-4);
        assert_eq!(fit.fit_zoom(Vec3::new(0.01, 0.0, 0.0), 0.29), (c, r));
        assert!(fit.fit_zoom(Vec3::ZERO, 0.1).1 < r);
    }

    #[test]
    fn the_light_view_covers_the_region_and_its_casters() {
        let towards = Vec3::new(0.3, 1.0, 0.2).normalize();
        let center = Vec3::new(1.0, 0.8, -2.0);
        let (vp, texel) = light_view_proj(towards, center, 3.0, (-10.0, 2.0), 2048);
        assert!((texel - 6.0 / 2048.0).abs() < 1e-6);
        // The centre lands near the middle, inside depth 0..1.
        let c = vp.project_point3(center);
        assert!(c.x.abs() < 0.01 && c.y.abs() < 0.01 && c.z > 0.0 && c.z < 1.0, "{c}");
        // A caster 8 m towards the light is still in front of the near plane.
        let caster = vp.project_point3(center + towards * 8.0);
        assert!(caster.z >= 0.0 && caster.z < c.z, "{caster}");
        // Something 2.9 m to the side is inside the map.
        let side = towards.cross(Vec3::Y).normalize() * 2.9;
        let s = vp.project_point3(center + side);
        assert!(s.x.abs() <= 1.0 && s.y.abs() <= 1.0, "{s}");
    }

    #[test]
    fn depth_range_of_a_box() {
        let (near, far) = box_depth(Vec3::Y, Vec3::ZERO, Vec3::new(-1.0, -2.0, -1.0), Vec3::new(1.0, 5.0, 1.0));
        // Along -Y from the centre: the top (y = 5) is 5 m towards the light.
        assert!((near + 5.0).abs() < 1e-5 && (far - 2.0).abs() < 1e-5, "{near} {far}");
    }

    #[test]
    fn static_map_redraws_only_when_needed() {
        let key = StaticKey { towards_light: Vec3::Y, center: Vec3::ZERO, radius: 20.0, scene: 1 };
        assert!(needs_redraw(None, &key));
        assert!(!needs_redraw(Some(&key), &key));
        assert!(!needs_redraw(Some(&key), &StaticKey { center: Vec3::new(3.0, 0.0, 0.0), ..key }), "small moves keep it");
        assert!(needs_redraw(Some(&key), &StaticKey { center: Vec3::new(6.0, 0.0, 0.0), ..key }));
        assert!(needs_redraw(Some(&key), &StaticKey { scene: 2, ..key }));
        assert!(needs_redraw(Some(&key), &StaticKey { towards_light: Vec3::new(0.1, 1.0, 0.0).normalize(), ..key }));
    }
}
