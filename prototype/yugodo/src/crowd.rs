//! A grid of independently posed copies of one VRM for crowd profiling.

use super::{Gpu, GpuModel, guarded};
use crate::Res;
use crate::camera::Subject;
use crate::model::{Model, PaletteSlot};
use glam::{Mat4, Quat, Vec3};
use rig::{CollisionSettings, HumanoidBone, HumanoidPose, Rig};

#[derive(Clone, Copy)]
pub enum Submission {
    Individual,
    Instanced,
}

pub struct Crowd {
    pub model: GpuModel,
    pub subject: Subject,
    pub columns: u32,
    pub rows: u32,
    actors: Vec<Actor>,
    /// Without spring bones, one rig per worker thread, each posing its own
    /// slice of the actors; with them, one rig per actor, since every
    /// actor's hair and clothes carry their own state.
    rigs: Vec<Rig>,
    springs: bool,
    threads: usize,
    /// Elapsed time of the previous update (spring bones step by the difference).
    last_time: Option<f32>,
    palettes: Vec<Mat4>,
    /// Small things held in the hands (city layout only): one instanced
    /// rigid model, an instance per actor.
    props: Option<HeldProps>,
    /// Node indices of the hands and chest (where held props go).
    hands: Hands,
    /// Level of detail: the camera of the last window frame (eye and view
    /// frustum), set by [`Crowd::set_view`]. Without it every actor gets
    /// the full update.
    view: Option<(Vec3, pbr::Frustum)>,
    /// Updates so far (far actors take every other one).
    frame: u32,
    /// Per actor: 0 never posed, 1 posed as far, 2 posed as near; plus
    /// [`POSED`] when the current update posed it.
    detail: Vec<u8>,
    /// Per actor: where its feet were at the last update (xyz) and its
    /// height (w), for drawing only the people in view.
    spots: Vec<glam::Vec4>,
    /// Total posing time of the last update over all threads, ns (0: none yet).
    work_ns: u64,
    /// Threads the last update used.
    workers_used: usize,
    /// Mixed crowd ([`Crowd::mixed`]): the people of the other models, a
    /// crowd (one instanced batch) per model; empty for one model.
    others: Vec<Crowd>,
    /// The model file this batch draws (status only; empty when unnamed).
    pub label: String,
}

/// Actors farther than this from the camera, or outside its view, run no
/// spring bones (hair and skirts rest) and are posed every other frame.
pub const DETAIL_DISTANCE: f32 = 12.0;

/// Node indices the held props hang from.
#[derive(Clone, Copy, Default)]
struct Hands {
    left: Option<usize>,
    right: Option<usize>,
    chest: Option<usize>,
}

impl Crowd {
    pub fn new(
        gpu: &mut Gpu,
        model: &Model,
        count: u32,
        aspect: f32,
        submission: Submission,
        threads: usize,
        springs: bool,
    ) -> Res<Self> {
        let ids: Vec<u32> = (0..count).collect();
        Self::build(gpu, model, &ids, aspect, submission, threads, springs, None)
    }

    /// [`Crowd::new`] for the actors `ids` (a mixed crowd's share of one
    /// model), with per-person recolours when `tints` (each material's
    /// class and luminance scale, see [`tint_classes`]) is given.
    #[allow(clippy::too_many_arguments)]
    fn build(
        gpu: &mut Gpu,
        model: &Model,
        ids: &[u32],
        aspect: f32,
        submission: Submission,
        threads: usize,
        springs: bool,
        tints: Option<&[(u32, f32)]>,
    ) -> Res<Self> {
        let count = ids.len() as u32;
        if count == 0 || !aspect.is_finite() || aspect <= 0.0 {
            return Err("a crowd needs a positive instance count and aspect ratio".into());
        }
        let threads = threads.clamp(1, count as usize);
        let mut rig = Rig::from_glb(&model.data)?;
        // Body collision (arm and skirt correction) is left out; spring
        // bones, when on, still collide with the VRM's own colliders.
        rig.set_collision(CollisionSettings::off());
        let rigs = vec![rig; if springs { count as usize } else { threads }];
        if rigs[0].bone_map().get(HumanoidBone::Hips).is_none() || model.palette.is_empty() {
            return Err("the crowd needs a humanoid VRM with a skin palette".into());
        }
        let batch = match submission {
            Submission::Individual => 1,
            Submission::Instanced => count,
        };
        let tints = tints.filter(|_| count > 1);
        let gpu_model = guarded("crowd upload", || {
            gpu.upload_tinted(model, true, count, batch, tints)
        })?;
        // The crowd casts no shadows: the characters' shadow map only covers
        // the room, so people in it cast and the rest did not (dark blobs on
        // the street near the room, none further out).
        gpu_model.set_shadowless(vec![true; gpu_model.draws.len()]);

        let height = (model.bounds_max.y - model.bounds_min.y).max(0.1);
        // Hip height above the feet in the world (sitting lowers the body by it).
        let hips = rigs[0].hips_rest_height().map_or(height * 0.53, |h| {
            (model.root_transform.transform_point3(Vec3::Y * h)
                - model.root_transform.transform_point3(Vec3::ZERO))
            .y
            .abs()
        });
        let map = rigs[0].bone_map();
        let hands = Hands {
            left: map.get(HumanoidBone::LeftHand).or_else(|| map.get(HumanoidBone::LeftLowerArm)),
            right: map.get(HumanoidBone::RightHand).or_else(|| map.get(HumanoidBone::RightLowerArm)),
            chest: map.get(HumanoidBone::Chest).or_else(|| map.get(HumanoidBone::Spine)),
        };
        let spacing = Vec3::new(
            (model.bounds_max.x - model.bounds_min.x).max(height) * 1.15,
            height * 1.32,
            0.0,
        );
        let columns = ((count as f32 * aspect * spacing.y / spacing.x)
            .sqrt()
            .ceil() as u32)
            .clamp(1, count);
        let rows = count.div_ceil(columns);
        let last = spacing * Vec3::new((columns - 1) as f32, (rows - 1) as f32, 0.0);
        let actors = ids
            .iter()
            .enumerate()
            .map(|(i, &id)| {
                let i = i as u32;
                let cell = Vec3::new((i % columns) as f32, (i / columns) as f32, 0.0);
                Actor::new(id, spacing * cell, model.root_transform, height, hips)
            })
            .collect();
        let margin = Vec3::new(height * 0.15, height * 0.18, height * 0.3);
        let subject = Subject {
            min: model.bounds_min - margin,
            max: model.bounds_max + last + margin,
            head: None,
            eyes: None,
        };
        let mut palettes = vec![Mat4::IDENTITY; gpu_model.palette_len * count as usize];
        if tints.is_some() {
            // The recolour matrix after each actor's joints (posing writes
            // only the joints, so it stays).
            let len = gpu_model.palette_len;
            for (palette, &id) in palettes.chunks_exact_mut(len).zip(ids) {
                palette[len - 1] = tint_matrix(id);
            }
        }
        Ok(Self {
            model: gpu_model,
            subject,
            columns,
            rows,
            actors,
            rigs,
            springs,
            threads,
            last_time: None,
            palettes,
            props: None,
            hands,
            view: None,
            frame: 0,
            detail: vec![0; count as usize],
            spots: vec![glam::Vec4::ZERO; count as usize],
            work_ns: 0,
            workers_used: 0,
            others: Vec::new(),
            label: String::new(),
        })
    }

    /// A city street seen through the room's back windows (see
    /// `target/city-layout.md`): people walking both sidewalks, crossing at
    /// the zebra crossing on the pedestrian light, waiting for the bus,
    /// handing out flyers, talking in groups, sitting at the café terrace and
    /// on the plaza benches, queueing at the food cart and the tea stand, a
    /// busker and his audience, kids, joggers, sweepers, people taking
    /// photos. Each actor's role, path and pace follow from its id, so the
    /// same count always gives the same street. Nobody comes nearer than
    /// z = -2 (the room's back wall is at -1.5).
    pub fn city(gpu: &mut Gpu, model: &Model, count: u32, threads: usize, springs: bool) -> Res<Self> {
        let mut crowd = Self::new(gpu, model, count, 1.0, Submission::Instanced, threads, springs)?;
        for (actor, city) in crowd.actors.iter_mut().zip(city_roles(count)) {
            actor.city = Some(city);
        }
        crowd.props = Some(HeldProps::new(gpu, count)?);
        let height = (model.bounds_max.y - model.bounds_min.y).max(0.1);
        crowd.subject = Subject {
            min: Vec3::new(-30.0, 0.0, -22.0),
            max: Vec3::new(30.0, height, -2.0),
            head: None,
            eyes: None,
        };
        Ok(crowd)
    }

    /// The models to draw: the people, then what they hold.
    pub fn models(&self) -> impl Iterator<Item = &GpuModel> {
        self.batches().flat_map(|c| std::iter::once(&c.model).chain(c.props.as_ref().map(|p| &p.model)))
    }

    /// `count` people of one model in a row of the stress-test grid, each
    /// recoloured as in a mixed crowd (to check the recolours: see
    /// `examples/crowd_tint_preview.rs`).
    pub fn lineup(gpu: &mut Gpu, model: &Model, count: u32) -> Res<Self> {
        let ids: Vec<u32> = (0..count).collect();
        let tints = tint_classes(model);
        Self::build(gpu, model, &ids, count as f32 * 0.6, Submission::Instanced, 1, false, tints.as_deref())
    }

    /// This batch, then the other models' batches of a mixed crowd.
    pub fn batches(&self) -> impl Iterator<Item = &Crowd> {
        std::iter::once(self).chain(self.others.iter())
    }

    /// Triangles drawn per frame by all the people (props not counted).
    pub fn triangles(&self) -> u64 {
        self.batches().map(|c| c.model.stats.triangles * c.actors.len() as u64).sum()
    }

    /// A crowd of several models (`models`: each with its file name and
    /// share), one instanced batch per model. Which model an actor gets
    /// follows from its id, so the same request gives the same people; the
    /// layout (`city`, else the grid behind the characters) is the one a
    /// single model would get. Every person also gets their own hair and
    /// clothing colours ([`tint_matrix`]), body width and height.
    #[allow(clippy::too_many_arguments)]
    pub fn mixed(
        gpu: &mut Gpu,
        models: &[(&Model, String, Share)],
        count: u32,
        threads: usize,
        springs: bool,
        city: bool,
        behind: (f32, f32, f32),
    ) -> Res<Self> {
        if count == 0 || models.is_empty() {
            return Err("a crowd needs people and at least one model".into());
        }
        let shares: Vec<Share> = models.iter().map(|m| m.2).collect();
        let picks = assign_models(&shares, count);
        let roles = if city { city_roles(count) } else { Vec::new() };
        let mut batches: Vec<Crowd> = Vec::new();
        for (index, (model, name, _)) in models.iter().enumerate() {
            let ids: Vec<u32> = (0..count).filter(|&id| picks[id as usize] == index).collect();
            if ids.is_empty() {
                continue;
            }
            let tints = tint_classes(model);
            let mut batch =
                Self::build(gpu, model, &ids, 1.0, Submission::Instanced, threads, springs, tints.as_deref())?;
            batch.label = name.clone();
            for actor in &mut batch.actors {
                let id = actor.id;
                // Shoulders a little narrower or broader, and (grid) a
                // little shorter or taller; the city varies height itself.
                let girth = 0.94 + 0.12 * varied(id, 40);
                let tall = if city { 1.0 } else { 0.92 + 0.14 * varied(id, 41) };
                actor.body = Vec3::new(girth, tall, 0.5 * (1.0 + girth));
                if let Some(role) = roles.get(id as usize) {
                    actor.city = Some(*role);
                }
            }
            if city {
                batch.props = Some(HeldProps::new(gpu, ids.len() as u32)?);
            } else {
                let (near, width, depth) = behind;
                place_behind(&mut batch.actors, count, near, width, depth);
            }
            batches.push(batch);
        }
        let mut first = batches.remove(0);
        let height = |c: &Crowd| c.actors.first().map_or(1.6, |a| a.height);
        let tallest = batches.iter().map(height).fold(height(&first), f32::max);
        first.subject = if city {
            Subject {
                min: Vec3::new(-30.0, 0.0, -22.0),
                max: Vec3::new(30.0, tallest, -2.0),
                head: None,
                eyes: None,
            }
        } else {
            let (near, width, depth) = behind;
            let margin = tallest * 0.5;
            Subject {
                min: Vec3::new(-width * 0.5 - 3.0, 0.0, -near - depth - 3.0) - Vec3::splat(margin),
                max: Vec3::new(width * 0.5 + 3.0, tallest, -near + 3.0) + Vec3::splat(margin),
                head: None,
                eyes: None,
            }
        };
        first.others = batches;
        Ok(first)
    }

