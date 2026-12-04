//! Baked global illumination of the feature props (the quality card's
//! "全域光照來源" = 烘焙, `fx::GiMode`): an irradiance volume.
//!
//! The room, its furniture and the city are feature props (generated GLBs),
//! not a scene file, and they stand still. Instead of tracing their bounced
//! light every frame (`rt_gi`, noisy and smeared while it accumulates), the
//! window bakes it once with `prototype/bake`'s path tracer and looks it up:
//!
//! - **What is baked**: every prop group that does not move (not held in a
//!   hand, not following a body turn like the swivel chair) placed where it
//!   stands, the sun and sky of the light card, every feature lamp (`light`)
//!   and every emissive part; three bounces through a lightmap of the props
//!   (denoised), then probes gather it: an *irradiance volume* of two grids,
//!   fine ([`FINE_SPACING`]) over the room around the origin, coarse over
//!   the city. Each probe keeps L1 irradiance SH and its visibility moments
//!   towards ±x, ±y, ±z (render/gi_volume.rs; leak-proof lookups as in DDGI).
//!   The probes leave out the lamps' direct light (the lamps light the
//!   picture live), and the sun's direct beam (the sun is live too, with its
//!   ray-traced or mapped shadows).
//! - **Why a volume, not lightmaps**: prop groups are rebuilt and merged
//!   when a feature changes, and characters, the cat, the crowd and the
//!   traffic need the same light; one volume serves all of them per pixel
//!   with the surface normal, with no UVs and no per-prop textures.
//! - **When**: on the bake's own thread and GPU device ([`bake::VolumeJob`]);
//!   again, after [`SETTLE`] without changes, when the props, their places,
//!   the lamps, the sun or the sky change. Until a new bake is done the old
//!   one stays; until the first, the real-time light is used.
//! - **Cache**: `cache/gi/<key>.gibake` next to the models folder (not in
//!   git), the newest [`CACHE_KEEP`] kept; the same room and light load in a
//!   fraction of a second.

use std::path::PathBuf;
use std::time::{Duration, Instant};

use glam::{Mat4, Vec3};

/// Spacing of the fine grid over the room, metres.
pub const FINE_SPACING: f32 = 0.15;
/// Most probes in the fine grid (spacing grows beyond).
pub const FINE_MAX: u32 = 160_000;
/// Wanted spacing of the coarse grid over everything, metres.
pub const COARSE_SPACING: f32 = 1.5;
/// The street layer (see `regions`): spacing, reach beyond the room on
/// every side, height above the ground, most probes.
pub const STREET_SPACING: f32 = 0.6;
pub const STREET_REACH: f32 = 14.0;
pub const STREET_HEIGHT: f32 = 5.5;
pub const STREET_MAX: u32 = 90_000;
pub const COARSE_MAX: u32 = 48_000;
/// The fine grid covers prop groups wholly within this distance of the
/// origin (along x and z), lower than [`ROOM_HEIGHT`] and smaller than
/// [`ROOM_PROP_MAX`]: the room.
const ROOM_REACH: f32 = 7.0;
const ROOM_HEIGHT: f32 = 5.0;
const ROOM_PROP_MAX: f32 = 14.0;
/// How long the inputs must stay the same before a bake starts.
pub const SETTLE: Duration = Duration::from_millis(1500);
/// How often the inputs are looked at.
const CHECK_EVERY: Duration = Duration::from_millis(400);
/// Cache files kept.
pub const CACHE_KEEP: usize = 6;
/// Bump when the baked result changes for the same inputs.
const VERSION: u32 = 11;

/// Bake qualities, in the order they are swapped in: a quick draft as soon
/// as the inputs settle, then a refined bake in the background.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Quality {
    /// Gather rays per lightmap texel in the last pass.
    pub samples: u32,
    /// Gather passes (bounces of light between surfaces).
    pub bounces: u32,
    pub fine_rays: u32,
    pub coarse_rays: u32,
}

pub const QUALITIES: [Quality; 2] = [
    Quality { samples: 128, bounces: 4, fine_rays: 256, coarse_rays: 128 },
    Quality { samples: 512, bounces: 6, fine_rays: 1024, coarse_rays: 384 },
];
/// The lamps light past their own fixture (shade, lantern) this far.
const LAMP_CLEARANCE: f32 = 0.25;

/// A prop group as the bake sees it.
pub struct GiGroup<'a> {
    /// `feature/prop/group`.
    pub name: String,
    /// What the group was built from (its description), for the key.
    pub built_from: &'a str,
    pub prop: &'a crate::feature::Prop,
    pub group: &'a str,
    pub matrix: Mat4,
}

/// Everything a bake depends on, gathered by the window.
pub struct GiInputs<'a> {
    pub groups: Vec<GiGroup<'a>>,
    pub lamps: Vec<crate::render::Lamp>,
    /// Towards the sun (the light card's direction).
    pub sun_towards: Vec3,
    pub sun_color: Vec3,
    /// Sky illuminance relative to the sun (the scene card's ambient).
    pub ambient: f32,
}

/// What `GET /api/window` shows (`features.gi_bake`).
#[derive(Debug, Clone, Default, PartialEq, serde::Serialize)]
pub struct GiBakeStatus {
    /// The quality card asks for baked light.
    pub wanted: bool,
    /// A bake (or a cache read) is running.
    pub baking: bool,
    pub percent: u32,
    pub stage: String,
    /// The props are lit by a bake.
    pub ready: bool,
    /// The props, lamps or light changed since that bake (a new one comes
    /// after they settle).
    pub stale: bool,
    pub error: Option<String>,
    /// The last bake: milliseconds in all and per stage, read from the cache.
    pub bake_ms: f64,
    pub stages: Vec<(String, f64)>,
    pub cached: bool,
    /// Quality of the volume in use: 0 draft, 1 refined ([`QUALITIES`]).
    pub quality: usize,
    pub probes: usize,
    pub fine_spacing: f32,
    pub coarse_spacing: f32,
    pub groups: usize,
    pub lamps: usize,
    pub triangles: usize,
}

struct Running {
    job: bake::VolumeJob,
    key: u64,
    /// Index into [`QUALITIES`].
    level: usize,
    groups: usize,
    lamps: usize,
}

/// Ambient occlusion of the still props, baked by world position
/// (bake::ao_field, prototype/research/ao-principles.md): traced on its own
/// thread from the same groups as the volume, after the props settle; keyed
/// by the geometry alone (lamps and sun do not change occlusion). Cached as
/// `cache/gi/<key>.aof`, the newest [`AO_KEEP`] kept.
pub const AO_SETTINGS: bake::ao_field::AoSettings = bake::ao_field::AoSettings { cell: 0.02, radius: 0.6, rays: 128, threads: 0 };
/// AO field cache files kept (about 100 MB each for a room).
const AO_KEEP: usize = 3;
/// Bump when the AO field changes for the same props.
const AO_VERSION: u32 = 4;

/// FNV-1a over what changes the AO field: the still groups and their places.
fn ao_key(inputs: &GiInputs) -> u64 {
    let mut h = bake::settings::Fnv::default();
    h.write(b"yugodo ao");
    h.write(&AO_VERSION.to_le_bytes());
    for g in &inputs.groups {
        h.write(g.name.as_bytes());
        h.write(g.built_from.as_bytes());
        for v in g.matrix.to_cols_array() {
            h.write(&round(v, 1e-3).to_bits().to_le_bytes());
        }
    }
    h.finish()
}

/// One still group as the AO field last saw it: name, what places it
/// (`ao_group_sig`), its placed bounds.
#[derive(Clone)]
struct AoGroup {
    name: String,
    sig: u64,
    bounds: Option<(Vec3, Vec3)>,
}

fn ao_group_sig(g: &GiGroup) -> u64 {
    let mut h = bake::settings::Fnv::default();
    h.write(g.built_from.as_bytes());
    for v in g.matrix.to_cols_array() {
        h.write(&round(v, 1e-3).to_bits().to_le_bytes());
    }
    h.finish()
}

/// A moving prop's own AO field: its name, what shape it has (not where it
/// is: `built_from`), the field in its own space.
type AoMover = (String, u64, bake::ao_field::AoField);
type AoMoverThread = std::thread::JoinHandle<Vec<AoMover>>;

fn ao_mover_sig(g: &GiGroup) -> u64 {
    let mut h = bake::settings::Fnv::default();
    h.write(&AO_VERSION.to_le_bytes());
    h.write(g.built_from.as_bytes());
    h.finish()
}

/// What an AO thread hands back: the field and the groups it was traced from.
type AoDone = (bake::ao_field::AoField, Vec<AoGroup>);
type AoThread = std::thread::JoinHandle<Result<AoDone, String>>;

