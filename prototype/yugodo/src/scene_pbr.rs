//! Scenes with physically based shading.
//!
//! A scene file (glTF / GLB, not VRM) is read by the `scene` crate and drawn
//! by the `pbr` crate: glTF metallic-roughness materials, the file's point
//! and spot lights, the main light of the light card as the sun, and a
//! procedural sky for the background and the ambient light. Characters keep
//! MToon.
//!
//! Scene and characters share one render pass (the scene's pipelines are
//! built for that pass: same sample count, reverse-Z depth, and the part-ID
//! and distance targets left untouched), so the multisampled targets are
//! never stored and loaded between them. Order inside the pass: the scene's
//! opaque and cut-out draws, the characters' opaque draws, the sky (only
//! where nothing was drawn), then every blended draw of both, sorted far to
//! near.
//!
//! Walls and furniture between the camera and the characters are left out
//! per pixel (the cutaway, see [`CUTAWAY_MARGIN`]), so the camera can be
//! anywhere — outside the room, behind the sofa — and the characters stay
//! in view; the near plane itself stays a few millimetres from the lens.
//!
//! Loading runs on a worker thread ([`SceneLoader`]): reading the file,
//! decoding the textures (in parallel) and creating the GPU resources all
//! happen there, with the same device and queue; the window thread only
//! receives the finished [`GpuModel`].
//!
//! This file is a child module of `render` (it uses the renderer's private
//! types).

use super::{CharacterUniform, DISTANCE_FORMAT, Gpu, GpuModel, PART_FORMAT, ProbeLight, ShadowMode, UploadStats};
use crate::Res;
use crate::camera::{Camera, Subject};
use crate::light::Lighting;
use crate::scenery::{self, SceneFacts};
use glam::{Mat4, Vec3};
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::sync::atomic::{AtomicU64, Ordering};

#[path = "scene_bake.rs"]
pub mod scene_bake;
use std::time::{Duration, Instant};
use wgpu::util::DeviceExt;

/// How the scene looks (the scene card).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct SceneLook {
    /// Scene brightness in EV; the characters are not changed.
    pub exposure_ev: f32,
    /// The procedural sky behind the scene; off shows the background colour.
    pub sky: bool,
    /// Sky light falling on the scene, as a fraction of the main light.
    pub ambient: f32,
    /// Leave out the walls and furniture that stand between the camera and
    /// the characters (see [`CUTAWAY_MARGIN`]).
    pub cutaway: bool,
}

impl Default for SceneLook {
    fn default() -> Self {
        SceneLook {
            exposure_ev: 0.0,
            sky: true,
            ambient: 0.3,
            cutaway: true,
        }
    }
}

/// The cutaway keeps the characters' box (grown by this many metres to the
/// sides and above; the bottom stays at their feet, so the floor in front
/// of them stays) in view: scene geometry whose line of sight from the
/// camera still reaches that box behind it is not drawn. Unlike a near
/// plane, this works at any camera angle and cuts nothing else.
const CUTAWAY_MARGIN: f32 = 0.1;

/// Point and spot lights of a file are in candela; an interior lit by them
/// gets roughly this many lux where the main light (the sun) gives 1.
const INDOOR_LUX: f32 = 300.0;
/// While the light moves, the environment (sky cube, irradiance, specular
/// prefilter: about 14 ms) is rebuilt at most this often.
const ENVIRONMENT_INTERVAL: Duration = Duration::from_millis(150);

/// A scene's GPU part, inside its [`GpuModel`].
pub struct SceneGpu {
    state: Mutex<SceneState>,
    /// Different for every loaded scene (the static shadow map's key); a
    /// new one when the scene is replaced by its lightmapped version.
    id: AtomicU64,
    /// The file it was read from, for baking.
    source: Option<SceneSource>,
}

/// Where a scene came from, and where its bakes are cached.
struct SceneSource {
    path: PathBuf,
    cache_dir: PathBuf,
}

/// Ids of loaded scenes.
static NEXT_SCENE: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);

struct SceneState {
    scene: pbr::GpuScene,
    look: SceneLook,
    /// The main light the light buffer was last written for.
    lit_by: Option<Vec3>,
    /// `Gpu::lamps_version` its lights were last written with.
    lit_lamps: u64,
    /// Draw calls of the last frame (after culling).
    drawn: u32,
    /// The bake the scene's lightmap comes from (see `scene_bake`).
    baked: Option<scene_bake::AppliedBake>,
    /// The bake matches the light and the scene's turn: lit by it.
    use_lightmap: bool,
}