    /// A crowd standing behind the window's characters: spread over the
    /// ground in front of `-z` (`near` to `near + depth` metres behind the
    /// origin, `width` metres wide), about a third walking loops around,
    /// a third waving and a third dancing, each at its own pace and facing.
    #[allow(clippy::too_many_arguments)]
    pub fn behind(
        gpu: &mut Gpu,
        model: &Model,
        count: u32,
        threads: usize,
        springs: bool,
        near: f32,
        width: f32,
        depth: f32,
    ) -> Res<Self> {
        let mut crowd = Self::new(gpu, model, count, 1.0, Submission::Instanced, threads, springs)?;
        let height = (model.bounds_max.y - model.bounds_min.y).max(0.1);
        place_behind(&mut crowd.actors, count, near, width, depth);
        let margin = height * 0.5;
        crowd.subject = Subject {
            min: Vec3::new(-width * 0.5 - 3.0, model.bounds_min.y, -near - depth - 3.0) - Vec3::splat(margin),
            max: Vec3::new(width * 0.5 + 3.0, model.bounds_max.y, -near + 3.0) + Vec3::splat(margin),
            head: None,
            eyes: None,
        };
        Ok(crowd)
    }
}

/// The grid crowd behind the characters ([`Crowd::behind`]): each actor's
/// place, facing and motion from its id (`count` people in all).
fn place_behind(actors: &mut [Actor], count: u32, near: f32, width: f32, depth: f32) {
    {
        // Jittered grid cells, so the crowd fills the area evenly.
        let columns = ((count as f32 * width / depth).sqrt().ceil() as u32).clamp(1, count);
        let rows = count.div_ceil(columns);
        let cell = Vec3::new(width / columns as f32, 0.0, depth / rows as f32);
        for actor in actors.iter_mut() {
            let id = actor.id;
            let (cx, cz) = ((id % columns) as f32, (id / columns) as f32);
            let x = -width * 0.5 + (cx + 0.2 + 0.6 * varied(id, 3)) * cell.x;
            let z = -near - (cz + 0.2 + 0.6 * varied(id, 4)) * cell.z;
            actor.origin = Vec3::new(x, 0.0, z);
            // Mostly facing the camera (+z), turned a little each.
            actor.yaw = (varied(id, 5) - 0.5) * 1.4;
            // Nobody comes closer than `near` (a wall can stand there): keep
            // half a body (arms, a dance step) behind that line.
            let front = -near - 0.4;
            actor.origin.z = actor.origin.z.min(front);
            let pick = varied(id, 6);
            if pick < 0.36 {
                actor.kind = 0;
                let radius = 0.6 + 2.4 * varied(id, 7);
                let speed = 0.9 + 0.5 * varied(id, 8); // metres per second
                let direction = if varied(id, 9) < 0.5 { -1.0 } else { 1.0 };
                let depth_radius = radius * (0.45 + 0.55 * varied(id, 10));
                // The loop reaches `depth_radius` in front of its centre.
                actor.origin.z = actor.origin.z.min(front - depth_radius);
                actor.walk = Some(Walk {
                    radii: (radius, depth_radius),
                    rate: direction * speed / radius,
                    phase: varied(id, 11) * std::f32::consts::TAU,
                });
                // A step every half stride: about 0.7 m per stride.
                actor.beat = speed / 0.7 * std::f32::consts::PI;
            } else if pick < 0.6 {
                actor.kind = 1;
            } else {
                actor.kind = 2 + (varied(id, 12) * 6.0) as u32 % 6;
            }
        }
    }
}

impl Crowd {
    /// Number of actors (all models).
    pub fn len(&self) -> usize {
        self.batches().map(|c| c.actors.len()).sum()
    }

    /// Number of actors of this batch's model only.
    pub fn len_batch(&self) -> usize {
        self.actors.len()
    }

    /// Worker threads posing the actors.
    pub fn threads(&self) -> usize {
        self.threads
    }

    /// Hair and clothes spring bones run for every actor.
    pub fn springs(&self) -> bool {
        self.springs
    }

    /// The camera the next updates are for (level of detail: far or unseen
    /// actors skip their spring bones and are posed every other frame).
    /// `None` gives every actor the full update.
    pub fn set_view(&mut self, view: Option<(Vec3, Mat4)>) {
        self.view = view
            .filter(|(eye, m)| eye.is_finite() && m.is_finite())
            .map(|(eye, m)| (eye, pbr::Frustum::from_view_proj(m)));
        let view = self.view;
        for other in &mut self.others {
            other.view = view;
        }
    }

    /// Actors posed in full detail (near and in view) by the last update.
    pub fn detailed(&self) -> usize {
        self.batches().map(|c| c.detail.iter().filter(|&&d| d & !POSED == 2).count()).sum()
    }

    /// All actors are evaluated at the same elapsed time and retain their own
    /// arm, leg and torso trajectories. The actors are split evenly over the
    /// worker threads, each with its own rig writing its own slice of the
    /// palette; then the entire palette is uploaded in one write. A mixed
    /// crowd updates each model's batch in turn.
    pub fn update(&mut self, gpu: &Gpu, elapsed_seconds: f32) {
        // A mixed crowd's batches (one per model) at the same time, each on
        // its own thread with its own workers: one after another, each
        // waited for its workers to start and finish in turn.
        let queue = &gpu.queue;
        if self.others.is_empty() {
            self.update_batch(queue, elapsed_seconds);
            return;
        }
        let mut others = std::mem::take(&mut self.others);
        std::thread::scope(|scope| {
            for other in others.iter_mut() {
                scope.spawn(move || {
                    favour_this_thread();
                    other.update_batch(queue, elapsed_seconds);
                });
            }
            self.update_batch(queue, elapsed_seconds);
        });
        self.others = others;
    }

    fn update_batch(&mut self, queue: &wgpu::Queue, elapsed_seconds: f32) {
        let len = self.model.palette_len;
        let layout = &self.model.palette_layout;
        // Spring bones advance by the real time between updates; a jump
        // (first frame, a capture at a fixed time) restarts them.
        let dt = match self.last_time {
            Some(last) if (0.0..0.25).contains(&(elapsed_seconds - last)) => {
                Some(f64::from(elapsed_seconds - last))
            }
            _ => None,
        }
        .filter(|_| self.springs);
        if self.springs && dt.is_none() {
            self.rigs.iter_mut().for_each(Rig::reset_springs);
        }
        self.last_time = Some(elapsed_seconds);
        let workers = self.threads;
        // With spring bones (a rig per actor) the actors go out in small
        // pieces that the workers take as they become free: the near people
        // (springs, every frame) sit together in the id order, so equal
        // slices left most workers waiting for one. Without springs each
        // worker has its own rig and takes one slice.
        let per = if self.springs {
            self.actors.len().div_ceil(workers * 4).clamp(1, 8)
        } else {
            self.actors.len().div_ceil(workers)
        };
        let pieces = self.actors.len().div_ceil(per);
        let rigs_per = if self.springs { per } else { 1 };
        // Held props: each worker writes its actors' slice of the props'
        // palette too (no props: an empty slice per worker).
        let (prop_slots, prop_chunks): (&[PropSlot], Vec<&mut [Mat4]>) = match self.props.as_mut() {
            Some(props) => {
                let stride = props.slots.len() * per;
                (&props.slots, props.palettes.chunks_mut(stride.max(1)).collect())
            }
            None => (&[], (0..pieces).map(|_| -> &mut [Mat4] { &mut [] }).collect()),
        };
        self.frame = self.frame.wrapping_add(1);
        let lod = Lod { view: self.view, frame: self.frame };
        for d in self.detail.iter_mut() {
            *d &= !POSED;
        }
        let jobs = self
            .rigs
            .chunks_mut(rigs_per)
            .zip(self.actors.chunks(per))
            .zip(self.palettes.chunks_mut(per * len))
            .zip(prop_chunks)
            .zip(self.detail.chunks_mut(per))
            .zip(self.spots.chunks_mut(per));
        let springs = self.springs;
        let hands = self.hands;
        type Work<'w> = (((((&'w mut [Rig], &'w [Actor]), &'w mut [Mat4]), &'w mut [Mat4]), &'w mut [u8]), &'w mut [glam::Vec4]);
        let job = move |(((((rigs, actors), palettes), held), detail), spots): Work<'_>| {
            pose_actors(
                rigs,
                actors,
                palettes,
                len,
                layout,
                elapsed_seconds,
                springs,
                dt,
                (prop_slots, held, hands),
                (lod, detail, spots),
            )
        };
        // Workers wanted: about half a millisecond of posing each, from the
        // last update's total (spawning a thread costs tens of
        // microseconds, so 22 of them for 3 ms of work cost more than they
        // saved).
        let wanted = match self.work_ns {
            0 => workers,
            ns => (ns as usize).div_ceil(WORK_PER_THREAD_NS).clamp(1, workers),
        }
        .min(pieces);
        let spent = std::sync::atomic::AtomicU64::new(0);
        let timed = |piece: Work<'_>| {
            let started = std::time::Instant::now();
            job(piece);
            spent.fetch_add(started.elapsed().as_nanos() as u64, std::sync::atomic::Ordering::Relaxed);
        };
        if wanted <= 1 {
            jobs.for_each(timed);
        } else {
            let queue = std::sync::Mutex::new(jobs);
            let take = || queue.lock().ok().and_then(|mut q| q.next());
            let work = || {
                while let Some(piece) = take() {
                    timed(piece);
                }
            };
            std::thread::scope(|scope| {
                for _ in 1..wanted {
                    scope.spawn(|| {
                        favour_this_thread();
                        work()
                    });
                }
                // The calling thread works too.
                work();
            });
        }
        self.work_ns = spent.into_inner().max(1);
        self.workers_used = wanted;
        // Only the actors posed this frame go to the GPU (far ones that
        // waited keep last frame's matrices there), in runs of neighbours.
        let stride = len * std::mem::size_of::<Mat4>();
        let mut i = 0;
        while i < self.detail.len() {
            if self.detail[i] & POSED == 0 {
                i += 1;
                continue;
            }
            let start = i;
            // A run ends after UPLOAD_GAP unposed actors in a row: the ones
            // in between go up again unchanged (their matrices here are
            // what the GPU has), which costs less than another write (each
            // write is its own staging buffer).
            let mut end = i;
            while i < self.detail.len() && i <= end + UPLOAD_GAP {
                if self.detail[i] & POSED != 0 {
                    end = i;
                }
                i += 1;
            }
            let stop = end + 1;
            queue.write_buffer(
                &self.model.palette_buffer,
                (start * stride) as u64,
                bytemuck::cast_slice(&self.palettes[start * len..stop * len]),
            );
            self.model.palette_written();
        }
        if let Some(props) = &self.props {
            queue.write_buffer(&props.model.palette_buffer, 0, bytemuck::cast_slice(&props.palettes));
            props.model.palette_written();
        }
        // The window draws only the people in its view (by runs of ids; a
        // gap of a few unseen people is drawn rather than split the draw).
        let runs = self.view.map(|(_, frustum)| visible_runs(&self.spots, &frustum));
        if let Some(props) = &self.props {
            props.model.set_visible_instances(runs.clone());
        }
        self.model.set_visible_instances(runs);
    }

    /// Worker threads the last update used (see [`Crowd::threads`] for the most).
    pub fn workers_used(&self) -> usize {
        self.batches().map(|c| c.workers_used).max().unwrap_or(0)
    }
}

/// Runs of actor ids whose box (feet to head, widened for arms and held
/// things) meets `frustum`; gaps of up to [`RUN_GAP`] unseen actors are
/// bridged so the draw count stays small. Unknown spots count as seen.
fn visible_runs(spots: &[glam::Vec4], frustum: &pbr::Frustum) -> Vec<std::ops::Range<u32>> {
    let mut runs: Vec<std::ops::Range<u32>> = Vec::new();
    for (i, spot) in spots.iter().enumerate() {
        let feet = spot.truncate();
        let height = spot.w.max(0.1);
        let seen = !feet.is_finite() || spot.w <= 0.0 || {
            let centre = feet + Vec3::Y * height * 0.5;
            let reach = Vec3::new(height * 0.6 + 0.4, height * 0.6 + 0.2, height * 0.6 + 0.4);
            frustum.intersects(centre - reach, centre + reach)
        };
        if !seen {
            continue;
        }
        let i = i as u32;
        match runs.last_mut() {
            Some(last) if i <= last.end + RUN_GAP => last.end = i + 1,
            _ => runs.push(i..i + 1),
        }
    }
    // Every run is one draw call per material in each pass that draws the
    // crowd, and a draw call costs the CPU more than a few people outside
    // the picture cost the GPU: keep at most `max_runs()` runs, joining the
    // ones with the fewest unseen people between them.
    let most = max_runs();
    while runs.len() > most.max(1) {
        let Some(at) = (1..runs.len()).min_by_key(|&i| runs[i].start - runs[i - 1].end) else { break };
        runs[at - 1].end = runs[at].end;
        runs.remove(at);
    }
    runs
}