#[derive(Default)]
pub struct GiBake {
    /// The AO field in the GPU, the one being traced, and the geometry key
    /// last seen and since when.
    ao_applied: Option<u64>,
    ao_running: Option<(u64, AoThread)>,
    /// The field in the GPU and its groups: a change to a few of them
    /// re-traces only the bricks near them (`AoField::rebuild_near`).
    ao_last: Option<(bake::ao_field::AoField, Vec<AoGroup>)>,
    /// Moving props' own fields in the GPU, the set being traced, and when
    /// the movers were last looked at.
    ao_movers: Vec<AoMover>,
    ao_movers_running: Option<AoMoverThread>,
    ao_movers_checked: Option<Instant>,
    /// The window wants the AO field (not in transparent mode, not with a
    /// scene file): [`GiBake::set_ao_wanted`].
    ao_wanted: bool,
    ao_seen: Option<(u64, Instant)>,
    running: Option<Running>,
    /// Cancelled bakes still finishing their stage: no new bake starts
    /// until they are gone (one bake, one GPU device at a time).
    stopping: Vec<bake::VolumeJob>,
    /// Key of the volume in the GPU.
    applied: Option<u64>,
    /// Quality level of the applied volume.
    applied_level: usize,
    /// The inputs' key last seen, and since when.
    seen: Option<(u64, Instant)>,
    checked: Option<Instant>,
    /// The key that failed last (not retried until the inputs change).
    failed: Option<u64>,
    status: GiBakeStatus,
}

/// The cache folder: `cache/gi` next to the models folder.
pub fn cache_dir(models_dir: &std::path::Path) -> PathBuf {
    models_dir.parent().unwrap_or(models_dir).join("cache").join("gi")
}

fn round(v: f32, step: f32) -> f32 {
    (v / step).round() * step
}

/// FNV-1a over everything that changes the bake.
fn key(inputs: &GiInputs) -> u64 {
    let mut h = bake::settings::Fnv::default();
    h.write(b"yugodo gi");
    h.write(&VERSION.to_le_bytes());
    let f = |h: &mut bake::settings::Fnv, v: f32| h.write(&v.to_bits().to_le_bytes());
    for g in &inputs.groups {
        h.write(g.name.as_bytes());
        h.write(g.built_from.as_bytes());
        for v in g.matrix.to_cols_array() {
            f(&mut h, round(v, 1e-3));
        }
    }
    for l in &inputs.lamps {
        let p = &l.light;
        for v in p.position.to_array().into_iter().chain(p.direction.to_array()).chain((p.color * p.intensity).to_array()) {
            f(&mut h, round(v, 1e-3));
        }
        h.write(format!("{:?}", p.kind).as_bytes());
        f(&mut h, p.range.unwrap_or(-1.0));
    }
    for v in inputs.sun_towards.normalize_or(Vec3::Y).to_array().into_iter().chain(inputs.sun_color.to_array()) {
        f(&mut h, round(v, 1e-3));
    }
    f(&mut h, round(inputs.ambient, 1e-3));
    h.finish()
}

/// The feature lamps as the bake's point and spot lights (strips as a row
/// of points).
fn bake_lights(lamps: &[crate::render::Lamp]) -> Vec<bake::lights::Light> {
    let mut out = Vec::new();
    for lamp in lamps {
        let l = &lamp.light;
        let color = l.color * l.intensity;
        if !(color.max_element() > 0.0) || !l.position.is_finite() {
            continue;
        }
        let range = l.range.filter(|r| *r > 0.0);
        match l.kind {
            pbr::LightKind::Directional => {}
            pbr::LightKind::Point => out.push(bake::lights::Light { position: l.position, direction: l.direction, color, range, cone: None, clearance: LAMP_CLEARANCE }),
            pbr::LightKind::Spot { inner_cone, outer_cone } => out.push(bake::lights::Light {
                position: l.position,
                direction: l.direction.normalize_or(Vec3::NEG_Y),
                color,
                range,
                cone: Some((inner_cone.cos(), outer_cone.cos())),
                clearance: LAMP_CLEARANCE,
            }),
            pbr::LightKind::Strip { half, .. } => {
                let n = 4;
                for i in 0..n {
                    let t = (i as f32 + 0.5) / n as f32 * 2.0 - 1.0;
                    out.push(bake::lights::Light { position: l.position + half * t, direction: l.direction, color: color / n as f32, range, cone: None, clearance: LAMP_CLEARANCE });
                }
            }
        }
    }
    out
}

/// A group's GLB as a scene in world space (palette moved by `matrix`).
/// Every part is in, `cast_shadow: false` ones too: they still bounce and
/// block light (the live floor's planks are all `cast_shadow: false`;
/// leaving them out baked a room without a floor). Lamp shades around a
/// bulb do not trap its light: the lamps' shadow rays stop short of them
/// (`LAMP_CLEARANCE`).
fn group_scene(prop: &crate::feature::Prop, group: &str, name: &str, matrix: Mat4) -> Result<scene::Scene, String> {
    let bytes = crate::feature::group_bytes(prop, group);
    let mut s = scene::load_bytes(&bytes, name, None, scene::LoadOptions::default())?;
    for m in &mut s.palette {
        *m = matrix * *m;
    }
    // The window shows emission as display radiance (lit surfaces are
    // multiplied by the pre-exposure, pi); the bake wants light units.
    for m in &mut s.materials {
        m.emissive = m.emissive.map(|c| c / pbr::pre_exposure(1.0));
        // A `cast_shadow: false` part that glows is a lamp's bulb or shade:
        // the lamp (`light`) brings that light already, and a tiny, very
        // bright emitter makes each probe's few rays that find it a firefly
        // (colour blotches a probe wide). It still bounces light.
        if m.name.ends_with(crate::feature::NO_SHADOW) {
            m.emissive = [0.0; 3];
            m.emissive_tex = None;
        }
    }
    Ok(s)
}

/// World-space box of a scene's draws (`None` when empty).
fn bounds(s: &scene::Scene) -> Option<(Vec3, Vec3)> {
    let (mut lo, mut hi) = (Vec3::splat(f32::INFINITY), Vec3::splat(f32::NEG_INFINITY));
    for d in &s.draws {
        let m = s.palette.get(d.joint_offset as usize).copied().unwrap_or(Mat4::IDENTITY);
        let Some(stream) = s.streams.get(d.stream) else { continue };
        for &i in &d.indices {
            if let Some(v) = stream.vertices.get(i as usize) {
                let p = m.transform_point3(Vec3::from(v.position));
                lo = lo.min(p);
                hi = hi.max(p);
            }
        }
    }
    (lo.x <= hi.x).then_some((lo, hi))
}

/// Appends `src` to `dst` (streams, materials, textures, images, palette).
fn merge(dst: &mut scene::Scene, mut src: scene::Scene) {
    let (streams, materials, textures, images, palette) = (dst.streams.len(), dst.materials.len(), dst.textures.len(), dst.images.len(), dst.palette.len());
    for t in &mut src.textures {
        t.image = t.image.map(|i| i + images);
    }
    for m in &mut src.materials {
        for r in [&mut m.base_tex, &mut m.metallic_roughness_tex, &mut m.normal_tex, &mut m.occlusion_tex, &mut m.emissive_tex].into_iter().flatten() {
            r.texture += textures;
        }
    }
    for d in &mut src.draws {
        d.stream += streams;
        d.material += materials;
        d.joint_offset += palette as u32;
        d.node = 0;
    }
    dst.streams.append(&mut src.streams);
    dst.materials.append(&mut src.materials);
    dst.textures.append(&mut src.textures);
    dst.images.append(&mut src.images);
    dst.palette.append(&mut src.palette);
    dst.draws.append(&mut src.draws);
    dst.bounds_min = dst.bounds_min.min(src.bounds_min);
    dst.bounds_max = dst.bounds_max.max(src.bounds_max);
}

/// What the bake thread builds the scene from.
struct Job {
    groups: Vec<(String, crate::feature::Prop, String, Mat4)>,
}

impl Job {
    /// The merged world-space scene and the fine grid's box (prop groups
    /// near the origin: the room).
    fn build(self, progress: &bake::Progress) -> Result<(scene::Scene, Option<(Vec3, Vec3)>), String> {
        self.build_with_bounds(progress).map(|(s, room, _)| (s, room))
    }

    /// [`Job::build`], with each group's placed bounds (in group order;
    /// None when it failed to load or is empty).
    #[allow(clippy::type_complexity)]
    fn build_with_bounds(self, progress: &bake::Progress) -> Result<(scene::Scene, Option<(Vec3, Vec3)>, Vec<Option<(Vec3, Vec3)>>), String> {
        let mut each = Vec::with_capacity(self.groups.len());
        let mut merged: Option<scene::Scene> = None;
        let mut room: Option<(Vec3, Vec3)> = None;
        let total = self.groups.len().max(1);
        for (k, (name, prop, group, matrix)) in self.groups.into_iter().enumerate() {
            if progress.cancelled() {
                return Err("cancelled".into());
            }
            progress.set("scene", 0.07 * k as f32 / total as f32);
            let s = match group_scene(&prop, &group, &name, matrix) {
                Ok(s) => s,
                Err(e) => {
                    eprintln!("gi bake: {name}: {e}");
                    each.push(None);
                    continue;
                }
            };
            let mut s = s;
            // The group's name in front of its materials' (they stay per
            // group through `merge`), so tools can tell whose surface a
            // lightmap unit is (tests/gi_volume_quality.rs). The bake reads
            // only the "noshadow" word of a material name (bake::raster).
            for m in &mut s.materials {
                m.name = format!("{name} {}", m.name);
            }
            each.push(bounds(&s));
            if let Some((lo, hi)) = bounds(&s) {
                let centre = (lo + hi) * 0.5;
                // Wholly within reach of the origin and below the room's
                // height: furniture, walls, ceiling (not the street outside).
                let reach = lo.x.abs().max(hi.x.abs()).max(lo.z.abs()).max(hi.z.abs());
                let near = (hi - lo).max_element() < ROOM_PROP_MAX && reach < ROOM_REACH && hi.y < ROOM_HEIGHT && centre.y > -1.0;
                if std::env::var_os("GI_BAKE_DEBUG").is_some() {
                    eprintln!("gi bake: {name} {lo:.2} .. {hi:.2}{}", if near { " (room)" } else { "" });
                }
                if near {
                    room = Some(room.map_or((lo, hi), |(a, b)| (a.min(lo), b.max(hi))));
                }
            }
            match &mut merged {
                None => merged = Some(s),
                Some(m) => merge(m, s),
            }
        }
        let mut scene = merged.ok_or("no props to bake")?;
        // Bounds from the placed geometry (the files' own are local).
        if let Some((lo, hi)) = bounds(&scene) {
            scene.bounds_min = lo;
            scene.bounds_max = hi;
        }
        Ok((scene, room, each))
    }
}