impl SceneGpu {
    fn id(&self) -> u64 {
        self.id.load(Ordering::Relaxed)
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, SceneState> {
        self.state.lock().unwrap_or_else(|poisoned| poisoned.into_inner())
    }

    pub fn set_look(&self, look: SceneLook) {
        self.lock().look = look;
    }

    pub fn look(&self) -> SceneLook {
        self.lock().look
    }

    /// World box of the scene at its current place.
    pub fn world_bounds(&self) -> (Vec3, Vec3) {
        self.lock().scene.world_bounds()
    }

    /// Draw calls of the last frame, after culling.
    pub fn drawn(&self) -> u32 {
        self.lock().drawn
    }

    /// Draw calls before culling (repeated meshes drawn instanced count once).
    pub fn draw_calls(&self) -> usize {
        self.lock().scene.draw_calls
    }

    pub fn instances(&self) -> usize {
        self.lock().scene.instances
    }

    fn set_placement(&self, queue: &wgpu::Queue, placement: Mat4) {
        let mut locked = self.lock();
        if locked.scene.placement() != placement {
            locked.scene.set_placement(queue, placement);
            // The file's lights move with it.
            locked.lit_by = None;
        }
    }
}

/// The renderer's shared PBR state.
pub struct PbrState {
    renderer: pbr::PbrRenderer,
    /// Sun direction and ambient of the current environment.
    environment: (Vec3, f32),
    built_at: Instant,
    /// The light of "PBR 寫實" characters (same environment, same lights).
    character_light: Option<CharacterLight>,
    /// Group 2 of the MToon pipelines: the shadow maps (and the scene's
    /// acceleration structure with ray query), for the scene with this id
    /// (0: none).
    mtoon_shadow_group: Option<(u64, wgpu::BindGroup)>,
    /// Baked lighting (the quality card's "烘焙" choices).
    bake: scene_bake::BakeControl,
}

/// The shadows of one frame, decided before the frame's passes.
#[derive(Clone)]
pub(super) struct ShadowPlan {
    /// Draw the static map this frame (it is stale), with this view; `None`
    /// keeps it.
    draw_static: Option<Mat4>,
    /// The characters' map: its view (also in the globals), drawn every
    /// frame when shadows are on.
    pub dynamic_view_proj: Mat4,
    /// The city's view of the static map (no scene file; identity when
    /// unused), in the globals for `vs_shadow_city`.
    pub city_view_proj: Mat4,
    /// Draw the city into the static map this frame: these models.
    draw_city: Option<Vec<usize>>,
    /// The scene casts into the static map (else it is drawn empty).
    static_casters: bool,
    enabled: bool,
    /// Draw the characters into their map (else it stays empty).
    characters_cast: bool,
    /// Group 2 of the MToon pipelines.
    pub mtoon_group: wgpu::BindGroup,
    /// Draw no shadow map at all: the maps the window frame drew are used
    /// as they are (the prop screen, see [`ShadowPlan::reused`]).
    keep_maps: bool,
}

impl ShadowPlan {
    /// This plan for a picture drawn with the same light and characters
    /// that only reads the maps (the live prop screen, drawn just before the
    /// next window frame): its own plan from its culled models changed the
    /// city map's caster key, so the city map was drawn again by the screen
    /// and once more by the window, and the characters' map twice.
    pub(super) fn reused(&self) -> ShadowPlan {
        ShadowPlan { draw_static: None, draw_city: None, keep_maps: true, ..self.clone() }
    }
}

/// Bind group 2 of the "PBR 寫實" character pipelines: the environment
/// (shared with the scene, not rebuilt) and the lights (the sun and the
/// scene's lights, written once per frame).
struct CharacterLight {
    group: wgpu::BindGroup,
    lights: wgpu::Buffer,
    /// Lights `lights` holds.
    capacity: usize,
    count: wgpu::Buffer,
    /// Environment the group was made with.
    version: u64,
    /// Scene whose acceleration structure it binds (0: none).
    scene: u64,
}

/// The lights of a frame: the main light (from the light card, the sun,
/// illuminance 1) and a scene's point and spot lights (the file's
/// directional lights are replaced by the main light), in world space.
/// The feature props' lamps (`lamps`, already placed and scaled) come last.
fn frame_lights(direction: Vec3, scene: Option<&pbr::GpuScene>, lamps: &[pbr::PunctualLight]) -> Vec<pbr::PunctualLight> {
    let mut lights = vec![pbr::PunctualLight {
        kind: pbr::LightKind::Directional,
        position: Vec3::ZERO,
        direction: -direction,
        color: Vec3::ONE,
        intensity: 1.0,
        range: None,
    }];
    if let Some(scene) = scene {
        let placement = scene.placement();
        lights.extend(
            scene
                .file_lights
                .iter()
                .filter(|l| l.kind != pbr::LightKind::Directional)
                .map(|l| pbr::PunctualLight {
                    position: placement.transform_point3(l.position),
                    direction: placement.transform_vector3(l.direction).normalize_or(l.direction),
                    intensity: l.intensity / INDOOR_LUX,
                    ..*l
                }),
        );
    }
    lights.extend_from_slice(lamps);
    lights
}

fn environment(direction: Vec3, ambient: f32) -> pbr::EnvironmentSettings {
    pbr::EnvironmentSettings {
        sky: pbr::SkyParams::default().with_sun_from_light(-direction),
        sky_illuminance: ambient.max(0.0),
        sun_illuminance: 1.0,
    }
}

/// Everything a worker thread needs to load a scene and create its GPU
/// resources. `Send`; made by [`Gpu::scene_loader`].
pub struct SceneLoader {
    device: wgpu::Device,
    queue: wgpu::Queue,
    uploader: pbr::SceneUploader,
    scene_layout: wgpu::BindGroupLayout,
    globals: wgpu::Buffer,
}

impl SceneLoader {
    /// Read `name` from the scenes folder `dir` and upload it.
    pub fn load(&self, dir: &Path, name: &str) -> Res<(GpuModel, SceneFacts)> {
        self.load_with_cache(dir, name, None)
    }