/// Far or unseen people are posed again every this many frames: 3 (the
/// street is seen through the room's windows, metres behind the glass), or
/// `YUGODO_CROWD_FAR_EVERY` (2 is what it was; 1 poses everyone every
/// frame).
fn far_every() -> u32 {
    static EVERY: std::sync::OnceLock<u32> = std::sync::OnceLock::new();
    *EVERY.get_or_init(|| std::env::var("YUGODO_CROWD_FAR_EVERY").ok().and_then(|v| v.parse().ok()).unwrap_or(3).clamp(1, 8))
}

/// The most runs of visible people a crowd model is drawn in (see
/// [`visible_runs`]): 1, or `YUGODO_CROWD_RUNS` (for measuring; a large
/// number gives the runs as the view cuts them).
fn max_runs() -> usize {
    static RUNS: std::sync::OnceLock<usize> = std::sync::OnceLock::new();
    *RUNS.get_or_init(|| std::env::var("YUGODO_CROWD_RUNS").ok().and_then(|v| v.parse().ok()).unwrap_or(1))
}

/// Unseen actors between two seen ones that are drawn anyway (one draw
/// call per material saved against a few hidden people).
const RUN_GAP: u32 = 3;

/// Unposed actors in a row that still join one palette upload (see
/// `Crowd::update_batch`).
const UPLOAD_GAP: usize = 24;

/// `Crowd::detail` flag: the actor was posed by the current update.
const POSED: u8 = 0x80;

/// Posing work per worker thread the crowd aims for, nanoseconds.
const WORK_PER_THREAD_NS: usize = 400_000;

/// Run the calling (worker) thread above normal priority. The frame waits
/// for the slowest worker, so when every core is busy (cargo builds) a
/// worker left waiting a scheduler quantum or two turned a 3 ms pose into
/// tens or hundreds of milliseconds; the workers only run a few ms a frame.
/// The window's own loop runs this way too (see `window::run`).
pub fn favour_this_thread() {
    #[cfg(windows)]
    {
        use std::ffi::c_void;
        #[link(name = "kernel32")]
        unsafe extern "system" {
            fn GetCurrentThread() -> *mut c_void;
            fn SetThreadPriority(thread: *mut c_void, priority: i32) -> i32;
        }
        const THREAD_PRIORITY_ABOVE_NORMAL: i32 = 1;
        // SAFETY: GetCurrentThread returns a pseudo handle for this thread
        // that needs no closing; SetThreadPriority only reads it.
        unsafe {
            SetThreadPriority(GetCurrentThread(), THREAD_PRIORITY_ABOVE_NORMAL);
        }
    }
}

/// The crowd's level of detail for one update (see [`Crowd::set_view`]).
#[derive(Clone, Copy)]
struct Lod {
    view: Option<(Vec3, pbr::Frustum)>,
    frame: u32,
}

impl Lod {
    /// Whether an actor standing at `feet` gets the full update: no camera
    /// known, or within [`DETAIL_DISTANCE`] and in view.
    fn near(&self, feet: Vec3, height: f32) -> bool {
        let Some((eye, frustum)) = &self.view else { return true };
        let centre = feet + Vec3::Y * height * 0.5;
        if !centre.is_finite() {
            return true;
        }
        centre.distance(*eye) <= DETAIL_DISTANCE && {
            let reach = Vec3::splat(height * 0.75);
            frustum.intersects(centre - reach, centre + reach)
        }
    }
}

/// Pose a slice of the actors. `rigs` is one rig shared by the slice, or
/// (with spring bones) one rig per actor.
#[allow(clippy::too_many_arguments)]
fn pose_actors(
    rigs: &mut [Rig],
    actors: &[Actor],
    palettes: &mut [Mat4],
    len: usize,
    layout: &[PaletteSlot],
    elapsed_seconds: f32,
    springs: bool,
    dt: Option<f64>,
    (prop_slots, held, hands): (&[PropSlot], &mut [Mat4], Hands),
    (lod, detail, spots): (Lod, &mut [u8], &mut [glam::Vec4]),
) {
    let mut held = held.chunks_exact_mut(prop_slots.len().max(1));
    for (i, (actor, palette)) in actors.iter().zip(palettes.chunks_exact_mut(len)).enumerate() {
        let rig = if springs { &mut rigs[i] } else { &mut rigs[0] };
        let sampled = match &actor.city {
            Some(city) => actor.city_sample(city, elapsed_seconds),
            None => {
                let (pose, root) = actor.sample(elapsed_seconds);
                Sampled { pose, root, yaw: 0.0, scale: 1.0, props: 0 }
            }
        };
        let root = sampled.root;
        if let Some(spot) = spots.get_mut(i) {
            *spot = root.transform_point3(Vec3::ZERO).extend(actor.height);
        }
        let near = lod.near(root.transform_point3(Vec3::ZERO), actor.height);
        let before = detail.get(i).copied().unwrap_or(0) & !POSED;
        // Far or unseen: every `far_every()`th frame (in turn by groups of
        // eight ids, so the load is even and the upload goes in runs), once
        // posed at all.
        if !near && before != 0 && !lod.frame.wrapping_add(actor.id / 8).is_multiple_of(far_every()) {
            held.next();
            continue;
        }
        if let Some(d) = detail.get_mut(i) {
            *d = if near { 2 } else { 1 } | POSED;
        }
        rig.apply_pose(&sampled.pose);
        if springs && near {
            // Back in detail: start the springs from this pose, not from
            // where they were left.
            if before != 2 {
                rig.reset_springs();
            }
            rig.run_springs(dt.unwrap_or(0.0));
        }
        rig.update_joint_matrices();
        for (out, slot) in palette.iter_mut().zip(layout) {
            let local = match *slot {
                PaletteSlot::Joint { skin, joint } => rig.joint_matrices(skin).get(joint),
                PaletteSlot::Node(node) => rig.world().get(node),
            };
            *out = root * local.copied().unwrap_or(Mat4::IDENTITY);
        }
        // What the actor holds: at the hand (or chest), turned with the body.
        let Some(out) = held.next().filter(|_| !prop_slots.is_empty()) else { continue };
        if sampled.props == 0 {
            out.fill(Mat4::ZERO);
            continue;
        }
        let world = rig.world();
        let at = |node: Option<usize>| {
            let local = node.and_then(|n| world.get(n)).map_or(Vec3::ZERO, |m| m.w_axis.truncate());
            root.transform_point3(local)
        };
        let turn = Mat4::from_rotation_y(sampled.yaw) * Mat4::from_scale(Vec3::splat(sampled.scale));
        let (left, right) = (at(hands.left), at(hands.right));
        let frames = [
            Mat4::from_translation(left) * turn,
            Mat4::from_translation(right) * turn,
            Mat4::from_translation((left + right) * 0.5) * turn,
            Mat4::from_translation(at(hands.chest)) * turn,
        ];
        for (out, slot) in out.iter_mut().zip(prop_slots) {
            *out = if sampled.props & (1 << slot.prop) != 0 {
                frames[slot.attach as usize] * slot.rest
            } else {
                Mat4::ZERO
            };
        }
    }
}

struct Actor {
    id: u32,
    /// Which of the eight motions (0 walks, 1 waves, the rest dance).
    kind: u32,
    /// Turn about the vertical axis when standing (radians).
    yaw: f32,
    /// A loop walked around `origin`, facing the way it goes.
    walk: Option<Walk>,
    origin: Vec3,
    normalization: Mat4,
    height: f32,
    beat: f32,
    offset: f32,
    reach: f32,
    asymmetry: f32,
    /// Hip height above the feet (world metres, at rest).
    hips: f32,
    /// The city layout's role, path and props (none: the stress-test grid).
    city: Option<City>,
    /// Body proportions (width, height, depth) of a mixed crowd's person;
    /// one otherwise.
    body: Vec3,
}

impl Actor {
    fn new(id: u32, origin: Vec3, normalization: Mat4, height: f32, hips: f32) -> Self {
        Self {
            id,
            kind: id % 8,
            yaw: 0.0,
            walk: None,
            origin,
            normalization,
            height,
            hips,
            city: None,
            body: Vec3::ONE,
            beat: 2.1 + id as f32 * 0.0009,
            offset: varied(id, 0) * std::f32::consts::TAU,
            reach: 0.68 + varied(id, 1) * 0.45,
            asymmetry: varied(id, 2) - 0.5,
        }
    }

    fn sample(&self, time: f32) -> (HumanoidPose, Mat4) {
        use HumanoidBone::*;
        let beat = time * self.beat + self.offset;
        let (swing, alternate) = beat.sin_cos();
        let accent = (beat * 1.73 + self.asymmetry).sin();
        let reach = self.reach;
        // Alternating steps, one-arm wave, star jumps, punches, overhead
        // reaches, twists, side raises and a crouch with a forward reach.
        let (l, r, stride, hop) = match self.kind {
            0 => (0.25 * swing, -0.25 * swing, 0.55 * swing, 0.0),
            1 => (1.32 + 0.38 * accent, 0.12 * swing, 0.16 * alternate, 0.0),
            2 => (
                0.65 + 0.7 * swing,
                0.65 + 0.7 * swing,
                0.28 * swing,
                0.12 * swing.max(0.0),
            ),
            3 => (0.24 * swing, -0.34 * swing, 0.26 * alternate, 0.0),
            4 => (
                0.95 + 0.62 * swing,
                0.95 + 0.62 * alternate,
                0.32 * accent,
                0.0,
            ),
            5 => (
                0.48 + 0.43 * swing,
                0.52 - 0.5 * alternate,
                0.32 * swing,
                0.0,
            ),
            6 => (
                0.62 + 0.52 * swing,
                0.51 + 0.43 * accent,
                0.4 * alternate,
                0.0,
            ),
            _ => (
                0.1 + 0.35 * alternate,
                0.1 + 0.35 * swing,
                0.22 * accent,
                -0.14 * swing.abs(),
            ),
        };
        let punch = if self.kind == 3 { 1.0 } else { 0.30 };
        let mut pose = HumanoidPose::new();
        pose.set(
            Hips,
            Quat::from_rotation_y((0.23 * swing + 0.1 * accent) * reach),
        );
        pose.set(Chest, Quat::from_rotation_y(0.28 * alternate * reach));
        pose.set(Head, Quat::from_rotation_x(0.23 * accent * reach));
        pose.set(
            LeftUpperArm,
            Quat::from_rotation_y(-punch * (0.6 + 0.4 * swing))
                * Quat::from_rotation_z((l - 1.03 + self.asymmetry * 0.18) * reach),
        );
        pose.set(
            RightUpperArm,
            Quat::from_rotation_y(punch * (0.6 - 0.4 * swing))
                * Quat::from_rotation_z((1.03 - r + self.asymmetry * 0.18) * reach),
        );
        pose.set(
            LeftLowerArm,
            Quat::from_rotation_z((0.34 + 0.27 * alternate) * reach),
        );
        pose.set(
            RightLowerArm,
            Quat::from_rotation_z((-0.33 + 0.27 * accent) * reach),
        );
        pose.set(LeftUpperLeg, Quat::from_rotation_x(stride * reach));
        pose.set(RightUpperLeg, Quat::from_rotation_x(-stride * reach));
        pose.set(LeftLowerLeg, Quat::from_rotation_x(stride.max(0.0) * 0.8));
        pose.set(
            RightLowerLeg,
            Quat::from_rotation_x((-stride).max(0.0) * 0.8),
        );

        let step = Vec3::new(0.07 * accent * reach, hop + 0.025 * alternate.abs(), 0.0);
        let (place, yaw) = match &self.walk {
            Some(walk) => {
                let angle = time * walk.rate + walk.phase;
                let (sin, cos) = angle.sin_cos();
                let (a, b) = walk.radii;
                let place = self.origin + Vec3::new(a * cos, 0.0, b * sin);
                // Facing along the velocity.
                let heading = Vec3::new(-a * sin, 0.0, b * cos) * walk.rate.signum();
                (place, heading.x.atan2(heading.z))
            }
            None => (self.origin, self.yaw),
        };
        let root = Mat4::from_translation(place)
            * Mat4::from_rotation_y(yaw)
            * Mat4::from_translation(step * self.height)
            * Mat4::from_scale(self.body)
            * self.normalization;
        (pose, root)
    }
}

struct Walk {
    /// Half-widths of the loop across (x) and in depth (z), metres.
    radii: (f32, f32),
    /// Radians of the loop per second; the sign is the direction.
    rate: f32,
    phase: f32,
}

// ---------------------------------------------------------------------------
// The city layout: who does what where (zones in `target/city-layout.md`,
// activities in `target/city-plan.md`). Every path and pose is a pure
// function of time, so posing stays parallel and costs what it did.

use std::f32::consts::{FRAC_PI_2, PI, TAU};

/// The traffic-light cycle in seconds (the clock is the one
/// [`Crowd::update`] gets: seconds since the window started). Pedestrians
/// may start crossing in `PEDESTRIAN_GREEN`, the light flashes in
/// `PEDESTRIAN_FLASH`; cars go from 0 to 30 s (city-plan section 3).
pub const LIGHT_CYCLE: f32 = 60.0;
pub const PEDESTRIAN_GREEN: std::ops::Range<f32> = 35.0..51.0;
pub const PEDESTRIAN_FLASH: std::ops::Range<f32> = 51.0..55.0;