/// The bake's light and quality settings for these inputs.
fn settings(inputs: &GiInputs, quality: Quality) -> bake::BakeSettings {
    let sun = bake::SunLight {
        direction: -inputs.sun_towards.normalize_or(Vec3::Y),
        color: inputs.sun_color,
        illuminance: 1.0,
        // The ray-traced sun's disc (0.5°).
        angular_radius: 0.5f32.to_radians(),
    };
    let mut s = bake::BakeSettings::default().with_sun(sun, inputs.ambient.max(0.0));
    s.scene_lights = false;
    s.lights = bake_lights(&inputs.lamps);
    s.probe_direct_lights = false;
    // Bulbs, LEDs and screens seen by a few of a probe's rays: at most about
    // three times a sunlit white wall's radiance per ray (light units).
    s.probe_ray_clamp = 1.0;
    // The lightmap only carries the bounces to the probes: coarse is fine.
    s.texels_per_meter = 12.0;
    s.max_atlas_size = 2048;
    s.samples = quality.samples;
    s.bounces = quality.bounces;
    s.denoise = true;
    // The scene's own probe grid is not used: keep it tiny.
    s.probe_spacing = 8.0;
    s.max_probes = 8;
    s.probe_rays = 16;
    s
}

impl GiBake {
    /// Before [`GiBake::update`]: whether the still props get a baked AO
    /// field (in every lighting mode; not in transparent mode or with a
    /// scene file). Off takes the fields out of the GPU.
    pub fn set_ao_wanted(&mut self, wanted: bool, gpu: &mut crate::render::Gpu) {
        if self.ao_wanted && !wanted {
            gpu.set_ao_field(None, &[]);
            self.ao_applied = None;
            self.ao_last = None;
            self.ao_movers.clear();
            self.ao_seen = None;
        }
        self.ao_wanted = wanted;
    }