    pub(crate) fn load_with_cache(&self, dir: &Path, name: &str, cache_dir: Option<PathBuf>) -> Res<(GpuModel, SceneFacts)> {
        scenery::validate_scene_name(name)?;
        let started = Instant::now();
        let path = dir.join(name);
        let loaded = scene::load_file(&path)?;
        let facts = scenery::facts(&loaded, name);
        let read_ms = started.elapsed().as_secs_f64() * 1000.0;
        let pbr_scene = pbr::PbrScene::from_scene(loaded);
        let uploaded = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            self.uploader.upload(&self.device, &self.queue, &pbr_scene)
        }))
        .map_err(|_| "scene upload failed".to_string())?;
        let subject = Subject {
            min: pbr_scene.bounds_min,
            max: pbr_scene.bounds_max,
            head: None,
            eyes: None,
        };
        let stats = UploadStats {
            textures: uploaded.textures_uploaded,
            texture_decode_ms: 0.0,
            total_ms: started.elapsed().as_secs_f64() * 1000.0,
            draw_calls: uploaded.draw_calls,
            triangles: uploaded.triangles as u64,
            texture_bytes: uploaded.texture_bytes,
            buffer_bytes: uploaded.buffer_bytes,
        };
        let mut warnings = uploaded.warnings.clone();
        warnings.insert(0, format!("read in {read_ms:.0} ms"));
        let model = self.empty_model(
            subject,
            stats,
            warnings,
            SceneGpu {
                state: Mutex::new(SceneState {
                    scene: uploaded,
                    look: SceneLook::default(),
                    lit_by: None,
                    lit_lamps: 0,
                    drawn: 0,
                    baked: None,
                    use_lightmap: false,
                }),
                id: AtomicU64::new(NEXT_SCENE.fetch_add(1, Ordering::Relaxed)),
                // Bakes are cached next to the scenes folder.
                source: Some(SceneSource {
                    path: path.clone(),
                    cache_dir: cache_dir.unwrap_or_else(|| dir.parent().unwrap_or(dir).join("cache/bake")),
                }),
            },
        );
        Ok((model, facts))
    }

    /// A model with no meshes of its own: the scene draws through `pbr`.
    fn empty_model(&self, subject: Subject, stats: UploadStats, warnings: Vec<String>, scene: SceneGpu) -> GpuModel {
        let buffer = |label: &str, size: usize, usage: wgpu::BufferUsages| {
            self.device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
                label: Some(label),
                contents: &vec![0u8; size],
                usage,
            })
        };
        let storage = wgpu::BufferUsages::STORAGE | wgpu::BufferUsages::COPY_DST;
        let palette_buffer = buffer("scene palette", 64, storage);
        let morph_deltas = buffer("scene morphs", 16, storage);
        let morph_active = buffer("scene active morphs", 4 * super::ACTIVE_STRIDE, storage);
        let character = CharacterUniform::mtoon(0);
        let character_buffer = self.device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
            label: Some("scene character"),
            contents: bytemuck::bytes_of(&character),
            usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
        });
        let scene_group = self.device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("scene"),
            layout: &self.scene_layout,
            entries: &[
                wgpu::BindGroupEntry {
                    binding: 0,
                    resource: self.globals.as_entire_binding(),
                },
                wgpu::BindGroupEntry {
                    binding: 1,
                    resource: palette_buffer.as_entire_binding(),
                },
                wgpu::BindGroupEntry {
                    binding: 2,
                    resource: morph_deltas.as_entire_binding(),
                },
                wgpu::BindGroupEntry {
                    binding: 3,
                    resource: morph_active.as_entire_binding(),
                },
                wgpu::BindGroupEntry {
                    binding: 4,
                    resource: character_buffer.as_entire_binding(),
                },
            ],
        });
        GpuModel {
            streams: Vec::new(),
            instance_count: 1,
            instance_batch: 1,
            scenery: true,
            style_occluder: true,
            palette_buffer,
            palette_half: 0,
            palette_len: 1,
            rest_palette: vec![Mat4::IDENTITY],
            placement: Mutex::new(Mat4::IDENTITY),
            hidden: Mutex::new(Vec::new()),
            shadowless: Mutex::new(Vec::new()),
            offstage: Mutex::new(Vec::new()),
            visible_instances: Mutex::new(None),
            main_hidden: Mutex::new(Vec::new()),
            palette_writes: std::sync::atomic::AtomicU64::new(0),
            palette_copied: std::sync::atomic::AtomicU64::new(u64::MAX),
            gbuffer_bundle: Mutex::new(None),
            palette_layout: Vec::new(),
            root_transform: Mat4::IDENTITY,
            morph_active,
            stream_morphs: Vec::new(),
            index_buffer: buffer("scene indices", 4, wgpu::BufferUsages::INDEX),
            draws: Vec::new(),
            solid_order: Vec::new(),
            scene_group,
            subject,
            stats,
            warnings,
            pbr: Some(scene),
            character: Mutex::new(character),
            character_buffer,
            rt: None,
        }
    }
}

/// What the scene pass needs for one frame, decided before the pass.
pub(super) struct ScenePass {
    frustum: pbr::Frustum,
    sky: bool,
}

impl Gpu {
    fn pbr_state(&mut self) -> &mut PbrState {
        if self.scene_pbr.is_none() {
            let direction = Lighting::default().direction();
            let look = SceneLook::default();
            let renderer = pbr::PbrRenderer::with_config(
                &self.device,
                &self.queue,
                pbr::PassConfig {
                    sample_count: super::SAMPLE_COUNT,
                    reverse_z: true,
                    extra_targets: vec![PART_FORMAT, DISTANCE_FORMAT],
                },
                environment(direction, look.ambient),
            );
            self.scene_pbr = Some(PbrState {
                renderer,
                environment: (direction, look.ambient),
                built_at: Instant::now(),
                character_light: None,
                mtoon_shadow_group: None,
                bake: scene_bake::BakeControl::default(),
            });
        }
        self.scene_pbr.as_mut().expect("just made")
    }

    /// Baked lighting, once per frame before the scene is prepared (see
    /// `scene_bake`).
    pub(super) fn update_bake(&mut self, models: &[&GpuModel], light: &Lighting, post: &fx::Settings) {
        let scene = models.iter().find_map(|m| m.pbr.as_ref());
        let wanted = post.scene_lighting.baked();
        if self.scene_pbr.is_none() && !wanted {
            return;
        }
        let device = self.device.clone();
        let queue = self.queue.clone();
        let loader = self.scene_loader();
        let state = self.pbr_state();
        state.bake.update(&device, &queue, &state.renderer, move || loader, scene, light, wanted);
    }

    /// What the scene card shows about baking (`None` before any scene).
    pub fn bake_status(&self) -> Option<scene_bake::BakeStatus> {
        self.scene_pbr.as_ref().map(|s| s.bake.status())
    }

    /// The scene card's bake buttons.
    pub fn bake_request(&mut self, request: scene_bake::BakeRequest) {
        if let Some(state) = self.scene_pbr.as_mut() {
            state.bake.request(request);
        }
    }