/// Whether the pedestrian light is green (or flashing) at `time`; the
/// crowd's crossers only walk the zebra crossing then. Traffic can read
/// this, or the constants above, to drive its own lights in step.
pub fn pedestrian_green(time: f32) -> bool {
    let t = time.rem_euclid(LIGHT_CYCLE);
    PEDESTRIAN_GREEN.start <= t && t < PEDESTRIAN_FLASH.end
}

/// Walking lines: near sidewalk toward +x / -x, far sidewalk toward +x / -x.
const NEAR_PLUS_Z: f32 = -2.2;
const NEAR_MINUS_Z: f32 = -3.2;
const FAR_PLUS_Z: f32 = -11.9;
const FAR_MINUS_Z: f32 = -14.5;
/// Lines wrap at ±this x (out of sight through the windows).
const NEAR_HALF: f32 = 14.0;
const FAR_HALF: f32 = 30.0;
/// Nobody's origin comes nearer the room than this: three metres clear of
/// the back windows (the wall's outer face is at z = -1.52), so the sun
/// coming in through them and the street stay visible. The near sidewalk
/// is left empty; people walk, talk and wait across the road.
const NEAREST_Z: f32 = -4.6;
const FOUNTAIN: Vec3 = Vec3::new(-20.0, 0.0, -16.8);
const BUSKER: Vec3 = Vec3::new(-25.0, 0.0, -14.4);
const BUSKER_YAW: f32 = 110.0;
const STORE_DOOR: Vec3 = Vec3::new(4.0, 0.0, -14.8);

/// The plaza benches' seats: place and facing (degrees), from CityPlaza.
const BENCH_SEATS: [(f32, f32, f32); 18] = [
    (-22.27, -13.83, 135.0), (-17.03, -14.53, -135.0), (-22.97, -19.07, 45.0),
    (-17.73, -19.77, -45.0), (-20.5, -21.38, 0.0), (-25.38, -18.4, 90.0),
    (-22.97, -14.53, 135.0), (-17.73, -13.83, -135.0), (-22.27, -19.77, 45.0),
    (-17.03, -19.07, -45.0), (-19.5, -21.38, 0.0), (-25.38, -19.4, 90.0),
    (-22.62, -14.18, 135.0), (-17.38, -14.18, -135.0), (-22.62, -19.42, 45.0),
    (-17.38, -19.42, -45.0), (-20.0, -21.38, 0.0), (-25.38, -18.9, 90.0),
];
/// The café terrace's chairs and the table each faces (CityShops), spread
/// so a partly filled terrace still has someone at every table.
const TERRACE_SEATS: [((f32, f32), (f32, f32)); 10] = [
    ((-6.0, -12.18), (-6.0, -12.8)),
    ((-2.38, -12.8), (-3.0, -12.8)),
    ((-3.88, -13.9), (-4.5, -13.9)),
    ((-1.59, -13.32), (-1.8, -13.9)),
    ((-5.46, -13.11), (-6.0, -12.8)),
    ((-3.62, -12.8), (-3.0, -12.8)),
    ((-5.12, -13.9), (-4.5, -13.9)),
    ((-1.4, -14.38), (-1.8, -13.9)),
    ((-6.54, -13.11), (-6.0, -12.8)),
    ((-2.41, -14.01), (-1.8, -13.9)),
];
/// Where the talking groups stand: far sidewalk and plaza.
const GROUPS: [(f32, f32); 16] = [
    (-11.5, -13.6), (12.8, -13.5), (-14.0, -13.4), (19.5, -13.4), (-15.3, -16.0),
    (16.3, -13.0), (0.6, -13.6), (-21.0, -12.4), (23.5, -13.5), (-23.9, -16.6),
    (-8.6, -13.9), (-15.4, -20.6), (-27.5, -13.5), (26.5, -13.4), (-24.6, -13.0), (-19.0, -12.6),
];

/// What an actor is doing (its pose; where it goes is its [`Path`]).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Act {
    Walk,
    Phone,
    Commute,
    Chat,
    Bags,
    Delivery,
    Jog,
    Kid,
    Cross,
    BusStand,
    BusSit,
    /// Sitting on a bench, phone or hands in the lap.
    Rest,
    Flyer,
    Talk,
    Terrace,
    Queue,
    /// First in the food-cart queue, paying and taking the bag.
    Buyer,
    Vendor,
    Read,
    Eat,
    Busker,
    Audience,
    Sweep,
    Photo,
    Selfie,
    /// Walks into the convenience store and comes out with a bag.
    Store,
}

/// Where an actor is at a time: a pure function of time.
#[derive(Clone, Copy, Debug)]
enum Path {
    Still { at: Vec3, yaw: f32 },
    /// Along x at `z`, wrapping at ±`half`; the sign of `speed` is the way.
    Line { z: f32, x0: f32, speed: f32, half: f32 },
    Loop { centre: Vec3, radii: (f32, f32), rate: f32, phase: f32 },
    /// Over the zebra crossing on each pedestrian green, then off along the
    /// sidewalk and back to wait for the next one (a 120 s round trip).
    Cross { x: f32, near_first: bool, stagger: f32, wait: f32, dir: f32, dz: f32 },
    /// Back and forth along x around `at` (`yaw` fixed, or facing the way).
    Pace { at: Vec3, length: f32, speed: f32, phase: f32, yaw: Option<f32> },
    /// Along the far sidewalk into the store, a while inside, out the other way.
    Visit { dir: f32, speed: f32, inside: f32, phase: f32, z: f32 },
}

struct Where {
    place: Vec3,
    yaw: f32,
    speed: f32,
    shown: bool,
    /// Out of the store again (carrying its bag).
    after: bool,
}

fn wrap(x: f32, half: f32) -> f32 {
    (x + half).rem_euclid(2.0 * half) - half
}

fn smooth(edge0: f32, edge1: f32, x: f32) -> f32 {
    let t = ((x - edge0) / (edge1 - edge0)).clamp(0.0, 1.0);
    t * t * (3.0 - 2.0 * t)
}

impl Path {
    fn at(&self, time: f32) -> Where {
        let still = |place: Vec3, yaw: f32| Where { place, yaw, speed: 0.0, shown: true, after: false };
        let moving = |place: Vec3, yaw: f32, speed: f32| Where { place, yaw, speed, shown: true, after: false };
        let mut w = match *self {
            Path::Still { at, yaw } => still(at, yaw),
            Path::Line { z, x0, speed, half } => {
                let x = wrap(x0 + speed * time, half);
                // The near -x line steps out round the parked scooters
                // (x -9.8..-3, z -2.75..-4.35).
                let z = if z > -4.5 && z < -2.6 {
                    let around = smooth(-11.0, -10.0, x) * (1.0 - smooth(-2.8, -1.8, x));
                    z + (-2.5 - z) * around
                } else {
                    z
                };
                // In front of the room's windows the near lines keep off the
                // glass: z -3.4 (near lane) to -4.0 (the far edge).
                moving(Vec3::new(x, 0.0, z), speed.signum() * FRAC_PI_2, speed.abs())
            }
            Path::Loop { centre, radii: (a, b), rate, phase } => {
                let (sin, cos) = (time * rate + phase).sin_cos();
                let heading = Vec3::new(-a * sin, 0.0, b * cos) * rate.signum();
                moving(
                    centre + Vec3::new(a * cos, 0.0, b * sin),
                    heading.x.atan2(heading.z),
                    rate.abs() * (a + b) * 0.5,
                )
            }
            Path::Cross { x, near_first, stagger, wait, dir, dz } => {
                let speed = 1.25;
                let (near_z, far_z) = (NEAREST_Z, -11.8 - dz);
                let cross = (near_z - far_z) / speed;
                let t = (time - PEDESTRIAN_GREEN.start - stagger).rem_euclid(2.0 * LIGHT_CYCLE);
                let (second, local) = if t < LIGHT_CYCLE { (false, t) } else { (true, t - LIGHT_CYCLE) };
                let from_near = near_first != second;
                let (z0, z1) = if from_near { (near_z, far_z) } else { (far_z, near_z) };
                let face_road = if from_near { 0.0 } else { PI };
                if local < cross {
                    let z = z0 + (z1 - z0) * local / cross;
                    moving(Vec3::new(x, 0.0, z), if from_near { PI } else { 0.0 }, speed)
                } else {
                    // Off along the sidewalk and back, then wait at the kerb.
                    let walk = 1.2;
                    let out = ((LIGHT_CYCLE - cross - wait) * 0.5).max(0.01);
                    let u = local - cross;
                    let kerb = Vec3::new(x, 0.0, z1);
                    // Far side: along its sidewalk. Near side: along the kerb
                    // line (the near sidewalk stays empty), out of the
                    // windows' view, and back only for the last wait.
                    let away = Vec3::new(x + dir * walk * out, 0.0, if from_near { -12.4 } else { NEAREST_Z });
                    let heading = |d: Vec3| d.x.atan2(d.z);
                    if u < out {
                        moving(kerb.lerp(away, u / out), heading(away - kerb), walk)
                    } else if u < 2.0 * out {
                        moving(away.lerp(kerb, (u - out) / out), heading(kerb - away), walk)
                    } else {
                        still(kerb, face_road)
                    }
                }
            }
            Path::Pace { at, length, speed, phase, yaw } => {
                let u = (time * speed / (2.0 * length) + phase).fract() * 2.0;
                let (f, dir) = if u < 1.0 { (u, 1.0) } else { (2.0 - u, -1.0) };
                let place = at + Vec3::new(length * (f - 0.5), 0.0, 0.0);
                moving(place, yaw.unwrap_or(dir * FRAC_PI_2), speed)
            }
            Path::Visit { dir, speed, inside, phase, z } => {
                let reach = 11.0;
                let walk = reach / speed;
                let t = (time + phase).rem_euclid(2.0 * walk + inside);
                let door = STORE_DOOR;
                let yaw = dir * FRAC_PI_2;
                if t < walk {
                    let left = reach - speed * t;
                    let zz = z + (door.z - z) * smooth(1.5, 0.0, left);
                    moving(Vec3::new(door.x - dir * left, 0.0, zz), yaw, speed)
                } else if t < walk + inside {
                    Where { place: door, yaw, speed: 0.0, shown: false, after: false }
                } else {
                    let gone = speed * (t - walk - inside);
                    let zz = door.z + (z - door.z) * smooth(0.0, 1.5, gone);
                    Where { after: true, ..moving(Vec3::new(door.x + dir * gone, 0.0, zz), yaw, speed) }
                }
            }
        };
        w.place.z = w.place.z.min(NEAREST_Z);
        w
    }
}

/// One actor's part in the city.
#[derive(Clone, Copy, Debug)]
struct City {
    act: Act,
    path: Path,
    /// Seat height (metres); 0 standing.
    seat: f32,
    scale: f32,
    /// Head turn toward a walking partner (radians, + to the actor's left).
    look: f32,
    /// What it holds (a bit per prop, see [`prop_parts`]).
    props: u32,
    /// Talking groups: this member's index and the group's size and seed.
    group: (u32, u32, f32),
    /// 0..1, picks variations (phone or not, clap or sway).
    variant: f32,
}

/// The pose, root and held props of one actor at one time.
struct Sampled {
    pose: HumanoidPose,
    root: Mat4,
    /// World turn of the body (held props turn with it).
    yaw: f32,
    scale: f32,
    props: u32,
}

const PHONE: u32 = 0;
const PHONE_UP: u32 = 1;
const COFFEE: u32 = 2;
const DRINK: u32 = 3;
const BAG_L: u32 = 4;
const BAG_R: u32 = 5;
const BRIEFCASE: u32 = 6;
const BOX: u32 = 7;
const BOOK: u32 = 8;
const BENTO: u32 = 9;
const FLYERS: u32 = 10;
const FLYER: u32 = 11;
const BROOM: u32 = 12;
const GUITAR: u32 = 13;
const PAPER_BAG: u32 = 14;

const fn bit(prop: u32) -> u32 {
    1 << prop
}

/// Builds the role list: fixed spots first, then shares of the count.
struct Roles {
    out: Vec<City>,
    n: usize,
}

impl Roles {
    fn id(&self) -> u32 {
        self.out.len() as u32
    }

    fn v(&self, channel: u32) -> f32 {
        varied(self.id(), channel)
    }

    fn push(&mut self, act: Act, path: Path, props: u32) -> Option<&mut City> {
        if self.out.len() >= self.n {
            return None;
        }
        let id = self.id();
        self.out.push(City {
            act,
            path,
            seat: 0.0,
            scale: 0.92 + 0.14 * varied(id, 30),
            look: 0.0,
            props,
            group: (0, 1, 0.0),
            variant: varied(id, 31),
        });
        self.out.last_mut()
    }