    /// Every frame, after [`GiBake::update`]: the moving props (held in a
    /// hand, turning with a body: the swivel chair) each get their own AO
    /// field, traced in their own space against their own triangles, once
    /// per shape (moving them does not re-trace: the window passes where they
    /// are each frame, `Gpu::set_ao_mover_places`). `gather` lists them
    /// (only every [`CHECK_EVERY`]).
    pub fn update_movers<'a>(&mut self, wanted: bool, gather: impl FnOnce() -> Vec<GiGroup<'a>>, gpu: &mut crate::render::Gpu) {
        if self.ao_movers_running.as_ref().is_some_and(|h| h.is_finished()) {
            let handle = self.ao_movers_running.take().expect("checked");
            if let Ok(movers) = handle.join() {
                self.ao_movers = movers;
                let list: Vec<(String, &bake::ao_field::AoField)> = self.ao_movers.iter().map(|m| (m.0.clone(), &m.2)).collect();
                gpu.set_ao_field(self.ao_last.as_ref().map(|l| &l.0), &list);
                eprintln!("ao field: {} moving props", self.ao_movers.len());
            }
        }
        if !wanted || self.ao_movers_running.is_some() || self.ao_movers_checked.is_some_and(|t| t.elapsed() < CHECK_EVERY) {
            return;
        }
        self.ao_movers_checked = Some(Instant::now());
        let groups = gather();
        let wanted_set: Vec<(String, u64)> = groups.iter().take(crate::render::AO_MOVERS).map(|g| (g.name.clone(), ao_mover_sig(g))).collect();
        let have: Vec<(String, u64)> = self.ao_movers.iter().map(|m| (m.0.clone(), m.1)).collect();
        if wanted_set == have {
            return;
        }
        // Shapes already traced are kept; new ones are traced.
        let keep: Vec<AoMover> = self.ao_movers.iter().filter(|m| wanted_set.contains(&(m.0.clone(), m.1))).cloned().collect();
        let jobs: Vec<(String, u64, crate::feature::Prop, String)> = groups
            .iter()
            .take(crate::render::AO_MOVERS)
            .filter(|g| !keep.iter().any(|m| m.0 == g.name))
            .map(|g| (g.name.clone(), ao_mover_sig(g), g.prop.clone(), g.group.to_string()))
            .collect();
        let order = wanted_set;
        let handle = std::thread::Builder::new().name("ao movers".into()).spawn(move || {
            let mut out = keep;
            for (name, sig, prop, group) in jobs {
                // In its own space: placed by the identity.
                let Ok(scene) = group_scene(&prop, &group, &name, Mat4::IDENTITY) else { continue };
                let Some((lo, hi)) = bounds(&scene) else { continue };
                let tris = bake::ao_field::SceneTriangles::new(&scene);
                let threads = std::thread::available_parallelism().map(|n| n.get() / 2).unwrap_or(4).max(1);
                let reach = Vec3::splat(AO_SETTINGS.radius);
                let field = bake::ao_field::AoField::build(&tris.occluders(), (lo - reach, hi + reach), bake::ao_field::AoSettings { threads, ..AO_SETTINGS });
                out.push((name, sig, field));
            }
            out.sort_by_key(|m| order.iter().position(|o| o.0 == m.0));
            out
        });
        match handle {
            Ok(h) => self.ao_movers_running = Some(h),
            Err(e) => eprintln!("ao movers: {e}"),
        }
    }

    /// The moving props with an AO field in the GPU, by name.
    pub fn ao_mover_names(&self) -> impl Iterator<Item = &str> {
        self.ao_movers.iter().map(|m| m.0.as_str())
    }

    /// Starts tracing the AO field of `inputs` once they settled (one at a
    /// time; a newer key waits for the running one), or reads it from the
    /// cache.
    fn start_ao(&mut self, inputs: &GiInputs, models_dir: &std::path::Path) {
        let key = ao_key(inputs);
        let settled = match self.ao_seen {
            Some((k, since)) if k == key => since.elapsed() >= SETTLE || self.ao_applied.is_none(),
            _ => {
                self.ao_seen = Some((key, Instant::now()));
                self.ao_applied.is_none()
            }
        };
        if !settled || self.ao_applied == Some(key) || self.ao_running.is_some() {
            return;
        }
        let dir = cache_dir(models_dir);
        let path = dir.join(format!("{key:016x}.aof"));
        let job = Job { groups: inputs.groups.iter().map(|g| (g.name.clone(), g.prop.clone(), g.group.to_string(), g.matrix)).collect() };
        let sigs: Vec<(String, u64)> = inputs.groups.iter().map(|g| (g.name.clone(), ao_group_sig(g))).collect();
        // The last field and its groups, when only a few groups changed:
        // re-trace near them (a prop moved, toggled, added).
        let last = self.ao_last.as_ref().and_then(|(field, groups)| {
            let changed = sigs.iter().filter(|(n, s)| !groups.iter().any(|g| &g.name == n && g.sig == *s)).count()
                + groups.iter().filter(|g| !sigs.iter().any(|(n, _)| n == &g.name)).count();
            (changed > 0 && changed * 4 <= sigs.len().max(4)).then(|| (field.clone(), groups.clone()))
        });
        let handle = std::thread::Builder::new()
            .name("ao field".into())
            .spawn(move || {
                let started = Instant::now();
                let (scene, room, bounds) = job.build_with_bounds(&bake::Progress::default())?;
                let groups: Vec<AoGroup> = sigs.into_iter().zip(bounds).map(|((name, sig), bounds)| AoGroup { name, sig, bounds }).collect();
                if let Some(field) = std::fs::read(&path).ok().and_then(|b| bake::ao_field::AoField::from_bytes(&b)) {
                    return Ok((field, groups));
                }
                let (lo, hi) = room.ok_or("no room to bake")?;
                let tris = bake::ao_field::SceneTriangles::new(&scene);
                // Half the cores: the window keeps its frame rate.
                let threads = std::thread::available_parallelism().map(|n| n.get() / 2).unwrap_or(4).max(1);
                let field = match last {
                    Some((mut field, old)) => {
                        // Bounds of what changed, before and after.
                        let mut changed = Vec::new();
                        for g in &groups {
                            if !old.iter().any(|o| o.name == g.name && o.sig == g.sig) {
                                changed.extend(g.bounds);
                                changed.extend(old.iter().filter(|o| o.name == g.name).filter_map(|o| o.bounds));
                            }
                        }
                        changed.extend(old.iter().filter(|o| !groups.iter().any(|g| g.name == o.name)).filter_map(|o| o.bounds));
                        field.settings.threads = threads;
                        field.rebuild_near(&tris.occluders(), &changed);
                        eprintln!("ao field: {} changed group bounds re-traced in {:.1} s", changed.len(), started.elapsed().as_secs_f32());
                        field
                    }
                    None => {
                        let settings = bake::ao_field::AoSettings { threads, ..AO_SETTINGS };
                        let field = bake::ao_field::AoField::build(&tris.occluders(), (lo - Vec3::splat(0.1), hi + Vec3::splat(0.1)), settings);
                        eprintln!("ao field: traced in {:.1} s", started.elapsed().as_secs_f32());
                        field
                    }
                };
                let _ = std::fs::create_dir_all(&dir);
                let _ = std::fs::write(&path, field.to_bytes());
                Ok((field, groups))
            })
            .map_err(|e| e.to_string());
        match handle {
            Ok(h) => self.ao_running = Some((key, h)),
            Err(e) => eprintln!("ao field: {e}"),
        }
    }

    pub fn status(&self) -> GiBakeStatus {
        self.status.clone()
    }

    /// Once a frame. `wanted`: the quality card asks for baked light (and
    /// the window is not in transparent mode); `gather` builds the inputs
    /// (only every [`CHECK_EVERY`]).
    pub fn update<'a>(&mut self, wanted: bool, models_dir: &std::path::Path, gather: impl FnOnce() -> GiInputs<'a>, gpu: &mut crate::render::Gpu) {
        self.status.wanted = wanted;
        // A finished AO field goes in.
        if self.ao_running.as_ref().is_some_and(|(_, h)| h.is_finished()) {
            let (key, handle) = self.ao_running.take().expect("checked");
            match handle.join() {
                Ok(Ok((field, groups))) => {
                    let movers: Vec<(String, &bake::ao_field::AoField)> = self.ao_movers.iter().map(|m| (m.0.clone(), &m.2)).collect();
                    gpu.set_ao_field(Some(&field), &movers);
                    self.ao_applied = Some(key);
                    eprintln!("ao field: {} bricks", field.bricks());
                    prune(&cache_dir(models_dir), "aof", AO_KEEP);
                    self.ao_last = Some((field, groups));
                }
                Ok(Err(e)) => eprintln!("ao field: {e}"),
                Err(_) => eprintln!("ao field: the thread panicked"),
            }
        }
        // A finished bake goes in, whatever the setting now.
        if let Some(running) = &mut self.running
            && let Some(result) = running.job.try_take()
        {
            let running = self.running.take().expect("just used");
            match result {
                Ok(volume) => {
                    gpu.set_gi_volume(Some(&volume.grids));
                    self.applied = Some(running.key);
                    self.applied_level = running.level;
                    self.status.quality = running.level;
                    self.status.ready = true;
                    self.status.error = None;
                    self.status.bake_ms = (volume.stats.total_ms * 10.0).round() / 10.0;
                    self.status.stages = volume.stats.stages.iter().map(|(n, ms)| (n.clone(), (ms * 10.0).round() / 10.0)).collect();
                    self.status.cached = volume.cached;
                    self.status.probes = volume.grids.iter().map(|g| g.len()).sum();
                    self.status.fine_spacing = volume.grids.first().map_or(0.0, |g| g.spacing);
                    self.status.coarse_spacing = volume.grids.get(1).map_or(0.0, |g| g.spacing);
                    self.status.groups = running.groups;
                    self.status.lamps = running.lamps;
                    self.status.triangles = volume.stats.triangles;
                    eprintln!(
                        "gi bake: {} probes in {:.1} s ({}), {:?}",
                        self.status.probes,
                        volume.stats.total_ms / 1000.0,
                        if volume.cached { "cache" } else { volume.stats.backend.as_str() },
                        self.status.stages
                    );
                    prune(&cache_dir(models_dir), "gibake", CACHE_KEEP);
                }
                Err(e) if e == "cancelled" => {}
                Err(e) => {
                    eprintln!("gi bake: {e}");
                    self.failed = Some(running.key);
                    self.status.error = Some(e);
                }
            }
        }
        if let Some(r) = &self.running {
            self.status.baking = true;
            self.status.percent = r.job.progress().percent();
            self.status.stage = r.job.progress().stage().to_string();
        } else {
            self.status.baking = false;
            self.status.percent = 0;
            self.status.stage.clear();
        }
        self.stopping.retain(|j| !j.is_finished());
        if !wanted {
            if let Some(r) = self.running.take() {
                r.job.cancel();
                self.stopping.push(r.job);
            }
            self.seen = None;
        }
        if self.checked.is_some_and(|t| t.elapsed() < CHECK_EVERY) {
            return;
        }
        self.checked = Some(Instant::now());
        let inputs = gather();
        if inputs.groups.is_empty() {
            return;
        }
        // The AO field in every lighting mode (occlusion is geometry alone);
        // the light volume only when baked light is asked for.
        if self.ao_wanted {
            self.start_ao(&inputs, models_dir);
        }
        if !wanted {
            return;
        }
        let now_key = key(&inputs);
        self.status.stale = self.applied.is_some_and(|k| k != now_key);
        let settled = match self.seen {
            Some((k, since)) if k == now_key => since.elapsed() >= SETTLE || self.applied.is_none(),
            _ => {
                self.seen = Some((now_key, Instant::now()));
                // The very first bake does not wait.
                self.applied.is_none() && self.running.is_none()
            }
        };
        let wanted_key = Some(now_key);
        if self.failed == wanted_key || self.running.as_ref().is_some_and(|r| r.key == now_key) {
            return;
        }
        let dir = cache_dir(models_dir);
        let level = if self.applied == wanted_key {
            // Refine: the draft is in, the inputs have not changed.
            if self.applied_level + 1 >= QUALITIES.len() {
                return;
            }
            self.applied_level + 1
        } else if !settled {
            return;
        } else if bake::cache::volume_path(&dir, level_key(now_key, QUALITIES.len() - 1)).exists() {
            // Refined before: straight from the cache.
            QUALITIES.len() - 1
        } else {
            0
        };
        if let Some(r) = self.running.take() {
            r.job.cancel();
            self.stopping.push(r.job);
        }
        if !self.stopping.is_empty() {
            // Next check, once the cancelled bake has let go of the GPU.
            return;
        }
        let lamps = bake_lights(&inputs.lamps).len();
        let groups = inputs.groups.len();
        let (job, _) = start_with(&inputs, dir, level, true);
        self.running = Some(Running { job, key: now_key, level, groups, lamps });
        self.status.error = None;
    }
}

/// The cache key of the inputs' `key` baked at quality `level`.
fn level_key(key: u64, level: usize) -> u64 {
    let mut h = bake::settings::Fnv(key);
    h.write(&(level as u32).to_le_bytes());
    let q = QUALITIES[level.min(QUALITIES.len() - 1)];
    for v in [q.samples, q.bounces, q.fine_rays, q.coarse_rays] {
        h.write(&v.to_le_bytes());
    }
    h.finish()
}

/// The bake of `inputs` at quality `level` here and now, with its lightmap
/// (diagnostics and tests): the scene, the bake, the volume's grids.
pub fn bake_now(inputs: &GiInputs, level: usize) -> Result<(scene::Scene, bake::Baked, Vec<bake::ProbeGrid>), String> {
    let quality = QUALITIES[level.min(QUALITIES.len() - 1)];
    let mut settings = settings(inputs, quality);
    let job = Job { groups: inputs.groups.iter().map(|g| (g.name.clone(), g.prop.clone(), g.group.to_string(), g.matrix)).collect() };
    let (scene, room) = job.build(&bake::Progress::default())?;
    detail(&mut settings, room);
    let regions = regions(&scene, room, quality);
    let gpu = bake::open_ray_query_device();
    let ctx = gpu.as_ref().map(|g| bake::GpuContext { device: &g.device, queue: &g.queue, name: g.adapter_name.clone() });
    let (baked, grids) = bake::bake_regions(&scene, &settings, ctx, &bake::Progress::default(), &regions)?;
    Ok((scene, baked, grids))
}

/// Starts a bake of `inputs` at quality `level` (index into [`QUALITIES`])
/// on its own thread (or a cache read from `dir`); returns the job and the
/// inputs' key.
pub fn start(inputs: &GiInputs, dir: PathBuf, level: usize) -> (bake::VolumeJob, u64) {
    start_with(inputs, dir, level, false)
}