    /// A character's light from the bake's probes, when the scene is lit
    /// by its bake (`None`: live lighting). Sampled at the hips.
    pub fn probe_light(&self, model: &GpuModel) -> Option<ProbeLight> {
        let state = self.scene_pbr.as_ref()?;
        let s = &model.subject;
        let hips = Vec3::new((s.min.x + s.max.x) * 0.5, s.min.y + (s.max.y - s.min.y) * 0.55, (s.min.z + s.max.z) * 0.5);
        state.bake.probe_light(model.placement().transform_point3(hips))
    }

    /// A loader for a worker thread (creates the PBR pipelines the first
    /// time).
    pub fn scene_loader(&mut self) -> SceneLoader {
        let uploader = self.pbr_state().renderer.uploader();
        SceneLoader {
            device: self.device.clone(),
            queue: self.queue.clone(),
            uploader,
            scene_layout: self.scene_layout.clone(),
            globals: self.globals.clone(),
        }
    }

    /// Before the scene pass: pipelines for `samples`, the environment for
    /// the light (rebuilt at most every [`ENVIRONMENT_INTERVAL`] while it
    /// moves), the lights and the frame uniforms. `None` without a scene.
    pub(super) fn prepare_scene(
        &mut self,
        models: &[&GpuModel],
        subject: &Subject,
        camera: &Camera,
        light: &Lighting,
        samples: u32,
    ) -> Option<ScenePass> {
        let scene = models.iter().find_map(|m| m.pbr.as_ref())?;
        let look = scene.look();
        let direction = light.direction();
        let queue = self.queue.clone();
        self.update_environment(direction, look.ambient, samples);
        let lamps = self.prop_lamps.clone();
        let lamps_version = self.lamps_version;
        let state = self.pbr_state();
        let mut locked = scene.lock();
        if locked.lit_by != Some(direction) || locked.lit_lamps != lamps_version {
            // The main light (sun) from the light card; the file's
            // directional lights are replaced by it, its point and spot
            // lights kept on the same scale.
            let lights = frame_lights(direction, Some(&locked.scene), &lamps);
            locked.scene.set_lights(&queue, &lights);
            locked.lit_by = Some(direction);
            locked.lit_lamps = lamps_version;
        }
        let view = pbr::View {
            view: camera.view,
            projection: camera.projection,
            position: camera.eye,
        };
        let frame = pbr::FrameSettings {
            // The main light (1) on a white Lambert surface is 1.0, like a
            // lit MToon surface; the scene card's exposure on top.
            pre_exposure: pbr::pre_exposure(1.0) * 2f32.powf(look.exposure_ev.clamp(-10.0, 10.0)),
            background: look.sky,
            cutaway: look.cutaway.then(|| {
                let grow = Vec3::new(CUTAWAY_MARGIN, 0.0, CUTAWAY_MARGIN);
                (subject.min - grow, subject.max + Vec3::splat(CUTAWAY_MARGIN))
            }),
            lightmap: locked.use_lightmap,
            ..pbr::FrameSettings::default()
        };
        state.renderer.prepare(&queue, &locked.scene, &view, &frame);
        Some(ScenePass {
            frustum: pbr::Frustum::from_view_proj(camera.view_proj),
            sky: look.sky,
        })
    }

    /// Rebuild the environment for this sun and ambient when they changed
    /// (at most every [`ENVIRONMENT_INTERVAL`] while they move), and use
    /// `samples` MSAA samples.
    fn update_environment(&mut self, direction: Vec3, ambient: f32, samples: u32) {
        let device = self.device.clone();
        let queue = self.queue.clone();
        let state = self.pbr_state();
        state.renderer.use_sample_count(&device, samples);
        let (built_direction, built_ambient) = state.environment;
        let changed = built_direction.angle_between(direction) > 0.2_f32.to_radians() || (built_ambient - ambient).abs() > 1e-4;
        if changed && state.built_at.elapsed() >= ENVIRONMENT_INTERVAL {
            state.renderer.set_environment(&device, &queue, environment(direction, ambient));
            state.environment = (direction, ambient);
            state.built_at = Instant::now();
        }
    }