    /// A walking line for walkers: near sidewalk mostly (seen best from the room).
    fn line(&self, speed: f32, plaza_share: f32) -> Path {
        let (pick, jitter, start) = (self.v(20), self.v(21), self.v(22));
        // The near sidewalk stays empty (see NEAREST_Z): the street's
        // walkers are on the far side, the rest round the plaza.
        let near = 0.0;
        let far = 0.9 * (1.0 - plaza_share);
        let lane = if pick < near * 0.5 {
            (NEAR_PLUS_Z - 0.15 * jitter, 1.0, NEAR_HALF)
        } else if pick < near {
            (NEAR_MINUS_Z + 0.3 * (jitter - 0.5), -1.0, NEAR_HALF)
        } else if pick < near + far * 0.5 {
            (FAR_PLUS_Z - 0.3 * jitter, 1.0, FAR_HALF)
        } else if pick < near + far {
            (FAR_MINUS_Z + 0.2 * (jitter - 0.5), -1.0, FAR_HALF)
        } else {
            return self.plaza_loop(speed);
        };
        let (z, dir, half) = lane;
        Path::Line { z, x0: (start * 2.0 - 1.0) * half, speed: dir * speed, half }
    }

    fn plaza_loop(&self, speed: f32) -> Path {
        let a = 4.9 + 0.4 * self.v(23);
        let b = 3.75 + 0.25 * self.v(24);
        let dir = if self.v(25) < 0.5 { -1.0 } else { 1.0 };
        Path::Loop { centre: FOUNTAIN, radii: (a, b), rate: dir * speed / ((a + b) * 0.5), phase: self.v(26) * TAU }
    }

    fn walkers(&mut self, act: Act, count: usize, speeds: (f32, f32), props: u32, plaza: f32) {
        for _ in 0..count {
            let speed = speeds.0 + (speeds.1 - speeds.0) * self.v(27);
            let path = self.line(speed, plaza);
            self.push(act, path, props);
        }
    }
}

fn city_roles(count: u32) -> Vec<City> {
    let n = count as usize;
    let mut r = Roles { out: Vec::with_capacity(n), n };
    let share = |p: f32| ((n as f32) * p).round() as usize;

    // The vendor behind the food cart, the busker.
    r.push(Act::Vendor, Path::Pace { at: Vec3::new(10.0, 0.0, -13.75), length: 1.0, speed: 0.2, phase: 0.0, yaw: Some(0.0) }, 0);
    r.push(Act::Busker, Path::Still { at: BUSKER, yaw: BUSKER_YAW.to_radians() }, bit(GUITAR));
    // Flyers: three by the far crossing end, two further along (none on
    // the near sidewalk).
    for (x, z, yaw) in [(2.2, -13.1, 0.0), (3.0, -12.8, 0.0), (3.8, -13.1, 0.0), (-9.6, -12.4, -FRAC_PI_2), (14.4, -12.5, FRAC_PI_2)] {
        r.push(Act::Flyer, Path::Still { at: Vec3::new(x, 0.0, z), yaw }, bit(FLYERS) | bit(FLYER));
    }
    // Sweepers, about a metre every ten seconds.
    for (x, z, length) in [(-17.5, -14.2, 5.0), (20.5, -14.2, 4.0), (-10.5, -12.4, 5.0)] {
        let phase = r.v(40);
        r.push(Act::Sweep, Path::Pace { at: Vec3::new(x, 0.0, z), length, speed: 0.12, phase, yaw: None }, bit(BROOM));
    }
    // The café terrace.
    for &((x, z), (tx, tz)) in TERRACE_SEATS.iter().take(share(0.03).min(TERRACE_SEATS.len())) {
        let yaw = (tx - x).atan2(tz - z);
        if let Some(c) = r.push(Act::Terrace, Path::Still { at: Vec3::new(x, 0.0, z), yaw }, bit(COFFEE)) {
            c.seat = 0.45;
        }
    }
    // Plaza benches: reading, eating, resting.
    for &(x, z, yaw) in BENCH_SEATS.iter().take(share(0.03).min(BENCH_SEATS.len())) {
        let pick = r.v(41);
        let (act, props) = if pick < 0.4 {
            (Act::Read, bit(BOOK))
        } else if pick < 0.7 {
            (Act::Eat, bit(BENTO))
        } else {
            (Act::Rest, if pick < 0.85 { bit(PHONE) } else { 0 })
        };
        if let Some(c) = r.push(act, Path::Still { at: Vec3::new(x, 0.0, z), yaw: yaw.to_radians() }, props) {
            c.seat = 0.45;
        }
    }
    // The bus stop: four on the shelter bench (facing the road), the rest
    // standing at its ends looking out for the bus (it comes from -x).
    let bus = share(0.03).min(10);
    for j in 0..bus {
        let phone = if r.v(42) < 0.5 { bit(PHONE) } else { 0 };
        // Across the road (the near side's shelter stays empty: nobody
        // stands outside the room's windows), standing by the kerb looking
        // out for the bus.
        let at = Vec3::new(10.8 + 0.6 * j as f32, 0.0, -12.2 - 0.4 * r.v(43));
        let yaw = FRAC_PI_2 + (r.v(44) - 0.5) * 0.9;
        r.push(Act::BusStand, Path::Still { at, yaw }, phone);
    }
    // Queues: the food cart (toward -x along the kerb side) and the tea stand.
    let queue = share(0.015).min(8);
    for i in 0..queue {
        let phone = if r.v(45) < 0.5 { bit(PHONE) } else { 0 };
        if i < 5 {
            let at = Vec3::new(8.4 - 0.65 * i as f32, 0.0, -12.3 - 0.1 * r.v(46));
            let (act, props) = if i == 0 { (Act::Buyer, bit(PAPER_BAG)) } else { (Act::Queue, phone) };
            r.push(act, Path::Still { at, yaw: FRAC_PI_2 }, props);
        } else {
            let at = Vec3::new(15.4 + 0.2 * r.v(46), 0.0, -14.15 + 0.62 * (i - 5) as f32);
            r.push(Act::Queue, Path::Still { at, yaw: PI }, phone);
        }
    }
    // Talking groups of three or four, facing each other.
    let mut talkers = share(0.08);
    for (g, &(gx, gz)) in GROUPS.iter().enumerate() {
        if talkers == 0 {
            break;
        }
        let size = (3 + (varied(g as u32, 47) < 0.5) as usize).min(talkers);
        talkers -= size;
        let seed = varied(g as u32, 48);
        for m in 0..size {
            let angle = m as f32 / size as f32 * TAU + seed * TAU + (r.v(49) - 0.5) * 0.4;
            let radius = 0.5 + 0.1 * r.v(50);
            let at = Vec3::new(gx + radius * angle.sin(), 0.0, gz + radius * angle.cos());
            let yaw = (-angle.sin()).atan2(-angle.cos());
            let props = if r.v(51) < 0.3 { bit(DRINK) } else { 0 };
            if let Some(c) = r.push(Act::Talk, Path::Still { at, yaw }, props) {
                c.group = (m as u32, size as u32, seed);
            }
        }
    }
    // The busker's audience in a half ring in front of him.
    let audience = share(0.03).min(14);
    for k in 0..audience {
        let spread = if audience > 1 { k as f32 / (audience - 1) as f32 - 0.5 } else { 0.0 };
        let angle = BUSKER_YAW.to_radians() + spread * 2.0;
        let radius = 1.7 + 0.5 * r.v(52) + 0.5 * (k % 2) as f32;
        let at = BUSKER + Vec3::new(radius * angle.sin(), 0.0, radius * angle.cos());
        let yaw = (BUSKER.x - at.x).atan2(BUSKER.z - at.z);
        let props = if r.v(53) >= 0.75 { bit(PHONE_UP) } else { 0 };
        r.push(Act::Audience, Path::Still { at, yaw }, props);
    }
    // Taking photos: of the fountain, of the shopfronts, selfies.
    for _ in 0..share(0.02) {
        let (pick, a) = (r.v(54), r.v(55));
        let (at, yaw) = if pick < 0.55 {
            // Round the fountain between the benches, facing it.
            let angle = (a * 4.0).floor() * FRAC_PI_2 + (r.v(56) - 0.5) * 0.6;
            let at = FOUNTAIN + Vec3::new(2.9 * angle.sin(), 0.0, 2.9 * angle.cos());
            (at, angle + PI)
        } else {
            let x = if a < 0.5 { -26.0 + 17.0 * a * 2.0 } else { 5.0 + 20.0 * (a - 0.5) * 2.0 };
            (Vec3::new(x, 0.0, -13.0 - 0.6 * r.v(56)), if r.v(57) < 0.5 { PI } else { 0.4 })
        };
        let (act, props) = if r.v(58) < 0.3 { (Act::Selfie, bit(PHONE)) } else { (Act::Photo, bit(PHONE_UP)) };
        let yaw = if act == Act::Selfie { yaw + PI } else { yaw };
        r.push(act, Path::Still { at, yaw }, props);
    }
    // Kids running little loops round the plaza.
    for _ in 0..share(0.02) {
        let angle = r.v(59) * TAU;
        let centre = FOUNTAIN + Vec3::new(3.6 * angle.cos(), 0.0, 3.0 * angle.sin());
        let radius = 0.7 + 0.7 * r.v(60);
        let speed = 2.0 + 0.8 * r.v(61);
        let dir = if r.v(62) < 0.5 { -1.0 } else { 1.0 };
        let path = Path::Loop { centre, radii: (radius, radius * 0.8), rate: dir * speed / radius, phase: r.v(63) * TAU };
        if let Some(c) = r.push(Act::Kid, path, 0) {
            c.scale = 0.62 + 0.1 * c.variant;
        }
    }
    // Crossers, spread over the crossing's width.
    // Fewer than before: the near kerb is right outside the windows.
    for _ in 0..share(0.05).min(24) {
        let x = -1.2 + 3.4 * r.v(64);
        let dir = if (x < 0.5) == (r.v(65) < 0.8) { -1.0 } else { 1.0 };
        let path = Path::Cross {
            x,
            near_first: r.v(66) < 0.5,
            stagger: 3.5 * r.v(67),
            wait: 2.0 + 8.0 * r.v(68),
            dir,
            dz: 0.5 * r.v(69),
        };
        let props = if r.v(70) < 0.4 { bit(PHONE) } else { 0 };
        r.push(Act::Cross, path, props);
    }
    // Into the convenience store and out with a bag.
    for _ in 0..share(0.03) {
        let path = Path::Visit {
            dir: if r.v(71) < 0.5 { -1.0 } else { 1.0 },
            speed: 1.1 + 0.25 * r.v(72),
            inside: 10.0 + 20.0 * r.v(73),
            phase: 60.0 * r.v(74),
            z: -13.3 - 0.4 * r.v(75),
        };
        r.push(Act::Store, path, 0);
    }
    // Pairs walking side by side, chatting (same pace and path).
    for _ in 0..share(0.06) / 2 {
        let speed = 1.0 + 0.3 * r.v(76);
        let path = r.line(speed, 0.0);
        let Path::Line { z, x0, speed, half } = path else { continue };
        let offset = if z > -3.0 { -0.55 } else if z > -12.5 { -0.55 } else { 0.6 };
        let dir = speed.signum();
        // The actor's left is (cos yaw, 0, -sin yaw): -dir along z here.
        let look = 0.35 * (offset * -dir).signum();
        for (dz, look) in [(0.0, look), (offset, -look)] {
            let props = if r.v(77) < 0.35 { bit(DRINK) } else { 0 };
            if let Some(c) = r.push(Act::Chat, Path::Line { z: z + dz, x0, speed, half }, props) {
                c.look = look;
            }
        }
    }
    r.walkers(Act::Bags, share(0.04), (0.85, 1.1), bit(BAG_L) | bit(BAG_R), 0.0);
    r.walkers(Act::Phone, share(0.10), (0.8, 1.05), bit(PHONE), 0.05);
    r.walkers(Act::Commute, share(0.11), (1.4, 1.65), bit(BRIEFCASE), 0.0);
    r.walkers(Act::Delivery, share(0.01), (1.3, 1.5), bit(BOX), 0.0);
    r.walkers(Act::Jog, share(0.025), (2.5, 3.0), 0, 0.3);
    let rest = n.saturating_sub(r.out.len());
    r.walkers(Act::Walk, rest, (1.05, 1.45), 0, 0.12);
    r.out
}

fn arm(pose: &mut HumanoidPose, left: bool, down: f32, forward: f32, elbow: f32, inward: f32) {
    use HumanoidBone::*;
    // Standard VRM frame: facing +z, the left arm along +x in the T-pose.
    let s = if left { 1.0 } else { -1.0 };
    let (upper, lower) = if left { (LeftUpperArm, LeftLowerArm) } else { (RightUpperArm, RightLowerArm) };
    pose.set(
        upper,
        Quat::from_rotation_y(-s * inward) * Quat::from_rotation_x(-forward) * Quat::from_rotation_z(-s * down),
    );
    pose.set(lower, Quat::from_rotation_y(-s * elbow));
}