/// [`start`], `gentle` sharing the GPU with the window (the window's own
/// bakes: slower, but the frame rate holds).
pub fn start_with(inputs: &GiInputs, dir: PathBuf, level: usize, gentle: bool) -> (bake::VolumeJob, u64) {
    let key = key(inputs);
    let quality = QUALITIES[level.min(QUALITIES.len() - 1)];
    let settings = settings(inputs, quality);
    let job = Job {
        groups: inputs.groups.iter().map(|g| (g.name.clone(), g.prop.clone(), g.group.to_string(), g.matrix)).collect(),
    };
    // The regions depend on the scene (the room's box): the job builds the
    // scene, then the regions, before baking.
    let build = move |progress: &bake::Progress, settings: &mut bake::BakeSettings| -> Result<(scene::Scene, Vec<bake::ProbeRegion>), String> {
        let (scene, room) = job.build(progress)?;
        detail(settings, room);
        let regions = regions(&scene, room, quality);
        Ok((scene, regions))
    };
    (bake::VolumeJob::start(build, level_key(key, level), settings, dir, gentle), key)
}

/// The lightmap keeps its full density in the room (a little grown) and a
/// seventh of it outside: the city must not take the atlas from the room's
/// 12 mm floor planks (they got no texels of their own, so the bounce off
/// the floor was black).
fn detail(settings: &mut bake::BakeSettings, room: Option<(Vec3, Vec3)>) {
    if let Some((lo, hi)) = room {
        settings.detail_box = Some((lo - Vec3::splat(0.5), hi + Vec3::splat(0.5)));
        settings.outside_detail = 0.15;
    }
}

/// The fine grid over the room (`room`, a little grown), the coarse one
/// over everything (at most 200 m around the origin, 60 m up).
fn regions(scene: &scene::Scene, room: Option<(Vec3, Vec3)>, quality: Quality) -> Vec<bake::ProbeRegion> {
    let mut out = Vec::new();
    if let Some((lo, hi)) = room {
        let grow = Vec3::splat(FINE_SPACING);
        let (lo, hi) = (lo - grow, hi + grow);
        let grid = bake::ProbeGrid::new(lo, hi, FINE_SPACING, FINE_MAX);
        out.push(bake::ProbeRegion { lo, hi, spacing: FINE_SPACING, max_probes: FINE_MAX, rays: quality.fine_rays, depth: grid.spacing * 4.0 });
    }
    // The street: where the camera and the crowd go outside, a finer layer
    // from the ground to [`STREET_HEIGHT`] around the room (or the origin),
    // so shadowed facades, the road under the trees and the far sidewalk
    // get their sky and bounce from nearby probes instead of the coarse
    // grid's 2 m cells (whose probes sit inside buildings or hug them).
    let (centre, half) = match room {
        Some((lo, hi)) => ((lo + hi) * 0.5, (hi - lo) * 0.5 + Vec3::splat(STREET_REACH)),
        None => (Vec3::ZERO, Vec3::splat(STREET_REACH + 5.0)),
    };
    let ground = scene.bounds_min.y.max(-2.0) - 0.3;
    let street_lo = Vec3::new(centre.x - half.x, ground, centre.z - half.z).max(scene.bounds_min - Vec3::splat(0.5));
    let street_hi = Vec3::new(centre.x + half.x, ground + STREET_HEIGHT, centre.z + half.z).min(scene.bounds_max + Vec3::splat(0.5));
    if street_lo.x < street_hi.x && street_lo.y < street_hi.y && street_lo.z < street_hi.z {
        let grid = bake::ProbeGrid::new(street_lo, street_hi, STREET_SPACING, STREET_MAX);
        out.push(bake::ProbeRegion { lo: street_lo, hi: street_hi, spacing: STREET_SPACING, max_probes: STREET_MAX, rays: quality.coarse_rays, depth: grid.spacing * 4.0 });
    }
    let lo = scene.bounds_min.max(Vec3::new(-200.0, -2.0, -200.0)) - Vec3::splat(0.5);
    let hi = scene.bounds_max.min(Vec3::new(200.0, 60.0, 200.0)) + Vec3::splat(0.5);
    if lo.x < hi.x && lo.y < hi.y && lo.z < hi.z {
        let grid = bake::ProbeGrid::new(lo, hi, COARSE_SPACING, COARSE_MAX);
        out.push(bake::ProbeRegion { lo, hi, spacing: COARSE_SPACING, max_probes: COARSE_MAX, rays: quality.coarse_rays, depth: grid.spacing * 4.0 });
    }
    out
}