    /// The light of "PBR 寫實" characters this frame (bind group 2 of their
    /// pipelines): the same environment and lights as the scene, or without
    /// a scene the default sun and sky (the scene card's default ambient).
    pub(super) fn prepare_character_light(&mut self, models: &[&GpuModel], light: &Lighting, samples: u32) -> Option<wgpu::BindGroup> {
        let direction = light.direction();
        let scene = models.iter().find_map(|m| m.pbr.as_ref());
        let ambient = scene.map_or(SceneLook::default().ambient, |s| s.look().ambient);
        self.update_environment(direction, ambient, samples);
        let mut lights = {
            let locked = scene.map(|s| s.lock());
            frame_lights(direction, locked.as_ref().map(|l| &l.scene), &self.prop_lamps)
        };
        // The sun's colour (golden hour, quality card "陽光與空氣").
        if let Some(sun) = lights.first_mut() {
            sun.color = self.sun_color;
        }
        let device = self.device.clone();
        let queue = self.queue.clone();
        let layout = self.lighting_layout.clone();
        // The lamps (last in `lights`) as render/lamp_fx.rs packs them (soft
        // core, cookie, shadow slot), and their shadow maps.
        let lamp_maps = self.lamp_fx.bindings();
        let lamp_bytes = self.lamp_fx.light_bytes().to_vec();
        // The reflection probe (render/reflection.rs; bindings 20, 21).
        let reflection = (self.reflection.cube_view.clone(), self.reflection.uniform.clone());
        // The props' TLAS and hit table for ray tracing (render/rt_props.rs).
        let (rt_tlas, rt_key) = self.rt_sun_binding();
        // Binding 30 is in the layout whenever the device can trace: before
        // the props' hit table exists, bind a small empty one (else the group
        // has one binding too few and every character draw is invalid).
        let rt_info = if self.ray_query {
            Some(self.rt_info_binding().unwrap_or_else(|| {
                self.device.create_buffer(&wgpu::BufferDescriptor { label: Some("rt props info (empty)"), size: 16, usage: wgpu::BufferUsages::STORAGE, mapped_at_creation: false })
            }))
        } else {
            None
        };
        let rt_info_real = self.rt_info_binding().is_some();
        let state = self.pbr_state();
        let version = state.renderer.environment_version();
        let scene_id = scene.map_or(0, |s| s.id()).wrapping_add(rt_key << 40).wrapping_add(u64::from(rt_info_real) << 62);
        let stale = state.character_light.as_ref().is_none_or(|c| c.capacity < lights.len() || c.version != version || c.scene != scene_id);
        if stale {
            let capacity = lights.len().max(4);
            let buffer = |label: &str, size: u64, usage: wgpu::BufferUsages| {
                device.create_buffer(&wgpu::BufferDescriptor { label: Some(label), size, usage, mapped_at_creation: false })
            };
            let (light_buffer, count) = match state.character_light.take() {
                Some(old) if old.capacity >= lights.len() => (old.lights, old.count),
                _ => (
                    buffer("character lights", pbr::LIGHT_SIZE * capacity as u64, wgpu::BufferUsages::STORAGE | wgpu::BufferUsages::COPY_DST),
                    buffer("character light count", 16, wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST),
                ),
            };
            let capacity = (light_buffer.size() / pbr::LIGHT_SIZE) as usize;
            let env = state.renderer.environment_bindings();
            let shadows = state.renderer.shadows();
            let scene_lock = scene.map(|s| s.lock());
            let tlas = scene_lock.as_ref().and_then(|l| l.scene.tlas()).or(rt_tlas.as_ref()).or(state.renderer.empty_tlas());
            let group = device.create_bind_group(&wgpu::BindGroupDescriptor {
                label: Some("character lighting"),
                layout: &layout,
                entries: &[
                    wgpu::BindGroupEntry { binding: 0, resource: wgpu::BindingResource::TextureView(&env.specular) },
                    wgpu::BindGroupEntry { binding: 1, resource: wgpu::BindingResource::Sampler(&env.sampler) },
                    wgpu::BindGroupEntry { binding: 2, resource: env.uniform.as_entire_binding() },
                    wgpu::BindGroupEntry { binding: 3, resource: light_buffer.as_entire_binding() },
                    wgpu::BindGroupEntry { binding: 4, resource: count.as_entire_binding() },
                    wgpu::BindGroupEntry { binding: 5, resource: wgpu::BindingResource::TextureView(&shadows.static_view) },
                    wgpu::BindGroupEntry { binding: 6, resource: wgpu::BindingResource::TextureView(&shadows.dynamic_view) },
                    wgpu::BindGroupEntry { binding: 7, resource: wgpu::BindingResource::Sampler(&shadows.sampler) },
                    wgpu::BindGroupEntry { binding: 8, resource: shadows.uniform.as_entire_binding() },
                    wgpu::BindGroupEntry { binding: 11, resource: wgpu::BindingResource::TextureView(&lamp_maps.0) },
                    wgpu::BindGroupEntry { binding: 12, resource: lamp_maps.1.as_entire_binding() },
                    wgpu::BindGroupEntry { binding: 20, resource: wgpu::BindingResource::TextureView(&reflection.0) },
                    wgpu::BindGroupEntry { binding: 21, resource: reflection.1.as_entire_binding() },
                ]
                .into_iter()
                .chain(rt_info.as_ref().map(|b| wgpu::BindGroupEntry { binding: 30, resource: b.as_entire_binding() }))
                .chain(tlas.map(|t| wgpu::BindGroupEntry { binding: 9, resource: t.as_binding() }))
                .collect::<Vec<_>>(),
            });
            drop(scene_lock);
            state.character_light = Some(CharacterLight { group, lights: light_buffer, capacity, count, version, scene: scene_id });
        }
        let light_state = state.character_light.as_ref()?;
        let used = lights.len().min(light_state.capacity);
        let mut bytes = pbr::light_bytes(&lights[..used]);
        super::lamp_fx::overlay_lamp_bytes(&mut bytes, lights.len(), &lamp_bytes);
        queue.write_buffer(&light_state.lights, 0, &bytes);
        queue.write_buffer(&light_state.count, 0, bytemuck::cast_slice(&[used as u32, 0, 0, 0]));
        Some(light_state.group.clone())
    }

    /// The shared light the ray-traced bounced light (rt_gi.rs) shades its
    /// hits with: the environment (specular cube, sampler, SH uniform) and
    /// this frame's light list and count. None before
    /// [`Gpu::prepare_character_light`] made them.
    pub(super) fn shared_light_parts(&mut self) -> Option<(pbr::EnvironmentBindings, wgpu::Buffer, wgpu::Buffer)> {
        let state = self.scene_pbr.as_ref()?;
        let light = state.character_light.as_ref()?;
        Some((state.renderer.environment_bindings(), light.lights.clone(), light.count.clone()))
    }