impl Actor {
    fn city_sample(&self, c: &City, time: f32) -> Sampled {
        use HumanoidBone::*;
        let w = c.path.at(time);
        let o = self.offset;
        let v = c.variant;
        let idle = (time * (0.5 + 0.3 * v) + o).sin();
        // A smooth 0..1..0 bump `len` seconds long once every `period`.
        let pulse = |period: f32, len: f32| {
            let t = (time + v * period + o).rem_euclid(period);
            if t < len { (t / len * PI).sin() } else { 0.0 }
        };
        let mut pose = HumanoidPose::new();
        let mut lift = 0.0;
        let mut yaw = w.yaw;
        let mut props = c.props;
        let speed = if matches!(c.act, Act::Sweep | Act::Vendor) { 0.0 } else { w.speed };
        let mut swing = 0.0;
        let seated = c.seat > 0.0;

        // Lower body (and arms at rest): sit, walk or run, or stand.
        if seated {
            pose.set(LeftUpperLeg, Quat::from_rotation_x(-1.5 + 0.03 * idle));
            pose.set(RightUpperLeg, Quat::from_rotation_x(-1.45 - 0.03 * idle));
            pose.set(LeftLowerLeg, Quat::from_rotation_x(1.35));
            pose.set(RightLowerLeg, Quat::from_rotation_x(1.45));
            pose.set(Spine, Quat::from_rotation_x(-0.06));
            lift = c.seat + 0.1 - self.hips * c.scale;
            arm(&mut pose, true, 1.25, 0.55, 0.7, 0.2);
            arm(&mut pose, false, 1.25, 0.55, 0.7, 0.2);
        } else if speed > 0.05 {
            let run = speed > 2.0 || c.act == Act::Kid;
            let step = if run { 1.05 } else { 0.7 } * c.scale;
            let (sw, cw) = (time * PI * speed / step + o).sin_cos();
            swing = sw;
            let (thigh, knee, bob) = if run { (0.75, 1.3, 0.06) } else { (0.42, 0.7, 0.025) };
            pose.set(LeftUpperLeg, Quat::from_rotation_x(thigh * sw));
            pose.set(RightUpperLeg, Quat::from_rotation_x(-thigh * sw));
            pose.set(LeftLowerLeg, Quat::from_rotation_x(0.1 + knee * (-cw).max(0.0)));
            pose.set(RightLowerLeg, Quat::from_rotation_x(0.1 + knee * cw.max(0.0)));
            pose.set(Hips, Quat::from_rotation_y(0.07 * sw));
            pose.set(Chest, Quat::from_rotation_y(-0.1 * sw));
            lift = bob * c.scale * (1.0 - sw.abs());
            if run {
                pose.set(Spine, Quat::from_rotation_x(0.14));
                arm(&mut pose, true, 1.25, 0.6 * sw, 1.6, 0.1);
                arm(&mut pose, false, 1.25, -0.6 * sw, 1.6, 0.1);
            } else {
                arm(&mut pose, true, 1.3, 0.32 * sw, 0.25, 0.0);
                arm(&mut pose, false, 1.3, -0.32 * sw, 0.25, 0.0);
            }
        } else {
            // Standing: the weight shifts slowly from foot to foot.
            pose.set(Hips, Quat::from_rotation_z(0.03 * idle));
            pose.set(Spine, Quat::from_rotation_z(-0.025 * idle));
            pose.set(LeftLowerLeg, Quat::from_rotation_x(0.06 * (1.0 + idle)));
            pose.set(RightLowerLeg, Quat::from_rotation_x(0.06 * (1.0 - idle)));
            arm(&mut pose, true, 1.3, 0.06, 0.18, 0.0);
            arm(&mut pose, false, 1.3, 0.06, 0.18, 0.0);
        }

        let phone = |pose: &mut HumanoidPose| {
            arm(pose, false, 1.3, if seated { 0.6 } else { 0.35 }, 1.9, 0.25);
            pose.set(Head, Quat::from_rotation_x(0.45));
        };
        let has = |prop: u32| props & bit(prop) != 0;
        match c.act {
            Act::Walk | Act::Jog | Act::Kid => {}
            Act::Phone => phone(&mut pose),
            Act::Commute => arm(&mut pose, true, 1.32, 0.04 * swing, 0.05, 0.0),
            Act::Chat => {
                // Heads turned to each other; the inner hand talks now and then.
                let g = pulse(7.0, 2.5);
                pose.set(Head, Quat::from_rotation_y(c.look) * Quat::from_rotation_x(0.05));
                let inner = c.look > 0.0;
                if g > 0.0 {
                    let wobble = 0.2 * (time * 6.0 + o).sin() * g;
                    arm(&mut pose, inner, 1.3, 0.3 + 0.4 * g, 0.4 + 1.0 * g + wobble, 0.2);
                }
                if has(DRINK) {
                    arm(&mut pose, true, 1.3, 0.3, 1.55, 0.15);
                }
            }
            Act::Bags => {
                arm(&mut pose, true, 1.15, 0.05 * swing, 0.08, 0.0);
                arm(&mut pose, false, 1.15, -0.05 * swing, 0.08, 0.0);
            }
            Act::Delivery => {
                arm(&mut pose, true, 1.3, 0.75, 1.25, 0.35);
                arm(&mut pose, false, 1.3, 0.75, 1.25, 0.35);
            }
            Act::Cross | Act::Queue | Act::BusStand | Act::BusSit | Act::Rest => {
                if has(PHONE) {
                    phone(&mut pose);
                } else if speed == 0.0 {
                    // Looking about (down the road for the bus or the light).
                    pose.set(Head, Quat::from_rotation_y(0.45 * (time * 0.3 + o).sin()));
                }
            }
            Act::Buyer => {
                let g = pulse(6.0, 1.6);
                arm(&mut pose, false, 1.3, 0.2 + 0.9 * g, 0.6 - 0.3 * g, 0.1);
            }
            Act::Flyer => {
                // Turning to the passers-by, a flyer held out every few seconds.
                yaw += 0.6 * (time * 0.35 + o).sin();
                let g = pulse(4.0 + v, 1.0);
                arm(&mut pose, true, 1.3, 0.45, 1.7, 0.3);
                arm(&mut pose, false, 1.3, 0.35 + 0.95 * g, 1.6 - 1.4 * g, 0.05);
            }
            Act::Talk => {
                let (member, size, seed) = c.group;
                let speaker = ((time / 4.5 + seed * 10.0) as u32) % size.max(1) == member;
                if speaker {
                    let (a, b) = ((time * 3.7 + o).sin(), (time * 4.3 + o).sin());
                    arm(&mut pose, false, 1.3, 0.5 + 0.2 * (time * 5.0).sin(), 1.4 + 0.4 * a, 0.3);
                    arm(&mut pose, true, 1.3, 0.3, 1.1 + 0.3 * b, 0.3);
                    pose.set(Chest, Quat::from_rotation_y(0.1 * a));
                } else {
                    pose.set(Head, Quat::from_rotation_x(0.08 + 0.06 * (time * 2.6 + o).sin()));
                    let laugh = pulse(11.0, 1.2);
                    pose.set(Chest, Quat::from_rotation_x(0.05 * laugh * (time * 30.0).sin()));
                }
                if has(DRINK) {
                    arm(&mut pose, true, 1.3, 0.3, 1.55, 0.15);
                }
            }
            Act::Terrace => {
                // Cup to the mouth now and then.
                let g = pulse(8.0 + 5.0 * v, 2.2);
                arm(&mut pose, false, 1.3, 0.35 + 0.65 * g, 1.4 + 1.0 * g, 0.15);
                arm(&mut pose, true, 1.25, 0.75, 0.9, 0.15);
                pose.set(Head, Quat::from_rotation_x(0.1 - 0.25 * g));
            }
            Act::Vendor => {
                let a = (time * 7.0 + o).sin();
                arm(&mut pose, true, 1.3, 0.75, 1.3 + 0.25 * a, 0.3);
                arm(&mut pose, false, 1.3, 0.75, 1.3 - 0.25 * (time * 5.3).cos(), 0.3);
                pose.set(Head, Quat::from_rotation_x(0.3));
            }
            Act::Read => {
                arm(&mut pose, true, 1.3, 0.55, 1.75, 0.3);
                arm(&mut pose, false, 1.3, 0.55, 1.75, 0.3);
                pose.set(Head, Quat::from_rotation_x(0.5));
            }
            Act::Eat => {
                let g = pulse(5.0, 1.6);
                arm(&mut pose, true, 1.3, 0.45, 1.65, 0.25);
                arm(&mut pose, false, 1.3, 0.4 + 0.6 * g, 1.5 + 0.9 * g, 0.25);
                pose.set(Head, Quat::from_rotation_x(0.35 - 0.35 * g));
            }
            Act::Busker => {
                arm(&mut pose, true, 1.0, 0.7, 1.5, 0.0);
                arm(&mut pose, false, 1.3, 0.35, 1.55 + 0.25 * (time * 9.0).sin(), 0.25);
                pose.set(Head, Quat::from_rotation_x(0.15 + 0.1 * (time * 4.0).sin()));
                pose.set(Hips, Quat::from_rotation_z(0.05 * (time * 2.0).sin()));
            }
            Act::Audience => {
                if has(PHONE_UP) {
                    arm(&mut pose, true, 1.3, 1.25, 1.25, 0.5);
                    arm(&mut pose, false, 1.3, 1.25, 1.25, 0.5);
                } else if v < 0.45 {
                    let clap = (time * TAU * 1.8 + o).sin();
                    arm(&mut pose, true, 1.3, 0.8, 1.6, 0.45 + 0.2 * clap);
                    arm(&mut pose, false, 1.3, 0.8, 1.6, 0.45 + 0.2 * clap);
                } else {
                    let sway = (time * 2.2 + o).sin();
                    pose.set(Chest, Quat::from_rotation_z(0.08 * sway));
                    pose.set(Head, Quat::from_rotation_z(0.06 * sway));
                }
            }
            Act::Sweep => {
                arm(&mut pose, true, 1.3, 0.55, 0.7, 0.35);
                arm(&mut pose, false, 1.3, 0.45, 0.9, 0.4);
                pose.set(Chest, Quat::from_rotation_y(0.35 * (time * 2.2 + o).sin()));
                pose.set(Spine, Quat::from_rotation_x(0.2));
            }
            Act::Photo => {
                let up = 1.0 - pulse(7.0, 2.5);
                arm(&mut pose, true, 1.3, 0.3 + 0.95 * up, 1.9 - 0.65 * up, 0.5);
                arm(&mut pose, false, 1.3, 0.3 + 0.95 * up, 1.9 - 0.65 * up, 0.5);
            }
            Act::Selfie => {
                arm(&mut pose, false, 1.3, 1.9, 0.25, 0.1);
                pose.set(Head, Quat::from_rotation_z(0.15) * Quat::from_rotation_x(-0.1));
            }
            Act::Store => {
                if w.after {
                    props |= bit(BAG_R);
                    arm(&mut pose, false, 1.2, -0.05 * swing, 0.08, 0.0);
                }
            }
        }

        let root = if w.shown {
            Mat4::from_translation(w.place + Vec3::Y * lift)
                * Mat4::from_rotation_y(yaw)
                * Mat4::from_scale(Vec3::splat(c.scale) * self.body)
                * self.normalization
        } else {
            props = 0;
            Mat4::ZERO
        };
        Sampled { pose, root, yaw, scale: c.scale, props }
    }
}

/// Where a held prop part hangs: 0 left hand, 1 right hand, 2 between the
/// hands, 3 the chest.
struct PropSlot {
    prop: u32,
    attach: u8,
    /// The part's own place relative to that point (actor-facing frame).
    rest: Mat4,
}