/// Keep the newest `keep` cache files with extension `ext`.
fn prune(dir: &std::path::Path, ext: &str, keep: usize) {
    let Ok(entries) = std::fs::read_dir(dir) else { return };
    let mut files: Vec<(PathBuf, std::time::SystemTime)> = entries
        .flatten()
        .filter(|e| e.path().extension().is_some_and(|x| x == ext))
        .filter_map(|e| Some((e.path(), e.metadata().ok()?.modified().ok()?)))
        .collect();
    files.sort_by_key(|f| std::cmp::Reverse(f.1));
    for (path, _) in files.into_iter().skip(keep) {
        let _ = std::fs::remove_file(path);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A 3 m room like the live one, in small: a base slab, a floor of 12 mm
    /// planks with 3 mm gaps, a table top, walls, an 8 cm ceiling slab and
    /// a window with the sun behind it.
    fn plank_room() -> crate::feature::Feature {
        let mut parts = vec![
            serde_json::json!({"shape": "box", "size": [3.3, 0.03, 3.3], "pos": [0, -0.027, 0], "color": "#6a5a4a", "material": "concrete", "cast_shadow": false}),
            serde_json::json!({"shape": "box", "size": [3.3, 0.08, 3.3], "pos": [0, 2.54, 0], "color": "#d0d0d0", "material": "plaster"}),
            serde_json::json!({"shape": "box", "size": [0.15, 2.6, 3.3], "pos": [-1.575, 1.27, 0], "color": "#c8c8c8", "material": "plaster"}),
            serde_json::json!({"shape": "box", "size": [0.15, 2.6, 3.3], "pos": [1.575, 1.27, 0], "color": "#c8c8c8", "material": "plaster"}),
            serde_json::json!({"shape": "box", "size": [3.3, 2.6, 0.15], "pos": [0, 1.27, 1.575], "color": "#c8c8c8", "material": "plaster"}),
            serde_json::json!({"shape": "box", "size": [3.3, 0.8, 0.15], "pos": [0, 0.4, -1.575], "color": "#c8c8c8", "material": "plaster"}),
            serde_json::json!({"shape": "box", "size": [3.3, 0.8, 0.15], "pos": [0, 2.2, -1.575], "color": "#c8c8c8", "material": "plaster"}),
            serde_json::json!({"shape": "box", "size": [1.05, 1.0, 0.15], "pos": [-1.125, 1.3, -1.575], "color": "#c8c8c8", "material": "plaster"}),
            serde_json::json!({"shape": "box", "size": [1.05, 1.0, 0.15], "pos": [1.125, 1.3, -1.575], "color": "#c8c8c8", "material": "plaster"}),
            serde_json::json!({"shape": "box", "size": [0.8, 0.03, 0.6], "pos": [0.8, 0.735, 0.6], "color": "#8a6a4a"}),
        ];
        let mut x = -1.5 + 0.06;
        while x < 1.5 {
            // `cast_shadow: false`, as the live floor (it must still bounce light).
            parts.push(serde_json::json!({"shape": "box", "size": [0.12, 0.012, 3.0], "pos": [x, -0.006, 0], "color": "#9a7a5a", "material": "wood", "cast_shadow": false}));
            x += 0.123;
        }
        let f: crate::feature::Feature = serde_json::from_value(serde_json::json!({
            "id": "plank-room", "title": "planks", "icon": "P", "props": [{"id": "room", "parts": parts}]
        }))
        .unwrap();
        f.validate().unwrap();
        f
    }

    /// The window's AO field job (`start_ao`): traced on its own thread from
    /// the groups, the plank floor open in the middle (the planks' top, not
    /// the slab below them: the stacked layers once went black), dark under
    /// the table and at the wall's foot; written to the cache, and read back
    /// from it the second time.
    #[test]
    fn ao_field_bakes_in_the_background_and_caches() {
        let f = plank_room();
        let prop = &f.props[0];
        let names = crate::feature::group_names(prop);
        let inputs = GiInputs {
            groups: names.iter().map(|g| GiGroup { name: format!("plank-room/room/{g}"), built_from: "", prop, group: g, matrix: Mat4::IDENTITY }).collect(),
            lamps: Vec::new(),
            sun_towards: Vec3::Y,
            sun_color: Vec3::ONE,
            ambient: 1.0,
        };
        let root = std::env::temp_dir().join(format!("yugodo-ao-field-{}", std::process::id()));
        let models = root.join("models");
        let mut bake = GiBake::default();
        bake.start_ao(&inputs, &models);
        let (key, handle) = bake.ao_running.take().expect("the first one starts at once");
        let started = Instant::now();
        let (field, _) = handle.join().unwrap().unwrap();
        let traced = started.elapsed();
        let middle = field.lookup(Vec3::new(0.036, 0.0, -0.3), Vec3::Y).unwrap();
        // (The table top floats 0.735 m up, past the 0.6 m reach: the floor
        // under it is open.)
        let near_wall = field.lookup(Vec3::new(-1.3, 0.0, 0.0), Vec3::Y).unwrap();
        let wall_foot = field.lookup(Vec3::new(-1.49, 0.0, 0.0), Vec3::Y).unwrap();
        assert!(middle > 0.9, "middle {middle}");
        assert!(wall_foot < 0.75, "wall foot {wall_foot}");
        assert!(wall_foot < near_wall && near_wall < middle, "wall foot {wall_foot} < 0.2 m off {near_wall} < middle {middle}");
        let cached = cache_dir(&models).join(format!("{key:016x}.aof"));
        assert!(cached.exists());
        // Again: from the cache.
        bake.start_ao(&inputs, &models);
        let (_, handle) = bake.ao_running.take().expect("not applied yet: starts again");
        let started = Instant::now();
        let again = handle.join().unwrap().unwrap();
        let (again, groups) = again;
        assert!(started.elapsed() < traced / 4, "cache {:?} vs traced {traced:?}", started.elapsed());
        assert_eq!(again.bricks(), field.bricks());
        // In the GPU now; then the room moves 0.3 m: only near it is
        // re-traced, and the result matches a fresh bake of the moved room.
        bake.ao_applied = Some(key);
        bake.ao_last = Some((again, groups));
        let moved = Mat4::from_translation(Vec3::new(0.3, 0.0, 0.0));
        let moved_inputs = GiInputs {
            groups: names.iter().map(|g| GiGroup { name: format!("plank-room/room/{g}"), built_from: "", prop, group: g, matrix: moved }).collect(),
            lamps: Vec::new(),
            sun_towards: Vec3::Y,
            sun_color: Vec3::ONE,
            ambient: 1.0,
        };
        // Seen long enough ago: settled.
        bake.ao_seen = Some((ao_key(&moved_inputs), Instant::now() - SETTLE));
        bake.start_ao(&moved_inputs, &models);
        let (_, handle) = bake.ao_running.take().expect("the applied one is there: starts at once");
        let (incremental, _) = handle.join().unwrap().unwrap();
        let mut fresh = GiBake::default();
        let other = root.join("fresh").join("models");
        fresh.start_ao(&moved_inputs, &other);
        let (fresh_field, _) = fresh.ao_running.take().unwrap().1.join().unwrap().unwrap();
        // (Not right at the wall's foot: the fresh field's grid lies where
        // the moved room puts it, the incremental one keeps the old grid,
        // and 1 cm from a wall the occlusion changes too fast for two grids
        // 2 cm apart to agree within 0.05.)
        for p in [Vec3::new(0.336, 0.0, -0.3), Vec3::new(-1.1, 0.0, 0.0), Vec3::new(-1.0, 0.0, 0.0), Vec3::new(1.7, 0.0, 0.5)] {
            let (a, b) = (incremental.lookup(p, Vec3::Y), fresh_field.lookup(p, Vec3::Y));
            assert!(match (a, b) {
                (Some(a), Some(b)) => (a - b).abs() < 0.05,
                (None, None) => true,
                _ => false,
            }, "at {p}: incremental {a:?}, fresh {b:?}");
        }
        let _ = std::fs::remove_dir_all(&root);
    }

    /// Thin horizontal slabs (12 mm planks with 3 mm gaps, a table top)
    /// get their baked light: the volume (looked up as the shader does,
    /// `gi_volume::lookup`) within 15 % of the path-traced lightmap at
    /// shaded points, and the floor never under half the wall base. The
    /// regression of probes moved into plank gaps (floor tops went black).
    /// GPU when there is one (take the GPU lock), else the CPU.
    #[test]
    fn thin_plank_floor_gets_its_light() {
        let f = plank_room();
        let prop = &f.props[0];
        let names = crate::feature::group_names(prop);
        let inputs = GiInputs {
            groups: names.iter().map(|g| GiGroup { name: format!("plank-room/room/{g}"), built_from: "", prop, group: g, matrix: Mat4::IDENTITY }).collect(),
            lamps: Vec::new(),
            // 60° up, behind the back wall: the patch lands near the window.
            sun_towards: Vec3::new(0.0, 0.866, -0.5),
            sun_color: Vec3::ONE,
            ambient: 0.3,
        };
        let quality = QUALITIES[1];
        let settings = settings(&inputs, quality);
        let job = Job { groups: inputs.groups.iter().map(|g| (g.name.clone(), g.prop.clone(), g.group.to_string(), g.matrix)).collect() };
        let (scene, room) = job.build(&bake::Progress::default()).unwrap();
        let mut settings = settings;
        detail(&mut settings, room);
        let mut regions = regions(&scene, room, quality);
        // The hard case: a layer of fine probes at the planks' mid-height, so
        // some sit in the 3 mm gaps and the rest inside planks.
        let fine = bake::ProbeGrid::new(regions[0].lo, regions[0].hi, regions[0].spacing, regions[0].max_probes);
        let shift = (-0.006 - fine.origin.y).rem_euclid(fine.spacing);
        regions[0].lo.y += shift;
        regions[0].hi.y += shift;
        let volume_grids = regions.len();
        // The reference: one probe of 4096 rays a centimetre above each
        // test point (path traced, L2 SH), besides the lightmap.
        let points = [
            ("floor front", Vec3::new(-0.6, 0.0, 0.9)),
            ("floor middle", Vec3::new(0.05, 0.0, 0.3)),
            ("floor right", Vec3::new(0.6, 0.0, 0.0)),
            ("table top", Vec3::new(0.8, 0.75, 0.6)),
        ];
        for (_, p) in points {
            let at = p + Vec3::Y * 0.01;
            regions.push(bake::ProbeRegion { lo: at, hi: at, spacing: 0.01, max_probes: 8, rays: 4096, depth: 0.6 });
        }
        let gpu = bake::open_ray_query_device();
        let ctx = gpu.as_ref().map(|g| bake::GpuContext { device: &g.device, queue: &g.queue, name: g.adapter_name.clone() });
        let mut settings = settings;
        if ctx.is_none() {
            settings.backend = bake::Backend::Cpu;
        }
        let (baked, all) = bake::bake_regions(&scene, &settings, ctx, &bake::Progress::default(), &regions).unwrap();
        let (grids, references) = all.split_at(volume_grids);
        let in_planks = (0..grids[0].len()).filter(|&i| (-0.012..0.0).contains(&grids[0].position(i).y)).count();
        assert!(in_planks > 0, "no probe layer in the planks");
        let eye = Some(Vec3::new(0.0, 1.6, 1.2));
        let pi = std::f32::consts::PI;
        let volume = |p: Vec3, n: Vec3| crate::render::gi_volume::lookup(&grids, p, n, eye).x;
        let lightmap = |p: Vec3, n: Vec3| baked.light_at(&scene, p, n).map_or(f32::NAN, |l| l.x * pi);
        let wall_base = volume(Vec3::new(0.0, 0.1, 1.5), Vec3::NEG_Z);
        let mut worst = 0.0f32;
        for (k, (name, p)) in points.into_iter().enumerate() {
            let v = volume(p, Vec3::Y);
            // Diagnostics: the nearest fine probe's L1 and L2 irradiance.
            let g = &grids[0];
            let c = ((p + Vec3::Y * 0.05 - g.origin) / g.spacing).round().as_uvec3().min(g.dims - glam::UVec3::ONE);
            let i = ((c.z * g.dims.y + c.y) * g.dims.x + c.x) as usize;
            let s = bake::ProbeSample { sh: g.sh[i], sun_visibility: 1.0 };
            eprintln!("  nearest probe {:?} valid {} offset {:?}: L2 {:.4}, L1 {:.4}", g.origin + c.as_vec3() * g.spacing, g.valid[i], g.offset[i], s.irradiance(Vec3::Y).x, g.sh[i][0].x * 0.282095 + g.sh[i][1].x * 0.488603);
            let r = references[k].sample(p + Vec3::Y * 0.01).irradiance(Vec3::Y).x;
            let error = (v - r).abs() / r.max(1e-4);
            worst = worst.max(error);
            eprintln!(
                "{name}: volume {v:.4}, path traced {r:.4} ({:+.0} %), lightmap {:.4}, wall base {wall_base:.4}",
                (v / r - 1.0) * 100.0,
                lightmap(p, Vec3::Y)
            );
            assert!(error < 0.15, "{name}: volume {v} vs path traced {r}");
            if name.starts_with("floor") {
                assert!(v >= 0.5 * wall_base, "{name}: floor {v} under half the wall base {wall_base}");
            }
        }
        eprintln!("worst error {:.1} %", worst * 100.0);
    }

    /// A street canyon like the city behind the room: two rows of 9 m
    /// buildings either side of a 10 m road with sidewalks, a tree canopy
    /// (a `fabric` blob on a trunk) over one sidewalk, the sun low across
    /// the street. Points in shadow (the road and sidewalk under a facade's
    /// shadow, under the tree, a facade facing away from the sun) get their
    /// sky and bounce: the volume as the shader reads it within 15 % of a
    /// path-traced reference, and the shadowed road at least 8 % of the
    /// sunlit road (sun plus sky). The regression: shadowed street points
    /// near black. GPU when there is one (take the GPU lock), else the CPU.
    #[test]
    fn street_canyon_shadows_get_sky_and_bounce() {
        let mut parts = vec![
            // Road and sidewalks (kerbs a little higher).
            serde_json::json!({"shape": "box", "size": [50, 0.1, 10], "pos": [0, -0.05, 0], "color": "#4a4a4c", "material": "concrete"}),
            serde_json::json!({"shape": "box", "size": [50, 0.15, 3], "pos": [0, 0.075, 6.5], "color": "#9a958c", "material": "concrete"}),
            serde_json::json!({"shape": "box", "size": [50, 0.15, 3], "pos": [0, 0.075, -6.5], "color": "#9a958c", "material": "concrete"}),
            // Tree: trunk and canopy over the far sidewalk.
            serde_json::json!({"shape": "cylinder", "size": [0.3, 3.0, 0.3], "pos": [4, 1.5, -6.5], "color": "#5a4630"}),
            serde_json::json!({"shape": "sphere", "size": [3.2, 2.4, 3.2], "pos": [4, 4.0, -6.5], "color": "#4f6b3a", "material": "fabric"}),
        ];
        // Building rows: separate blocks with a gap, facades at z = ±8.
        for side in [-1.0f32, 1.0] {
            for x in [-20.0f32, -6.0, 8.0, 22.0] {
                parts.push(serde_json::json!({"shape": "box", "size": [12, 9, 8], "pos": [x, 4.5, side * 12.0], "color": "#b8afa2", "material": "plaster"}));
            }
        }
        let f: crate::feature::Feature = serde_json::from_value(serde_json::json!({
            "id": "canyon", "title": "canyon", "icon": "C", "props": [{"id": "street", "parts": parts}]
        }))
        .unwrap();
        f.validate().unwrap();
        let prop = &f.props[0];
        let names = crate::feature::group_names(prop);
        // Sun 50° up, from the +z side across the street: the +z row's
        // shadow covers its sidewalk and the road down to z = 0.5.
        let sun_towards = Vec3::new(0.0, 0.766, 0.643).normalize();
        let inputs = GiInputs {
            groups: names.iter().map(|g| GiGroup { name: format!("canyon/street/{g}"), built_from: "", prop, group: g, matrix: Mat4::IDENTITY }).collect(),
            lamps: Vec::new(),
            sun_towards,
            sun_color: Vec3::ONE,
            ambient: 0.3,
        };
        let quality = QUALITIES[0];
        let job = Job { groups: inputs.groups.iter().map(|g| (g.name.clone(), g.prop.clone(), g.group.to_string(), g.matrix)).collect() };
        let (scene, room) = job.build(&bake::Progress::default()).unwrap();
        assert!(room.is_none(), "a street is not a room");
        let mut settings = settings(&inputs, quality);
        detail(&mut settings, room);
        let mut regions = regions(&scene, room, quality);
        let volume_grids = regions.len();
        // (name, point, normal); the first is the sunlit road.
        let points = [
            ("sunlit road", Vec3::new(-2.0, 0.0, -3.0), Vec3::Y),
            ("road in facade shadow", Vec3::new(-2.0, 0.0, 4.0), Vec3::Y),
            ("sidewalk in facade shadow", Vec3::new(-2.0, 0.15, 6.5), Vec3::Y),
            ("sidewalk under the tree", Vec3::new(4.3, 0.15, -6.3), Vec3::Y),
            ("shadowed facade", Vec3::new(-6.0, 2.0, 7.99), Vec3::NEG_Z),
        ];
        for (_, p, n) in points {
            let at = p + n * 0.05;
            regions.push(bake::ProbeRegion { lo: at, hi: at, spacing: 0.01, max_probes: 8, rays: 4096, depth: 2.0 });
        }
        let gpu = bake::open_ray_query_device();
        let ctx = gpu.as_ref().map(|g| bake::GpuContext { device: &g.device, queue: &g.queue, name: g.adapter_name.clone() });
        if ctx.is_none() {
            settings.backend = bake::Backend::Cpu;
        }
        let (_, all) = bake::bake_regions(&scene, &settings, ctx, &bake::Progress::default(), &regions).unwrap();
        let (grids, references) = all.split_at(volume_grids);
        // A street camera, above the road.
        let eye = Some(Vec3::new(0.0, 6.0, -30.0));
        let volume = |p: Vec3, n: Vec3| crate::render::gi_volume::lookup(grids, p, n, eye).x;
        // Direct sun on the test points (the buildings are the only
        // casters that can reach them; the tree's shadow falls on the far
        // row): slab test against the boxes.
        let boxes: Vec<(Vec3, Vec3)> = [-1.0f32, 1.0]
            .into_iter()
            .flat_map(|side| [-20.0f32, -6.0, 8.0, 22.0].map(|x| (Vec3::new(x - 6.0, 0.0, side * 12.0 - 4.0), Vec3::new(x + 6.0, 9.0, side * 12.0 + 4.0))))
            .collect();
        let sun = |p: Vec3, n: Vec3| {
            let o = p + n * 0.02;
            let blocked = boxes.iter().any(|(lo, hi)| {
                let inv = sun_towards.recip();
                let (a, b) = ((*lo - o) * inv, (*hi - o) * inv);
                let (near, far) = (a.min(b).max_element(), a.max(b).min_element());
                far > near.max(0.0)
            });
            if blocked { 0.0 } else { n.dot(sun_towards).max(0.0) }
        };
        let sunlit = sun(points[0].1, Vec3::Y) + volume(points[0].1, Vec3::Y);
        let mut worst = 0.0f32;
        for (k, (name, p, n)) in points.into_iter().enumerate() {
            let v = volume(p, n);
            let r = references[k].sample(p + n * 0.05).irradiance(n).x;
            let error = (v - r).abs() / r.max(1e-4);
            eprintln!("{name}: sun {:.3}, volume {v:.4}, path traced {r:.4} ({:+.0} %), share of the sunlit road {:.1} %", sun(p, n), (v / r - 1.0) * 100.0, (sun(p, n) + v) / sunlit * 100.0);
            if k > 0 {
                assert!(name.contains("tree") || sun(p, n) == 0.0, "{name} is not in shadow");
                worst = worst.max(error);
                assert!(error < 0.15, "{name}: volume {v} vs path traced {r}");
                if name.starts_with("road") {
                    assert!(v >= 0.08 * sunlit, "{name}: {v} under 8 % of the sunlit road {sunlit}");
                }
            }
        }
        eprintln!("worst error {:.1} %", worst * 100.0);
    }

    /// A window's volume file (`GI_FILE`, a `.gibake`): the floor's light
    /// along a line, with the probes around it. Diagnostics, no GPU.
    #[test]
    #[ignore]
    fn inspect_volume_file() {
        let Ok(path) = std::env::var("GI_FILE") else { return };
        let bytes = std::fs::read(&path).unwrap();
        let key = u64::from_le_bytes(bytes[8..16].try_into().unwrap());
        let grids = bake::cache::decode_volume(&bytes, key).expect("decodes");
        let g = &grids[0];
        eprintln!("fine: origin {} spacing {} dims {}", g.origin, g.spacing, g.dims);
        let eye = Some(Vec3::new(0.0, 4.0, 8.0));
        let (mut lit, mut inside) = (0usize, 0usize);
        for i in 0..g.len() {
            let q = g.position(i);
            if q.x.abs() < 4.9 && q.z > -1.3 && q.z < 4.5 && q.y > 0.05 && q.y < 2.7 && g.valid[i] {
                inside += 1;
                lit += (g.sun_visibility[i] > 0.5) as usize;
            }
        }
        eprintln!("room probes {inside}, in the sun {lit}");
        for p in [Vec3::new(0.3, 1.3, -1.0), Vec3::new(0.3, 1.3, -1.6), Vec3::new(0.3, 1.3, -2.5), Vec3::new(0.3, 1.3, 1.0)] {
            let at = |n: Vec3| crate::render::gi_volume::lookup(&grids, p, n, eye).x;
            eprintln!("air {p}: -z {:.4} +z {:.4} up {:.4} down {:.4}", at(Vec3::NEG_Z), at(Vec3::Z), at(Vec3::Y), at(Vec3::NEG_Y));
        }
        for z in [-0.5f32, 0.5, 1.5, 2.5, 3.5] {
            let p = Vec3::new(0.3, 0.0, z);
            let e = crate::render::gi_volume::lookup(&grids, p, Vec3::Y, eye);
            let side = crate::render::gi_volume::lookup(&grids, p + Vec3::Y * 0.3, Vec3::X, eye);
            eprintln!("floor z {z}: up {:.4}, 0.3 m up facing +x {:.4}", e.x, side.x);
            let c = ((p - g.origin) / g.spacing).floor().as_ivec3();
            for dy in 0..3 {
                let q = c + glam::IVec3::new(0, dy, 0);
                if q.min_element() < 0 || q.x >= g.dims.x as i32 || q.y >= g.dims.y as i32 || q.z >= g.dims.z as i32 {
                    continue;
                }
                let i = ((q.z as u32 * g.dims.y + q.y as u32) * g.dims.x + q.x as u32) as usize;
                let s = bake::ProbeSample { sh: g.sh[i], sun_visibility: 1.0 };
                let d = g.depth[i][bake::probes::oct_texel(Vec3::NEG_Y)];
                eprintln!(
                    "   probe y {:.3} valid {} offset {:.3} up {:.4} down-depth {:.3}",
                    g.origin.y + q.y as f32 * g.spacing,
                    g.valid[i],
                    g.offset[i],
                    s.irradiance(Vec3::Y).x,
                    d[0]
                );
            }
        }
    }

    /// Colour of the bounce: a white room (plaster-white, linear 0.86) with
    /// a saturated orange floor (linear 0.5, 0.3, 0.14: R:B 3.6) and white
    /// sun and sky through an opening. A wall's baked irradiance must have
    /// the path-traced reference's R:B within 5 % (the reference: a 4096-ray
    /// probe 1 cm off the wall; walls see the sunlit floor and the white
    /// ceiling and sky, so R:B lands between 1 and 3.6).
    #[test]
    fn bounce_colour_matches_the_path_traced_reference() {
        let white = "#EEEEEE";
        let orange = format!("#{:02X}{:02X}{:02X}", (0.5f32.powf(1.0 / 2.2) * 255.0).round() as u8, (0.3f32.powf(1.0 / 2.2) * 255.0).round() as u8, (0.14f32.powf(1.0 / 2.2) * 255.0).round() as u8);
        let parts = vec![
            serde_json::json!({"shape": "box", "size": [3.3, 0.05, 3.3], "pos": [0, -0.025, 0], "color": orange}),
            serde_json::json!({"shape": "box", "size": [3.3, 0.08, 3.3], "pos": [0, 2.54, 0], "color": white}),
            serde_json::json!({"shape": "box", "size": [0.15, 2.6, 3.3], "pos": [-1.575, 1.27, 0], "color": white}),
            serde_json::json!({"shape": "box", "size": [0.15, 2.6, 3.3], "pos": [1.575, 1.27, 0], "color": white}),
            serde_json::json!({"shape": "box", "size": [3.3, 2.6, 0.15], "pos": [0, 1.27, 1.575], "color": white}),
            serde_json::json!({"shape": "box", "size": [3.3, 0.8, 0.15], "pos": [0, 0.4, -1.575], "color": white}),
            serde_json::json!({"shape": "box", "size": [3.3, 0.8, 0.15], "pos": [0, 2.2, -1.575], "color": white}),
            serde_json::json!({"shape": "box", "size": [1.05, 1.0, 0.15], "pos": [-1.125, 1.3, -1.575], "color": white}),
            serde_json::json!({"shape": "box", "size": [1.05, 1.0, 0.15], "pos": [1.125, 1.3, -1.575], "color": white}),
        ];
        let f: crate::feature::Feature = serde_json::from_value(serde_json::json!({"id": "orange-room", "title": "o", "icon": "O", "props": [{"id": "room", "parts": parts}]})).unwrap();
        let prop = &f.props[0];
        let names = crate::feature::group_names(prop);
        let inputs = GiInputs {
            groups: names.iter().map(|g| GiGroup { name: format!("orange-room/room/{g}"), built_from: "", prop, group: g, matrix: Mat4::IDENTITY }).collect(),
            lamps: Vec::new(),
            sun_towards: Vec3::new(0.0, 0.6, -0.8).normalize(),
            sun_color: Vec3::ONE,
            ambient: 0.3,
        };
        let quality = QUALITIES[1];
        let mut settings = settings(&inputs, quality);
        let job = Job { groups: inputs.groups.iter().map(|g| (g.name.clone(), g.prop.clone(), g.group.to_string(), g.matrix)).collect() };
        let (scene, room) = job.build(&bake::Progress::default()).unwrap();
        detail(&mut settings, room);
        let mut regions = regions(&scene, room, quality);
        let volume_grids = regions.len();
        let points = [("left wall", Vec3::new(-1.5, 1.2, 0.4), Vec3::X), ("front wall", Vec3::new(0.2, 1.0, 1.5), Vec3::NEG_Z), ("ceiling", Vec3::new(0.0, 2.5, 0.3), Vec3::NEG_Y)];
        for (_, p, n) in points {
            let at = p + n * 0.01;
            regions.push(bake::ProbeRegion { lo: at, hi: at, spacing: 0.01, max_probes: 8, rays: 4096, depth: 0.6 });
        }
        let gpu = bake::open_ray_query_device();
        let ctx = gpu.as_ref().map(|g| bake::GpuContext { device: &g.device, queue: &g.queue, name: g.adapter_name.clone() });
        if ctx.is_none() {
            settings.backend = bake::Backend::Cpu;
        }
        let (_, all) = bake::bake_regions(&scene, &settings, ctx, &bake::Progress::default(), &regions).unwrap();
        let (grids, references) = all.split_at(volume_grids);
        for (k, (name, p, n)) in points.into_iter().enumerate() {
            let v = crate::render::gi_volume::lookup(grids, p, n, Some(Vec3::new(0.0, 1.6, 1.2)));
            let r = references[k].sample(p + n * 0.01).irradiance(n);
            let (rv, rr) = (v.x / v.z.max(1e-6), r.x / r.z.max(1e-6));
            eprintln!("{name}: volume {v:.4} R:B {rv:.2}, path traced {r:.4} R:B {rr:.2}");
            assert!((rv / rr - 1.0).abs() < 0.05, "{name}: R:B {rv} vs path traced {rr}");
            assert!(rr > 1.0 && rr < 3.6, "{name}: reference R:B {rr} outside the white..orange range");
        }
    }

    /// The albedo the bake reads from feature parts (texgen materials and
    /// plain colours) matches the part colour in linear terms: no double
    /// sRGB decode. Plaster #EEEAE3 is near neutral; wood keeps R:B of its
    /// colour (within the texture's own variation).
    #[test]
    fn bake_albedo_matches_the_part_colour() {
        let lin = |c: f32| c.powf(2.2);
        let mean_albedo = |color: &str, material: Option<&str>| -> Vec3 {
            let mut part = serde_json::json!({"shape": "box", "size": [1.0, 1.0, 1.0], "pos": [0, 0, 0], "color": color});
            if let Some(m) = material {
                part["material"] = serde_json::json!(m);
            }
            let f: crate::feature::Feature = serde_json::from_value(serde_json::json!({"id": "a", "title": "a", "icon": "A", "props": [{"id": "p", "parts": [part]}]})).unwrap();
            let s = group_scene(&f.props[0], "", "a", Mat4::IDENTITY).unwrap();
            let mats = bake::surface::Materials::new(&s);
            let (mut sum, mut n) = (Vec3::ZERO, 0.0);
            for d in &s.draws {
                let stream = &s.streams[d.stream];
                for &i in d.indices.iter().step_by(7) {
                    let v = &stream.vertices[i as usize];
                    let uv = glam::Vec2::from(v.uv);
                    sum += mats.at(&s, &s.materials[d.material], uv, uv, glam::Vec4::ONE).albedo;
                    n += 1.0;
                }
            }
            sum / n
        };
        for (color, material, rgb) in [
            ("#EEEAE3", Some("plaster"), [0xEE, 0xEA, 0xE3]),
            ("#EEEAE3", None, [0xEE, 0xEA, 0xE3]),
            ("#BE966A", Some("wood"), [0xBE, 0x96, 0x6A]),
            ("#BE966A", None, [0xBE, 0x96, 0x6A]),
        ] {
            let a = mean_albedo(color, material);
            let want = Vec3::from_array(rgb.map(|c| lin(c as f32 / 255.0)));
            eprintln!("{color} {material:?}: bake albedo {a:.3} (R:B {:.2}), linear colour {want:.3} (R:B {:.2})", a.x / a.z.max(1e-4), want.x / want.z);
            let ratio = (a.x / a.z.max(1e-4)) / (want.x / want.z);
            assert!((0.8..1.25).contains(&ratio), "{color} {material:?}: R:B {} vs {}", a.x / a.z, want.x / want.z);
        }
    }

    #[test]
    fn strips_become_rows_of_points_and_spots_keep_their_cone() {
        let strip = crate::render::Lamp::plain(pbr::PunctualLight {
            kind: pbr::LightKind::Strip { half: Vec3::new(1.0, 0.0, 0.0), radius: 0.01 },
            position: Vec3::new(0.0, 2.0, 0.0),
            direction: Vec3::NEG_Y,
            color: Vec3::ONE,
            intensity: 2.0,
            range: Some(4.0),
        });
        let spot = crate::render::Lamp::plain(pbr::PunctualLight {
            kind: pbr::LightKind::Spot { inner_cone: 0.2, outer_cone: 0.5 },
            position: Vec3::ZERO,
            direction: Vec3::NEG_Y,
            color: Vec3::new(1.0, 0.5, 0.25),
            intensity: 4.0,
            range: None,
        });
        let lights = bake_lights(&[strip, spot]);
        assert_eq!(lights.len(), 5);
        let total: Vec3 = lights[..4].iter().map(|l| l.color).sum();
        assert!((total - Vec3::splat(2.0)).length() < 1e-5);
        assert!((lights[0].position.x + 0.75).abs() < 1e-5 && (lights[3].position.x - 0.75).abs() < 1e-5);
        assert_eq!(lights[4].cone, Some((0.2f32.cos(), 0.5f32.cos())));
        assert_eq!(lights[4].color, Vec3::new(4.0, 2.0, 1.0));
    }
}