    /// Decide this frame's shadows: fit the static map to the scene around
    /// the characters (`subject`) and the dynamic map to the characters,
    /// mark the static map stale when the light, the scene or its place
    /// changed or the characters moved far, and write the shadow uniform.
    pub(super) fn plan_shadows(&mut self, models: &[&GpuModel], subject: &Subject, camera: &Camera, light: &Lighting, post: &fx::Settings) -> ShadowPlan {
        self.ensure_shadow_pipeline();
        let mode = self.shadow_mode;
        let queue = self.queue.clone();
        let device = self.device.clone();
        let layout = self.shadow_layout.clone();
        let lamps = self.lamps.clone();
        // Ray-traced sunlight on the feature props (render/rt_props.rs).
        let rt_rays = self.rt_sun_rays(post);
        // Sheer curtains among the traced props (light passes, soft).
        let rt_sheer = self.rt_sheer();
        let (rt_tlas, rt_key) = self.rt_sun_binding();
        // The lamps' shadow maps (render/lamp_fx.rs).
        let lamp_maps = self.lamp_fx.bindings();
        let towards = light.direction();
        // The quality card: the scene's shadows (ray tracing and baking fall
        // back to shadow maps for now), the characters' shadows, softness,
        // whether the shell casts.
        // Lit by its bake: the scene is not in the maps; with "烘焙" alone
        // the characters cast nothing either (their probes darken them).
        let baked = models.iter().find_map(|m| m.pbr.as_ref()).is_some_and(|s| s.lock().use_lightmap);
        let scene_casts = post.scene_lighting != fx::settings::SceneLighting::Off && !baked;
        let traced = post.scene_lighting == fx::settings::SceneLighting::RayTraced && self.ray_query;
        let characters_cast =
            post.character_shadows && !(baked && post.scene_lighting == fx::settings::SceneLighting::Baked);
        let scene = models.iter().find_map(|m| m.pbr.as_ref()).filter(|_| scene_casts);
        let scene_box = scene.map(|s| s.world_bounds());
        let (scene_key, placement_bits) = match scene {
            Some(s) => {
                let locked = s.lock();
                (s.id(), locked.scene.placement().to_cols_array().iter().fold(0u64, |h, v| h.wrapping_mul(31).wrapping_add(u64::from(v.to_bits()))))
            }
            None => (0, 0),
        };
        // No scene file: the city (and the room) for the static map; see
        // below.
        let city = if post.city_shadows && models.iter().all(|m| m.pbr.is_none()) {
            self.city_tracker.casters(models, towards)
        } else {
            None
        };
        self.city_tracker.active = city.is_some();
        // The characters' map covers what the camera sees of them
        // (pbr::shadow::visible_fit): seen whole from afar, the whole box;
        // a face close-up, the face, so the same texels get finer as the
        // camera comes closer (fitted to the whole body its texels were
        // ~1.5 mm, blocky on a face filling the screen). Held while they
        // move and the camera zooms inside it (StableFit::fit_zoom): no
        // crawling shadow edges, no popping at its border.
        let whole = (
            (subject.min + subject.max) * 0.5,
            ((subject.max - subject.min).length() * 0.5).max(0.25) * 1.1 + 0.1,
        );
        let wanted = match pbr::shadow::visible_fit(towards, camera.view_proj, subject.min, subject.max) {
            // A little margin: hair and arms move between frames.
            Some((c, half)) if half * 1.1 + 0.02 < whole.1 => (c, half * 1.1 + 0.02),
            _ => whole,
        };
        let held = self.city_tracker.character_fit.fit_zoom(wanted.0, wanted.1);
        let state = self.pbr_state();
        {
            let shadows = state.renderer.shadows_mut();
            shadows.settings.softness = post.shadow_softness;
            shadows.settings.shell_casts = post.shadow_shell;
        }
        let settings = state.renderer.shadows().settings;
        // The characters: a sphere around their box; the dynamic map's depth
        // reaches 50 m past them, so the floor and walls behind receive.
        let centre = (subject.min + subject.max) * 0.5;
        let radius = ((subject.max - subject.min).length() * 0.5).max(0.25) * 1.1 + 0.1;
        let near = pbr::shadow::box_depth(towards, centre, subject.min, subject.max);
        let held_near = pbr::shadow::box_depth(towards, held.0, subject.min, subject.max);
        let dynamic = pbr::shadow::light_view_proj(towards, held.0, held.1, (held_near.0 - 3.0, held_near.1 + 50.0), pbr::shadow::DYNAMIC_SIZE);
        // The scene: up to `static_radius` around the characters, casters
        // from the whole scene box along the light.
        let (static_radius, depth) = match scene_box {
            Some((min, max)) => (settings.static_radius.min((max - min).length() * 0.5).max(radius), pbr::shadow::box_depth(towards, centre, min, max)),
            None => (radius, near),
        };
        let key = pbr::shadow::StaticKey {
            towards_light: towards,
            center: centre,
            radius: static_radius,
            scene: scene_key.wrapping_mul(1_000_003).wrapping_add(placement_bits).wrapping_add(u64::from(settings.shell_casts)).wrapping_add(u64::from(scene_casts) << 40),
        };
        let enabled = mode == ShadowMode::Map && settings.enabled && (scene_casts || characters_cast);
        // No scene file: the static map holds the city instead (every
        // feature prop that stands still: the room's walls and ceiling with
        // their window openings, the furniture, the street and buildings),
        // fitted to them and redrawn only when one of them or the light
        // changes.
        let city = city.filter(|_| enabled);
        let shadows = state.renderer.shadows_mut();
        let draw_city = city.as_ref().is_some_and(|c| shadows.static_dirty(&c.key));
        if let (true, Some(c)) = (draw_city, &city) {
            shadows.static_key = Some(c.key);
        }
        // Ray-traced scene shadows replace the static map (with a scene).
        let rays = (traced && scene.is_some()) || (rt_rays.is_some() && scene.is_none());
        let draw_static = enabled && !rays && city.is_none() && shadows.static_dirty(&key);
        let static_view = pbr::shadow::light_view_proj(key.towards_light, key.center, key.radius, depth, pbr::shadow::STATIC_SIZE);
        if draw_static {
            shadows.static_key = Some(key);
        }
        // While the static map is not redrawn, its old view stays in use.
        let static_in_use = match (draw_static, shadows.current.params[3] > 0.5, &city) {
            (_, _, Some(c)) => c.view,
            (false, true, None) => (Mat4::from_cols_array_2d(&shadows.current.static_view_proj), shadows.current.params[0]),
            _ => static_view,
        };
        let mut uniform = pbr::shadow::shadow_uniform(&pbr::ShadowSettings { enabled, ..settings }, towards, static_in_use, dynamic);
        if city.is_some() {
            // Marks the static map as the city's (softer PCF; see
            // shadow_visibility).
            uniform.rays[3] = -1.0;
        }
        if rays {
            // 4 rays a pixel over a sun of 0.5° radius (soft edges).
            let city_mark = uniform.rays[3];
            // The real sun: 0.53° across (0.265° radius); a mullion 2 m up
            // gives a ~2 cm penumbra.
            uniform = pbr::shadow::with_rays(uniform, rt_rays.filter(|_| scene.is_none()).unwrap_or(4), 0.265, settings.shell_casts);
            uniform.rays[3] = city_mark;
            if scene.is_none() {
                uniform.sheer = rt_sheer;
            }
        }
        shadows.write(&queue, uniform);
        let any_scene = models.iter().find_map(|m| m.pbr.as_ref());
        let scene_id = any_scene.map_or(0, |s| s.id()).wrapping_add(rt_key << 40);
        // The environment's SH (binding 2) is rebuilt with the environment.
        let scene_id = scene_id ^ state.renderer.environment_version().wrapping_mul(0x9E37_79B9_7F4A_7C15);
        if state.mtoon_shadow_group.as_ref().is_none_or(|(id, _)| *id != scene_id) {
            let shadows = state.renderer.shadows();
            let scene_lock = any_scene.map(|s| s.lock());
            let tlas = scene_lock.as_ref().and_then(|l| l.scene.tlas()).or(rt_tlas.as_ref()).or(state.renderer.empty_tlas());
            let group = device.create_bind_group(&wgpu::BindGroupDescriptor {
                label: Some("character shadows"),
                layout: &layout,
                entries: &[
                    wgpu::BindGroupEntry { binding: 5, resource: wgpu::BindingResource::TextureView(&shadows.static_view) },
                    wgpu::BindGroupEntry { binding: 6, resource: wgpu::BindingResource::TextureView(&shadows.dynamic_view) },
                    wgpu::BindGroupEntry { binding: 7, resource: wgpu::BindingResource::Sampler(&shadows.sampler) },
                    wgpu::BindGroupEntry { binding: 8, resource: shadows.uniform.as_entire_binding() },
                    wgpu::BindGroupEntry { binding: 2, resource: state.renderer.environment_bindings().uniform.as_entire_binding() },
                    wgpu::BindGroupEntry { binding: 10, resource: lamps.as_entire_binding() },
                    wgpu::BindGroupEntry { binding: 11, resource: wgpu::BindingResource::TextureView(&lamp_maps.0) },
                    wgpu::BindGroupEntry { binding: 12, resource: lamp_maps.1.as_entire_binding() },
                ]
                .into_iter()
                .chain(tlas.map(|t| wgpu::BindGroupEntry { binding: 9, resource: t.as_binding() }))
                .collect::<Vec<_>>(),
            });
            drop(scene_lock);
            state.mtoon_shadow_group = Some((scene_id, group));
        }
        ShadowPlan {
            static_casters: scene_casts,
            draw_static: draw_static.then_some(static_view.0),
            city_view_proj: city.as_ref().map_or(Mat4::IDENTITY, |c| c.view.0),
            draw_city: city.filter(|_| draw_city).map(|c| c.models),
            dynamic_view_proj: dynamic.0,
            enabled,
            characters_cast,
            mtoon_group: state.mtoon_shadow_group.as_ref().map(|(_, g)| g.clone()).expect("just made"),
            keep_maps: false,
        }
    }