/// Every part of every held prop (sizes in metres, x to the actor's left,
/// z forward): (prop, attach point, feature-pack part).
fn prop_parts() -> Vec<(u32, u8, serde_json::Value)> {
    use serde_json::json;
    let part = |shape: &str, size: [f32; 3], pos: [f32; 3], rot: [f32; 3], color: &str| {
        json!({ "shape": shape, "size": size, "pos": pos, "rot": rot, "color": color, "roughness": 0.6 })
    };
    vec![
        (PHONE, 1, part("box", [0.07, 0.008, 0.14], [0.0, 0.02, 0.06], [-35.0, 0.0, 0.0], "151515")),
        (PHONE_UP, 2, part("box", [0.14, 0.07, 0.008], [0.0, 0.04, 0.04], [0.0, 0.0, 0.0], "1a1a1a")),
        (COFFEE, 1, part("cylinder", [0.08, 0.10, 0.08], [0.0, 0.03, 0.05], [0.0, 0.0, 0.0], "f2f0ea")),
        (DRINK, 0, part("cylinder", [0.09, 0.16, 0.09], [0.0, 0.05, 0.04], [0.0, 0.0, 0.0], "e6d2a8")),
        (BAG_L, 0, part("box", [0.12, 0.32, 0.30], [0.0, -0.2, 0.0], [0.0, 0.0, 0.0], "c9b083")),
        (BAG_R, 1, part("box", [0.12, 0.30, 0.28], [0.0, -0.19, 0.0], [0.0, 0.0, 0.0], "eeeeee")),
        (BRIEFCASE, 0, part("box", [0.10, 0.30, 0.40], [0.0, -0.18, 0.0], [0.0, 0.0, 0.0], "3b2a20")),
        (BOX, 2, part("box", [0.36, 0.26, 0.30], [0.0, 0.08, 0.06], [0.0, 0.0, 0.0], "b08850")),
        (BOOK, 2, part("box", [0.24, 0.16, 0.03], [0.0, 0.06, 0.04], [-50.0, 0.0, 0.0], "2c5d8a")),
        (BENTO, 0, part("box", [0.18, 0.05, 0.12], [0.0, 0.02, 0.05], [0.0, 0.0, 0.0], "c94c2e")),
        (FLYERS, 0, part("box", [0.21, 0.04, 0.29], [0.0, 0.03, 0.06], [0.0, 0.0, 0.0], "f3efe2")),
        (FLYER, 1, part("box", [0.15, 0.004, 0.21], [0.0, 0.0, 0.1], [0.0, 0.0, 0.0], "ffffff")),
        (BROOM, 2, part("cylinder", [0.03, 1.2, 0.03], [0.0, -0.4, 0.23], [-30.0, 0.0, 0.0], "a07a4a")),
        (BROOM, 2, part("box", [0.32, 0.06, 0.10], [0.0, -0.87, 0.5], [-30.0, 0.0, 0.0], "4a4a4a")),
        (GUITAR, 3, part("box", [0.34, 0.44, 0.10], [-0.06, -0.2, 0.17], [0.0, 0.0, -62.0], "8b4a1e")),
        (GUITAR, 3, part("box", [0.05, 0.62, 0.03], [0.36, 0.02, 0.19], [0.0, 0.0, -62.0], "3b2414")),
        (PAPER_BAG, 1, part("box", [0.15, 0.20, 0.10], [0.0, -0.11, 0.0], [0.0, 0.0, 0.0], "c8a57a")),
    ]
}

/// The held props as one rigid model (a palette entry per part) and what
/// each palette slot is.
fn props_model() -> Res<(Model, Vec<PropSlot>)> {
    let list = prop_parts();
    let parts = list
        .iter()
        .map(|(_, _, value)| serde_json::from_value::<crate::feature::Part>(value.clone()))
        .collect::<Result<Vec<_>, _>>()
        .map_err(|e| format!("crowd props: {e}"))?;
    let refs: Vec<&crate::feature::Part> = parts.iter().collect();
    let model = crate::feature::group_model(&crate::feature::group_glb(&refs), "crowd props")?;
    let slots = model
        .palette_layout
        .iter()
        .enumerate()
        .map(|(i, slot)| {
            let rest = model.palette.get(i).copied().unwrap_or(Mat4::IDENTITY);
            match *slot {
                PaletteSlot::Node(node) if node < list.len() => PropSlot { prop: list[node].0, attach: list[node].1, rest },
                // Not a part: never shown.
                _ => PropSlot { prop: 31, attach: 0, rest },
            }
        })
        .collect();
    Ok((model, slots))
}

/// What the crowd holds: an instance per actor, every part's palette entry
/// the hand's (or chest's) place times the part's own, or zero when that
/// actor does not hold it.
struct HeldProps {
    model: GpuModel,
    slots: Vec<PropSlot>,
    palettes: Vec<Mat4>,
}

impl HeldProps {
    fn new(gpu: &mut Gpu, count: u32) -> Res<Self> {
        let (model, slots) = props_model()?;
        let gpu_model = guarded("crowd props upload", || gpu.upload_inner(&model, false, count, count))?;
        gpu_model.set_shadowless(vec![true; gpu_model.draws.len()]);
        if gpu_model.palette_len != slots.len() {
            return Err("crowd props: palette does not match the parts".into());
        }
        let palettes = vec![Mat4::ZERO; slots.len() * count as usize];
        Ok(Self { model: gpu_model, slots, palettes })
    }
}

#[cfg(test)]
mod city_tests {
    use super::*;

    #[test]
    fn city_keeps_out_of_the_room_and_off_the_road() {
        let roles = city_roles(600);
        assert_eq!(roles.len(), 600);
        let mut crossed = 0;
        for c in &roles {
            for step in 0..960 {
                let time = step as f32 * 0.25;
                let w = c.path.at(time);
                assert!(w.place.is_finite(), "{:?}", c.act);
                assert!(w.place.z <= NEAREST_Z, "{:?} at {:?} t {time}", c.act, w.place);
                // Fixed spots are placed out there (not just clamped).
                if let Path::Still { at, .. } = c.path {
                    assert!(at.z <= NEAREST_Z, "{:?} placed at {at:?}", c.act);
                }
                // The road (the near kerb's waiting line at -4.6 aside).
                if w.shown && w.place.z < NEAREST_Z - 0.01 && w.place.z > -11.45 {
                    assert_eq!(c.act, Act::Cross, "{:?} on the road at {:?}", c.path, w.place);
                    assert!((-1.5..=2.5).contains(&w.place.x), "{:?}", w.place);
                    assert!(pedestrian_green(time), "crossing on red at {time}");
                    crossed += 1;
                }
            }
        }
        assert!(crossed > 0, "somebody crosses");
    }

    /// Who stands where in front of the windows (|x| < 8): count per act
    /// and depth band, averaged over a minute. `cargo test --release --lib
    /// window_view_report -- --ignored --nocapture`.
    #[test]
    #[ignore]
    fn window_view_report() {
        let roles = city_roles(350);
        let mut bands: std::collections::BTreeMap<(i32, String), f32> = Default::default();
        for c in &roles {
            for step in 0..60 {
                let w = c.path.at(step as f32);
                if w.shown && w.place.x.abs() < 8.0 {
                    *bands.entry((w.place.z.floor() as i32, format!("{:?}", c.act))).or_default() += 1.0 / 60.0;
                }
            }
        }
        for ((z, act), n) in bands {
            if n >= 0.5 {
                println!("z {z:>4} {act:<12} {n:.1}");
            }
        }
    }

    #[test]
    fn city_roles_are_varied_and_fixed() {
        let a = city_roles(600);
        let b = city_roles(600);
        for (x, y) in a.iter().zip(&b) {
            assert_eq!(x.act, y.act);
        }
        let kinds: std::collections::HashSet<_> = a.iter().map(|c| format!("{:?}", c.act)).collect();
        assert!(kinds.len() >= 24, "{kinds:?}");
        // Small counts still work.
        assert_eq!(city_roles(7).len(), 7);
    }

    /// Posing cost, grid against city, as `Crowd::update` splits it (no
    /// GPU): `cargo test --release --lib pose_cost -- --ignored --nocapture`.
    #[test]
    #[ignore]
    fn pose_cost() {
        let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("models/shapell-vrm1/shapell.vrm");
        let Ok(model) = crate::model::load_file(&path) else { return };
        let count = 600;
        let threads = std::thread::available_parallelism().map_or(4, |n| n.get().saturating_sub(1).max(1));
        let (_, slots) = props_model().expect("props");
        let height = model.bounds_max.y - model.bounds_min.y;
        for (name, city) in [("grid", false), ("city", true)] {
            let mut rig = Rig::from_glb(&model.data).expect("rig");
            rig.set_collision(CollisionSettings::off());
            let mut rigs = vec![rig; count];
            let roles = city_roles(count as u32);
            let actors: Vec<Actor> = (0..count as u32)
                .map(|id| {
                    let mut a = Actor::new(id, Vec3::new(id as f32 * 0.1, 0.0, -3.0), model.root_transform, height, 0.8);
                    a.kind = id % 8;
                    a.city = city.then(|| roles[id as usize]);
                    a
                })
                .collect();
            let len = model.palette.len();
            let mut palettes = vec![Mat4::IDENTITY; len * count];
            let mut held = vec![Mat4::ZERO; slots.len() * count];
            let used: &[PropSlot] = if city { &slots } else { &[] };
            let per = count.div_ceil(threads);
            let mut times = Vec::new();
            for frame in 0..120 {
                let started = std::time::Instant::now();
                let time = frame as f32 / 60.0;
                let held_chunks: Vec<&mut [Mat4]> = if city {
                    held.chunks_mut(slots.len() * per).collect()
                } else {
                    (0..threads).map(|_| -> &mut [Mat4] { &mut [] }).collect()
                };
                std::thread::scope(|scope| {
                    for (((rigs, actors), palettes), held) in rigs
                        .chunks_mut(per)
                        .zip(actors.chunks(per))
                        .zip(palettes.chunks_mut(per * len))
                        .zip(held_chunks)
                    {
                        let layout = &model.palette_layout;
                        scope.spawn(move || {
                            if std::env::var_os("CROWD_PLAIN_PRIORITY").is_none() {
                                favour_this_thread();
                            }
                            pose_actors(rigs, actors, palettes, len, layout, time, true, Some(1.0 / 60.0), (used, held, Hands::default()), (Lod { view: None, frame: 0 }, &mut [], &mut []))
                        });
                    }
                });
                times.push(started.elapsed().as_secs_f64() * 1000.0);
            }
            times.sort_by(f64::total_cmp);
            println!("{name}: {count} actors, {threads} threads, pose median {:.2} ms, p95 {:.2} ms", times[60], times[114]);
        }
    }

    #[test]
    fn held_props_build_one_slot_per_part() {
        let (model, slots) = props_model().expect("props model");
        assert_eq!(slots.len(), prop_parts().len());
        assert!(slots.iter().all(|s| s.prop < 31));
        assert_eq!(model.palette.len(), slots.len());
    }
}

fn varied(id: u32, channel: u32) -> f32 {
    let mut value = id.wrapping_add(channel.wrapping_mul(0x9e37_79b9));
    value = (value ^ (value >> 16)).wrapping_mul(0x7feb_352d);
    value = (value ^ (value >> 15)).wrapping_mul(0x846c_a68b);
    ((value ^ (value >> 16)) >> 8) as f32 / 16_777_216.0
}

// ---------------------------------------------------------------------------
// Mixed crowds: several models, and every person dressed a little
// differently (POST /api/window/crowd?models=...&weights=...).

/// One model's share of a mixed crowd.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Share {
    /// Relative weight among the weighted models.
    Weight(f32),
    /// Exactly this many people (mascots: a couple, not a tenth).
    Exactly(u32),
}

impl Share {
    /// `2.5` a weight, `n2` exactly two people.
    pub fn parse(text: &str) -> Option<Self> {
        let text = text.trim();
        match text.strip_prefix('n') {
            Some(n) => n.parse::<u32>().ok().map(Share::Exactly),
            None => text.parse::<f32>().ok().filter(|w| w.is_finite() && *w >= 0.0).map(Share::Weight),
        }
    }
}

/// Which model (index into `shares`) each of `count` actors gets, from its
/// id only: the exact counts first, on ids spread over the whole crowd,
/// then the rest by weight (no weighted model: the first model).
fn assign_models(shares: &[Share], count: u32) -> Vec<usize> {
    let mut picks = vec![usize::MAX; count as usize];
    let mut order: Vec<u32> = (0..count).collect();
    order.sort_by(|a, b| varied(*a, 60).total_cmp(&varied(*b, 60)));
    let mut next = order.into_iter();
    for (index, share) in shares.iter().enumerate() {
        if let Share::Exactly(n) = *share {
            for id in next.by_ref().take(n as usize) {
                picks[id as usize] = index;
            }
        }
    }
    let weights: Vec<(usize, f32)> = shares
        .iter()
        .enumerate()
        .filter_map(|(i, s)| match *s {
            Share::Weight(w) if w > 0.0 => Some((i, w)),
            _ => None,
        })
        .collect();
    let total: f32 = weights.iter().map(|w| w.1).sum();
    for (id, pick) in picks.iter_mut().enumerate() {
        if *pick != usize::MAX {
            continue;
        }
        let mut u = varied(id as u32, 61) * total;
        *pick = weights.first().map_or(0, |w| w.0);
        for &(index, weight) in &weights {
            if u < weight {
                *pick = index;
                break;
            }
            u -= weight;
        }
    }
    picks
}

/// Recolour class of a material, by its name (VRoid: `..._Hair_00_HAIR`,
/// `..._Tops_01_CLOTH`, `..._Body_00_SKIN`...): 0 never (skin, face,
/// eyes, anything unknown), 1 hair, 2 tops / clothes, 3 outerwear and
/// bottoms, 4 shoes and socks.
fn tint_class(name: &str) -> u32 {
    let name = name.to_ascii_lowercase();
    let has = |words: &[&str]| words.iter().any(|w| name.contains(w));
    if has(&["face", "eye", "skin", "body", "brow", "lash", "mouth", "teeth", "tongue", "iris", "cheek", "head"]) {
        0
    } else if has(&["hair"]) {
        1
    } else if has(&["shoe", "boot", "sock", "sneaker"]) {
        4
    } else if has(&["bottom", "pant", "skirt", "short", "jean", "trouser", "blazer", "jacket", "coat", "outer", "hood"]) {
        3
    } else if has(&["top", "cloth", "shirt", "dress", "onepiece", "uniform", "sweater", "vest"]) {
        2
    } else {
        0
    }
}

/// Per material of `model`: its recolour class and 1 / its average
/// luminance (base texture times colour), so that a recolour lands on the
/// intended shade. None when nothing in the model is recoloured.
fn tint_classes(model: &Model) -> Option<Vec<(u32, f32)>> {
    let classes: Vec<u32> = model.materials.iter().map(|m| tint_class(&m.name)).collect();
    if classes.iter().all(|&c| c == 0) {
        return None;
    }
    let image_of = |m: usize| {
        model.materials[m]
            .base_tex
            .and_then(|t| model.textures.get(t.texture))
            .and_then(|t| t.image)
            .filter(|&image| model.images.get(image).is_some_and(|i| i.range.is_some()))
    };
    let mut images: Vec<usize> = (0..classes.len()).filter(|&m| classes[m] != 0).filter_map(image_of).collect();
    images.sort_unstable();
    images.dedup();
    let jobs: Vec<&[u8]> = images
        .iter()
        .filter_map(|&i| model.images[i].range.clone().map(|r| &model.data[r]))
        .collect();
    let decoded: std::collections::HashMap<usize, super::Decoded> = images
        .iter()
        .zip(super::decode_parallel(&jobs, 16384))
        .filter_map(|(&image, d)| Some((image, d.ok()?)))
        .collect();
    let lum = |c: [f32; 3]| 0.2126 * c[0] + 0.7152 * c[1] + 0.0722 * c[2];
    Some(
        classes
            .iter()
            .enumerate()
            .map(|(m, &class)| {
                if class == 0 {
                    return (0, 0.0);
                }
                let c = model.materials[m].base_color;
                // The texture where the mesh actually uses it (atlases
                // carry unused, often black, areas that a plain average
                // counts), else the whole image.
                let texture = image_of(m)
                    .and_then(|i| decoded.get(&i))
                    .and_then(|d| uv_luminance(model, m, d).or_else(|| average_luminance(&d.rgba)))
                    .unwrap_or(1.0);
                // Very dark materials (a near-black base colour factor)
                // stay normalised; the shader caps the result.
                let average = (texture * lum([c[0], c[1], c[2]])).clamp(0.004, 1.0);
                (class, 1.0 / average)
            })
            .collect(),
    )
}

/// Average linear luminance of `image` sampled at the UVs of the vertices
/// of material `material`'s draws (opaque texels only, up to about 20 000).
fn uv_luminance(model: &Model, material: usize, image: &super::Decoded) -> Option<f32> {
    let (w, h) = (image.width as usize, image.height as usize);
    if w == 0 || h == 0 || image.rgba.len() < w * h * 4 {
        return None;
    }
    let lut: Vec<f32> = (0..=255u8).map(|v| srgb_channel(f32::from(v) / 255.0)).collect();
    let total: usize = model.draws.iter().filter(|d| d.material == material).map(|d| d.indices.len()).sum();
    let step = (total / 20_000).max(1);
    let (mut sum, mut n) = (0.0f64, 0u32);
    for draw in model.draws.iter().filter(|d| d.material == material) {
        let Some(stream) = model.streams.get(draw.stream) else { continue };
        for &index in draw.indices.iter().step_by(step) {
            let Some(v) = stream.vertices.get(index as usize) else { continue };
            let (u, t) = (v.uv[0].rem_euclid(1.0), v.uv[1].rem_euclid(1.0));
            if !u.is_finite() || !t.is_finite() {
                continue;
            }
            let x = ((u * w as f32) as usize).min(w - 1);
            let y = ((t * h as f32) as usize).min(h - 1);
            let p = &image.rgba[(y * w + x) * 4..(y * w + x) * 4 + 4];
            if p[3] < 128 {
                continue;
            }
            let l = 0.2126 * lut[p[0] as usize] + 0.7152 * lut[p[1] as usize] + 0.0722 * lut[p[2] as usize];
            sum += f64::from(l);
            n += 1;
        }
    }
    (n >= 16).then(|| (sum / f64::from(n)) as f32)
}

/// Average linear luminance of the opaque texels of an sRGB RGBA8 image
/// (about 65 000 of them sampled).
fn average_luminance(rgba: &[u8]) -> Option<f32> {
    let texels = rgba.len() / 4;
    let step = (texels / 65_536).max(1);
    let lut: Vec<f32> = (0..=255u8).map(|v| srgb_channel(f32::from(v) / 255.0)).collect();
    let (mut sum, mut n) = (0.0f64, 0u32);
    for t in (0..texels).step_by(step) {
        let p = &rgba[t * 4..t * 4 + 4];
        if p[3] < 128 {
            continue;
        }
        let l = 0.2126 * lut[p[0] as usize] + 0.7152 * lut[p[1] as usize] + 0.0722 * lut[p[2] as usize];
        sum += f64::from(l);
        n += 1;
    }
    (n > 0).then(|| (sum / f64::from(n)) as f32)
}

/// One sRGB channel (0..1) to linear.
fn srgb_channel(c: f32) -> f32 {
    if c <= 0.04045 { c / 12.92 } else { ((c + 0.055) / 1.055).powf(2.4) }
}

/// sRGB hex to linear RGB.
fn srgb(hex: u32) -> Vec3 {
    let channel = |shift: u32| srgb_channel(((hex >> shift) & 0xff) as f32 / 255.0);
    Vec3::new(channel(16), channel(8), channel(0))
}

/// Pick from `(colour, weight)` with `u` in 0..1.
fn pick_colour(list: &[(u32, f32)], u: f32) -> u32 {
    let total: f32 = list.iter().map(|c| c.1).sum();
    let mut u = u * total;
    for &(colour, weight) in list {
        if u < weight {
            return colour;
        }
        u -= weight;
    }
    list.last().map_or(0x808080, |c| c.0)
}

/// Hair: mostly black and browns, some dark blonde, a few dyed.
const HAIR: [(u32, f32); 11] = [
    (0x2d2a2e, 5.0),
    (0x35291f, 5.0),
    (0x4a3324, 4.0),
    (0x4f3423, 3.0),
    (0x6b4a32, 2.0),
    (0x8f6d46, 1.2),
    (0x6e6258, 0.8),
    (0x5a2430, 0.6),
    (0x3e4a66, 0.4),
    (0x9a6a62, 0.5),
    (0xb79a6c, 0.4),
];

/// Tops: muted everyday colours.
const TOPS: [(u32, f32); 16] = [
    (0x1f2a44, 2.0),
    (0x3a3a3e, 2.0),
    (0xe4e0d6, 2.5),
    (0xc8b89a, 1.5),
    (0x5d6146, 1.0),
    (0x6a2e35, 0.8),
    (0xb08a3a, 0.6),
    (0x89a2bd, 1.2),
    (0x2f4a3a, 0.8),
    (0x8a8a88, 1.5),
    (0x9a5233, 0.6),
    (0x9a8aa8, 0.6),
    (0x2c2c30, 1.5),
    (0xa83a3a, 0.4),
    (0xd9c7a6, 1.0),
    (0x4e6e8e, 0.8),
];

/// Outerwear and bottoms: denim, black, khaki, greys, navy, browns.
const BOTTOMS: [(u32, f32); 9] = [
    (0x34455f, 3.0),
    (0x2e2e32, 2.5),
    (0x8e7f5e, 1.2),
    (0x55565a, 1.5),
    (0x222c40, 1.5),
    (0x4e3c2e, 0.8),
    (0xb3a383, 0.8),
    (0x6b7280, 0.8),
    (0x3c4a3a, 0.5),
];

/// Shoes: black, white, brown, grey, navy.
const SHOES: [(u32, f32); 5] = [(0x2a2a2a, 3.0), (0xdcdcdc, 2.0), (0x4a3426, 1.2), (0x6a6a6a, 1.0), (0x26314a, 0.5)];

/// One person's recolours, a column per class (hair, tops, outerwear and
/// bottoms, shoes): rgb the linear colour, a how much of it (0: the
/// model's own). About one in ten keeps the model's own clothes, one in
/// twelve its own hair.
fn tint_matrix(id: u32) -> Mat4 {
    let column = |list: &[(u32, f32)], channel: u32, keep: f32, amount: f32| {
        if varied(id, channel) < keep {
            return glam::Vec4::ZERO;
        }
        // A touch lighter or darker than the palette colour.
        let value = 0.85 + 0.3 * varied(id, channel + 1);
        (srgb(pick_colour(list, varied(id, channel + 2))) * value).extend(amount)
    };
    Mat4::from_cols(
        column(&HAIR, 70, 0.08, 0.9),
        column(&TOPS, 73, 0.1, 0.85),
        column(&BOTTOMS, 76, 0.1, 0.85),
        column(&SHOES, 79, 0.15, 0.8),
    )
}

#[cfg(test)]
mod mix_tests {
    use super::*;

    #[test]
    fn models_are_assigned_by_share() {
        let shares = [Share::Weight(3.0), Share::Weight(1.0), Share::Exactly(2)];
        let picks = assign_models(&shares, 600);
        assert_eq!(picks, assign_models(&shares, 600), "fixed by id");
        let count = |i: usize| picks.iter().filter(|&&p| p == i).count();
        assert_eq!(count(2), 2);
        assert!((400..500).contains(&count(0)), "{}", count(0));
        assert!((100..200).contains(&count(1)), "{}", count(1));
        // Only exact counts: the rest goes to the first model.
        let picks = assign_models(&[Share::Exactly(1), Share::Exactly(1)], 5);
        assert_eq!(picks.iter().filter(|&&p| p == 1).count(), 1);
        assert!(picks.iter().all(|&p| p < 2));
        assert_eq!(Share::parse("n2"), Some(Share::Exactly(2)));
        assert_eq!(Share::parse("0.5"), Some(Share::Weight(0.5)));
        assert_eq!(Share::parse("x"), None);
    }

    #[test]
    fn skin_and_faces_are_never_tinted() {
        for name in [
            "F00_000_00_FaceMouth_00_FACE",
            "F00_000_00_EyeWhite_00_EYE",
            "F00_000_00_Face_00_SKIN",
            "F00_002_02_Body_00_SKIN",
            "body",
            "faceex01",
            "mat_24",
        ] {
            assert_eq!(tint_class(name), 0, "{name}");
        }
        assert_eq!(tint_class("F00_000_Hair_00_HAIR_01"), 1);
        assert_eq!(tint_class("Hair"), 1);
        assert_eq!(tint_class("F00_002_01_Tops_01_CLOTH"), 2);
        assert_eq!(tint_class("clothes"), 2);
        assert_eq!(tint_class("blazer"), 3);
        assert_eq!(tint_class("N00_001_03_Bottoms_01_CLOTH"), 3);
        assert_eq!(tint_class("F00_002_01_Shoes_01_CLOTH"), 4);
    }

    #[test]
    fn people_are_dressed_differently() {
        let looks: std::collections::HashSet<String> =
            (0..600).map(|id| format!("{:.3?}", tint_matrix(id).to_cols_array())).collect();
        assert!(looks.len() > 550, "{}", looks.len());
        for id in 0..600 {
            let m = tint_matrix(id);
            for c in 0..4 {
                let col = m.col(c);
                assert!(col.is_finite() && col.min_element() >= 0.0 && col.w <= 1.0);
            }
        }
    }

    /// Every bundled model's materials, classes and luminance scales:
    /// `cargo test --release --lib tint_report -- --ignored --nocapture`.
    #[test]
    #[ignore]
    fn tint_report() {
        let dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("models");
        for name in crate::server::scan_models(&dir) {
            if name.starts_with("private/") {
                continue;
            }
            let Ok(model) = crate::model::load_file(&dir.join(&name)) else { continue };
            println!("== {name}");
            let tints = tint_classes(&model).unwrap_or_default();
            for (i, m) in model.materials.iter().enumerate() {
                let t = tints.get(i).copied().unwrap_or((0, 0.0));
                println!("  {:<45} class {} scale {:.2} base {:?} alpha {:?}", m.name, t.0, t.1, m.base_color, m.alpha_mode);
            }
        }
    }

    #[test]
    fn public_models_get_tint_classes() {
        let dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("models");
        let Ok(model) = crate::model::load_file(&dir.join("vroid-hairsample-female/HairSample_Female.vrm")) else {
            return;
        };
        let tints = tint_classes(&model).expect("VRoid has hair and clothes");
        assert_eq!(tints.len(), model.materials.len());
        assert!(tints.iter().any(|t| t.0 == 1) && tints.iter().any(|t| t.0 == 2));
        assert!(tints.iter().all(|t| t.1.is_finite() && t.1 >= 0.0));
        println!("{:?}", model.materials.iter().map(|m| &m.name).zip(&tints).collect::<Vec<_>>());
    }
}