    /// The shadow passes of a frame, before the scene pass: the static map
    /// when it is stale (the scene's casters), the dynamic map every frame
    /// (the characters, with the globals' `light_view_proj`).
    pub(super) fn encode_shadow_passes(&self, encoder: &mut wgpu::CommandEncoder, models: &[&GpuModel], plan: &ShadowPlan, mut timer: Option<&mut fx::GpuTimer>) {
        let (Some(state), Some(pipeline)) = (&self.scene_pbr, &self.shadow_pipeline) else {
            return;
        };
        if let Some(scene) = models.iter().find_map(|m| m.pbr.as_ref()) {
            scene.lock().scene.encode_accel_update(encoder);
        }
        if !plan.enabled || plan.keep_maps {
            return;
        }
        if let Some(view_proj) = plan.draw_static {
            let scope = timer.as_mut().and_then(|t| t.begin("shadow scene"));
            let writes = timer.as_ref().and_then(|t| t.writes(scope, true, true));
            match models.iter().find_map(|m| m.pbr.as_ref()).filter(|_| plan.static_casters) {
                Some(scene) => {
                    state.renderer.encode_static_shadow(&self.queue, encoder, &scene.lock().scene, view_proj, writes);
                }
                None => state.renderer.clear_static_shadow(encoder),
            }
        }
        // The city into the static map (only when it changed), with the
        // globals' `city_view_proj`.
        if let (Some(casters), Some(city_pipeline)) = (&plan.draw_city, &self.city_shadow_pipeline) {
            let scope = timer.as_mut().and_then(|t| t.begin("shadow city"));
            let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                label: Some("shadow city"),
                color_attachments: &[],
                depth_stencil_attachment: Some(wgpu::RenderPassDepthStencilAttachment {
                    view: &state.renderer.shadows().static_view,
                    depth_ops: Some(wgpu::Operations { load: wgpu::LoadOp::Clear(1.0), store: wgpu::StoreOp::Store }),
                    stencil_ops: None,
                }),
                timestamp_writes: timer.as_ref().and_then(|t| t.writes(scope, true, true)),
                occlusion_query_set: None,
                multiview_mask: None,
            });
            pass.set_pipeline(city_pipeline);
            for model in casters.iter().filter_map(|&m| models.get(m)) {
                let hidden = model.hidden_mask();
                let shadowless = model.shadowless_mask();
                pass.set_bind_group(0, &model.scene_group, &[]);
                pass.set_index_buffer(model.index_buffer.slice(..), wgpu::IndexFormat::Uint32);
                let mut bound_stream = usize::MAX;
                for &index in &model.solid_order {
                    if hidden.get(index).copied().unwrap_or(false) || shadowless.get(index).copied().unwrap_or(false) {
                        continue;
                    }
                    let draw = &model.draws[index];
                    if draw.stream != bound_stream {
                        pass.set_vertex_buffer(0, model.streams[draw.stream].slice(..));
                        bound_stream = draw.stream;
                    }
                    pass.set_bind_group(1, &draw.group, &[]);
                    model.draw_instances(&mut pass, draw);
                }
            }
            crate::perf::draws::pass("shadow city");
        }
        let scope = timer.as_mut().and_then(|t| t.begin("shadow characters"));
        let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
            label: Some("shadow characters"),
            color_attachments: &[],
            depth_stencil_attachment: Some(wgpu::RenderPassDepthStencilAttachment {
                view: &state.renderer.shadows().dynamic_view,
                depth_ops: Some(wgpu::Operations { load: wgpu::LoadOp::Clear(1.0), store: wgpu::StoreOp::Store }),
                stencil_ops: None,
            }),
            timestamp_writes: timer.as_ref().and_then(|t| t.writes(scope, true, true)),
            occlusion_query_set: None,
            multiview_mask: None,
        });
        pass.set_pipeline(pipeline);
        // Props traced towards the sun (rt_props.rs) leave the map to the characters.
        let traced_props = self.rt_props.status.sun;
        // Only models whose box reaches the map's sides (the map covers the
        // characters, the room's props mostly fall outside it). Near and
        // far are not tested: casters in front of the map still cast.
        let m = plan.dynamic_view_proj;
        let sides = [m.row(3) + m.row(0), m.row(3) - m.row(0), m.row(3) + m.row(1), m.row(3) - m.row(1)];
        let reaches = |model: &GpuModel| {
            if m == Mat4::IDENTITY || model.instance_count > 1 {
                return true;
            }
            let s = model.subject.transformed(model.placement());
            if !(s.min.is_finite() && s.max.is_finite()) {
                return true;
            }
            let skinned = model.palette_layout.iter().any(|p| matches!(p, crate::model::PaletteSlot::Joint { .. }));
            let grow = Vec3::splat(if skinned { 0.5 } else { 0.05 });
            let (min, max) = (s.min - grow, s.max + grow);
            sides.iter().all(|p| {
                let normal = p.truncate();
                normal.dot(Vec3::select(normal.cmpge(Vec3::ZERO), max, min)) + p.w >= 0.0
            })
        };
        let mut shadow_draws = 0u32;
        for model in models.iter().filter(|m| m.pbr.is_none() && plan.characters_cast && !(traced_props && m.rt.is_some()) && reaches(m)) {
            let hidden = model.hidden_mask();
            let shadowless = model.shadowless_mask();
            shadow_draws += model.solid_order.len() as u32;
            pass.set_bind_group(0, &model.scene_group, &[]);
            pass.set_index_buffer(model.index_buffer.slice(..), wgpu::IndexFormat::Uint32);
            let mut bound_stream = usize::MAX;
            // Opaque and cut-out parts cast; transparent ones do not.
            for &index in &model.solid_order {
                if hidden.get(index).copied().unwrap_or(false) || shadowless.get(index).copied().unwrap_or(false) {
                    continue;
                }
                let draw = &model.draws[index];
                if draw.stream != bound_stream {
                    pass.set_vertex_buffer(0, model.streams[draw.stream].slice(..));
                    bound_stream = draw.stream;
                }
                pass.set_bind_group(1, &draw.group, &[]);
                model.draw_instances(&mut pass, draw);
            }
        }
        let _ = shadow_draws;
        crate::perf::draws::pass("shadow characters");
    }

    /// The static shadow map (the city's without a scene file), its
    /// comparison sampler and the `Shadow` uniform, for the atmosphere pass.
    pub(super) fn sun_shadow_bindings(&self) -> Option<(wgpu::TextureView, wgpu::Sampler, wgpu::Buffer)> {
        let shadows = self.renderer()?.shadows();
        Some((shadows.static_view.clone(), shadows.sampler.clone(), shadows.uniform.clone()))
    }

    fn renderer(&self) -> Option<&pbr::PbrRenderer> {
        self.scene_pbr.as_ref().map(|s| &s.renderer)
    }

    /// Opaque and cut-out scene draws in view. Returns the draw calls.
    pub(super) fn draw_scene_solid(&self, pass: &mut wgpu::RenderPass<'_>, model: &GpuModel, frame: &ScenePass) -> u32 {
        let (Some(renderer), Some(scene)) = (self.renderer(), &model.pbr) else {
            return 0;
        };
        let mut locked = scene.lock();
        let count = renderer.draw_solid(pass, &locked.scene, Some(&frame.frustum));
        locked.drawn = count;
        count
    }

    /// The sky where nothing has been drawn (when the scene card wants it).
    pub(super) fn draw_scene_sky(&self, pass: &mut wgpu::RenderPass<'_>, frame: &ScenePass) -> u32 {
        match self.renderer() {
            Some(renderer) if frame.sky => {
                renderer.draw_sky(pass);
                1
            }
            _ => 0,
        }
    }

    /// Blended scene draws in view, with their distance along the view.
    pub(super) fn scene_blended(&self, model: &GpuModel, camera: &Camera, frame: &ScenePass) -> Vec<(usize, f32)> {
        let (Some(renderer), Some(scene)) = (self.renderer(), &model.pbr) else {
            return Vec::new();
        };
        renderer.blended(&scene.lock().scene, camera.eye, camera.forward, Some(&frame.frustum))
    }

    pub(super) fn draw_scene_blended(&self, pass: &mut wgpu::RenderPass<'_>, model: &GpuModel, index: usize) {
        if let (Some(renderer), Some(scene)) = (self.renderer(), &model.pbr) {
            let mut locked = scene.lock();
            renderer.draw_blended(pass, &locked.scene, index);
            locked.drawn += 1;
        }
    }

    /// Put a scene where `placement` says (file space to world).
    pub(super) fn place_scene(&self, model: &GpuModel, placement: Mat4) -> bool {
        match &model.pbr {
            Some(scene) => {
                scene.set_placement(&self.queue, placement);
                model.set_placement(placement);
                true
            }
            None => false,
        }
    }
}
