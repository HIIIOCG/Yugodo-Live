//! Ground-truth ambient occlusion against the engine's (the "AO" debug
//! view). `AO_SETTINGS` names a `GET /api/window/settings` dump; the room is
//! built like tests/realism.rs (characters in their rest pose). For every
//! pixel the CPU traces the camera ray through all triangles (props and
//! characters, alpha cut-outs honoured, blended parts without depth write
//! left out), then `AO_RAYS` cosine-weighted rays around the surface normal:
//! an occluder at distance t counts by the same falloff the engine uses
//! (full up to 0.385 R, none from R; R = `ssao_radius`, or `AO_RADIUS`).
//! That is the reference the real-time AO should approach.
//!
//! Writes `target/out/ao-ref-<view>.png` (reference), `ao-ours-<view>.png`
//! (the engine), `ao-cmp-<view>.png` (ours | reference | difference: red
//! ours too dark, blue ours too light) and prints the errors (all, props,
//! characters). Run with
//! `cargo test --release --test ao_reference -- --ignored --nocapture`.
//! `AO_VIEWS`: `name:yaw,pitch,distance[,char];...` (char: frame character 0).

use std::path::Path;

use bake::bvh::Bvh;
use glam::{Mat4, Vec2, Vec3};
use yugodo::camera::{Preset, Subject, View};
use yugodo::feature;
use yugodo::light::Lighting;
use yugodo::model::Model;
use yugodo::render::{Frame, Gpu, GpuModel};
use yugodo::vrm::AlphaMode;

/// Alpha texture of a cut-out material, decoded small.
#[derive(Clone)]
struct AlphaTex {
    w: u32,
    h: u32,
    a: Vec<u8>,
}

impl AlphaTex {
    fn at(&self, uv: Vec2) -> f32 {
        let x = ((uv.x - uv.x.floor()) * self.w as f32) as u32;
        let y = ((uv.y - uv.y.floor()) * self.h as f32) as u32;
        self.a[(y.min(self.h - 1) * self.w + x.min(self.w - 1)) as usize] as f32 / 255.0
    }
}

/// Never moves: baked into the room's AO field.
const STILL: u8 = 0;
/// Moves without changing shape (held in a hand, turning with a body: the
/// swivel chair): its own AO, baked in its own space.
const MOVES: u8 = 1;
/// Changes shape (characters): real-time AO.
const CHARACTER: u8 = 2;

/// The window's rule (window.rs, gi_bake inputs): a group held in a hand or
/// following a body turn moves.
fn prop_class(prop: &feature::Prop, group: &str) -> u8 {
    if matches!(prop.attach, feature::Attach::Bone { .. }) || prop.follow.iter().any(|f| f.group == group) { MOVES } else { STILL }
}

/// Every triangle of the scene in world space.
#[derive(Default)]
struct Soup {
    pos: Vec<[f32; 3]>,
    nrm: Vec<Vec3>,
    uv: Vec<Vec2>,
    /// Per triangle: alpha factor, cutoff, texture (usize::MAX: none); cutoff < 0: opaque.
    cut: Vec<(f32, f32, usize)>,
    /// Per triangle: what kind of thing it is (STILL, MOVES, CHARACTER).
    class: Vec<u8>,
    /// Per triangle: double-sided material.
    two_sided: Vec<bool>,
    textures: Vec<AlphaTex>,
}

impl Soup {
    fn add(&mut self, model: &Model, place: Mat4, class: u8) {
        let mut decoded: std::collections::HashMap<usize, usize> = Default::default();
        for draw in &model.draws {
            let m = &model.materials[draw.material];
            if m.alpha_mode == AlphaMode::Blend && !m.z_write {
                continue;
            }
            let cutoff = match m.alpha_mode {
                AlphaMode::Opaque => -1.0,
                AlphaMode::Mask => m.alpha_cutoff,
                AlphaMode::Blend => 0.5,
            };
            let mut tex = usize::MAX;
            if cutoff >= 0.0
                && let Some(t) = m.base_tex
                && let Some(image) = model.textures.get(t.texture).and_then(|t| t.image)
            {
                tex = *decoded.entry(image).or_insert_with(|| {
                    let bytes = model.images[image].range.clone().map(|r| &model.data[r]).unwrap_or(&[]);
                    match image::load_from_memory(bytes) {
                        Ok(img) => {
                            let img = img.thumbnail(512, 512).to_rgba8();
                            let (w, h) = img.dimensions();
                            self.textures.push(AlphaTex { w, h, a: img.pixels().map(|p| p[3]).collect() });
                            self.textures.len() - 1
                        }
                        Err(_) => usize::MAX,
                    }
                });
            }
            let vertices = &model.streams[draw.stream].vertices;
            let world = |i: u32| {
                let v = &vertices[i as usize];
                let mut skin = Mat4::ZERO;
                let mut total = 0.0;
                for k in 0..4 {
                    let w = v.weights[k];
                    if w > 0.0 {
                        skin += model.palette[draw.joint_offset as usize + v.joints[k] as usize] * w;
                        total += w;
                    }
                }
                let skin = if total > 1e-6 { skin * (1.0 / total) } else { model.palette[draw.joint_offset as usize] };
                let to_world = place * skin;
                let p = to_world.transform_point3(Vec3::from_array(v.position));
                let n = (glam::Mat3::from_mat4(to_world).inverse().transpose() * Vec3::from_array(v.normal)).normalize_or_zero();
                (p, n, Vec2::from_array(v.uv))
            };
            for tri in draw.indices.chunks_exact(3) {
                for &i in tri {
                    let (p, n, uv) = world(i);
                    self.pos.push(p.to_array());
                    self.nrm.push(n);
                    self.uv.push(uv);
                }
                self.cut.push((m.base_color[3], cutoff, tex));
                self.class.push(class);
                self.two_sided.push(m.double_sided);
            }
        }
    }

    /// The triangles of the kinds in `keep` (textures shared).
    fn only(&self, keep: &[u8]) -> Soup {
        let mut out = Soup { textures: self.textures.clone(), ..Default::default() };
        for t in 0..self.cut.len() {
            if keep.contains(&self.class[t]) {
                out.pos.extend_from_slice(&self.pos[3 * t..3 * t + 3]);
                out.nrm.extend_from_slice(&self.nrm[3 * t..3 * t + 3]);
                out.uv.extend_from_slice(&self.uv[3 * t..3 * t + 3]);
                out.cut.push(self.cut[t]);
                out.class.push(self.class[t]);
                out.two_sided.push(self.two_sided[t]);
            }
        }
        out
    }

    fn see_through(&self, tri: usize, u: f32, v: f32) -> bool {
        let (factor, cutoff, tex) = self.cut[tri];
        if cutoff < 0.0 {
            return false;
        }
        let mut alpha = factor;
        if tex != usize::MAX {
            let uv = self.uv[3 * tri] * (1.0 - u - v) + self.uv[3 * tri + 1] * u + self.uv[3 * tri + 2] * v;
            alpha *= self.textures[tex].at(uv);
        }
        alpha < cutoff
    }

    /// Closest opaque hit: (t, triangle, u, v).
    fn trace(&self, bvh: &Bvh, origin: Vec3, dir: Vec3, t_max: f32) -> Option<(f32, usize, f32, f32)> {
        let mut start = 0.0;
        for _ in 0..64 {
            let hit = bvh.closest(origin + dir * start, dir, t_max - start)?;
            let t = start + hit.t;
            if self.see_through(hit.triangle as usize, hit.u, hit.v) {
                start = t + 1e-4;
                continue;
            }
            return Some((t, hit.triangle as usize, hit.u, hit.v));
        }
        None
    }
}

fn hash(mut x: u32) -> u32 {
    x ^= x >> 16;
    x = x.wrapping_mul(0x7feb_352d);
    x ^= x >> 15;
    x = x.wrapping_mul(0x846c_a68b);
    x ^ (x >> 16)
}

/// What a pixel sees: visibility (NaN: sky), the kind of thing, the
/// surface point and its normal (towards the camera).
#[derive(Clone, Copy)]
struct Seen {
    vis: f32,
    class: u8,
    p: Vec3,
    n: Vec3,
    /// The triangle (in the soup traced) and barycentrics of vertices 1, 2.
    tri: usize,
    u: f32,
    v: f32,
}

/// Reference visibility per pixel.
fn reference(soup: &Soup, bvh: &Bvh, camera: &yugodo::camera::Camera, w: u32, h: u32, rays: u32, radius: f32) -> Vec<Seen> {
    let inv = camera.view_proj.inverse();
    let threads = std::thread::available_parallelism().map(|n| n.get()).unwrap_or(8);
    let rows: Vec<Vec<Seen>> = std::thread::scope(|s| {
        let handles: Vec<_> = (0..threads)
            .map(|t| {
                s.spawn(move || {
                    let mut out = Vec::new();
                    for y in (t as u32..h).step_by(threads) {
                        let mut row = Vec::with_capacity(w as usize);
                        for x in 0..w {
                            let ndc = Vec2::new((x as f32 + 0.5) / w as f32 * 2.0 - 1.0, 1.0 - (y as f32 + 0.5) / h as f32 * 2.0);
                            // Reverse-Z: depth 1 is the near plane.
                            let near = inv.project_point3(Vec3::new(ndc.x, ndc.y, 1.0));
                            let dir = (near - camera.eye).normalize();
                            let Some((t, tri, u, v)) = soup.trace(bvh, camera.eye, dir, 1e4) else {
                                row.push(Seen { vis: f32::NAN, class: 0, p: Vec3::ZERO, n: Vec3::ZERO, tri: 0, u: 0.0, v: 0.0 });
                                continue;
                            };
                            let p = camera.eye + dir * t;
                            let [a, b, c] = [0, 1, 2].map(|k| Vec3::from_array(soup.pos[3 * tri + k]));
                            let mut ng = (b - a).cross(c - a).normalize_or_zero();
                            if ng.dot(dir) > 0.0 {
                                ng = -ng;
                            }
                            let mut n = (soup.nrm[3 * tri] * (1.0 - u - v) + soup.nrm[3 * tri + 1] * u + soup.nrm[3 * tri + 2] * v).normalize_or_zero();
                            if n.dot(ng) < 0.0 {
                                n = -n;
                            }
                            if n == Vec3::ZERO {
                                n = ng;
                            }
                            let origin = p + ng * (1e-3 + 1e-4 * t);
                            let up = if n.y.abs() < 0.9 { Vec3::Y } else { Vec3::X };
                            let tx = up.cross(n).normalize();
                            let ty = n.cross(tx);
                            let seed = hash(x.wrapping_mul(73_856_093) ^ y.wrapping_mul(19_349_663));
                            let side = (rays as f32).sqrt().ceil() as u32;
                            let mut occluded = 0.0;
                            for r in 0..rays {
                                // Stratified on a grid, jittered per pixel.
                                let j1 = (hash(seed ^ (2 * r + 1)) as f32) / u32::MAX as f32;
                                let j2 = (hash(seed ^ (2 * r + 2)) as f32) / u32::MAX as f32;
                                let u1 = ((r % side) as f32 + j1) / side as f32;
                                let u2 = ((r / side) as f32 + j2) / (rays.div_ceil(side)) as f32;
                                let radial = u1.sqrt();
                                let phi = std::f32::consts::TAU * u2;
                                let d = (tx * (radial * phi.cos()) + ty * (radial * phi.sin()) + n * (1.0 - u1).max(0.0).sqrt()).normalize();
                                if d.dot(ng) <= 0.0 {
                                    occluded += 1.0;
                                    continue;
                                }
                                if let Some((th, ..)) = soup.trace(bvh, origin, d, radius) {
                                    occluded += ((radius - th) / (0.615 * radius)).clamp(0.0, 1.0);
                                }
                            }
                            row.push(Seen { vis: 1.0 - occluded / rays as f32, class: soup.class[tri], p, n, tri, u, v });
                        }
                        out.push((y, row));
                    }
                    out
                })
            })
            .collect();
        let mut all: Vec<(u32, Vec<Seen>)> = handles.into_iter().flat_map(|h| h.join().unwrap()).collect();
        all.sort_by_key(|(y, _)| *y);
        all.into_iter().map(|(_, r)| r).collect()
    });
    rows.into_iter().flatten().collect()
}

fn grey(values: &[f32], w: u32, h: u32) -> Frame {
    let rgb = values
        .iter()
        .flat_map(|&v| if v.is_nan() { [43, 30, 38] } else { [(v.clamp(0.0, 1.0) * 255.0).round() as u8; 3] })
        .collect();
    Frame { width: w, height: h, rgb, alpha: Vec::new(), transparent: false }
}

#[test]
#[ignore]
fn ao_against_reference() {
    let Ok(path) = std::env::var("AO_SETTINGS") else {
        eprintln!("SKIP: AO_SETTINGS not set");
        return;
    };
    let text = std::fs::read_to_string(path).unwrap();
    let settings: yugodo::settings::Settings = serde_json::from_str(&text).unwrap();
    let value: serde_json::Value = serde_json::from_str(&text).unwrap();
    let mut gpu = Gpu::new().unwrap();
    let here = Path::new(env!("CARGO_MANIFEST_DIR"));
    let mut soup = Soup::default();
    let mut characters: Vec<GpuModel> = Vec::new();
    let mut places = Vec::new();
    for c in value["characters"].as_array().unwrap() {
        let name = c["model"].as_str().unwrap();
        let model = yugodo::model::load_file(&here.join("models").join(name)).unwrap();
        let gm = gpu.upload(&model).unwrap();
        let p = &c["placement"];
        let f = |k: &str| p[k].as_f64().unwrap_or(0.0) as f32;
        let place = Mat4::from_translation(Vec3::new(f("x"), 0.0, f("z"))) * Mat4::from_rotation_y(f("yaw").to_radians());
        gpu.place_at(&gm, place);
        soup.add(&model, place, CHARACTER);
        places.push(place);
        characters.push(gm);
    }
    let mut props = Vec::new();
    let mut lamps = Vec::new();
    for (f, params) in &settings.active_features() {
        for prop in &f.props {
            for (group, bytes) in feature::prop_groups(prop) {
                let row = match prop.attach {
                    feature::Attach::Character { row } => places.get(row).copied(),
                    _ => None,
                };
                let m = feature::group_matrix(prop, &group, params, row, |_| None);
                lamps.extend(feature::group_lamp_list(prop, &group, params, m));
                let source = feature::group_model(&bytes, &group).unwrap();
                soup.add(&source, m, prop_class(prop, &group));
                let mut merged = feature::group_model(&bytes, &group).unwrap();
                yugodo::merge::merge_static_draws(&mut merged);
                let gm = gpu.upload_scene(&merged).unwrap();
                gm.set_shadowless(feature::shadowless_draws(&merged));
                if feature::group_pbr(prop, &group) {
                    gpu.shade_prop_pbr(&gm);
                }
                gpu.place_at(&gm, m);
                props.push(gm);
            }
        }
    }
    gpu.set_lamps(lamps);
    eprintln!("{} triangles, {} prop groups, {} characters", soup.cut.len(), props.len(), characters.len());
    // AO_FIELD: a cache file of the still props' baked AO field (built and
    // written when missing), handed to the engine.
    if let Ok(cache) = std::env::var("AO_FIELD") {
        let field = std::fs::read(&cache).ok().and_then(|b| bake::ao_field::AoField::from_bytes(&b)).unwrap_or_else(|| {
            let still = soup.only(&[STILL]);
            let env = |k: &str, d: f32| std::env::var(k).ok().and_then(|v| v.parse().ok()).unwrap_or(d);
            let ao = bake::ao_field::AoSettings { cell: env("AO_CELL", 0.02), radius: env("AO_RADIUS", 0.6), rays: env("AO_BAKE_RAYS", 128.0) as u32, threads: 0 };
            let started = std::time::Instant::now();
            let occ = bake::ao_field::Occluders { positions: &still.pos, normals: &still.nrm, two_sided: &still.two_sided, see_through: |t, u, v| still.see_through(t, u, v) };
            let f = bake::ao_field::AoField::build(&occ, (Vec3::new(-5.6, -0.1, -2.0), Vec3::new(5.6, 3.3, 5.2)), ao);
            eprintln!("ao field baked in {:.1} s", started.elapsed().as_secs_f32());
            std::fs::write(&cache, f.to_bytes()).unwrap();
            f
        });
        eprintln!("ao field: {} bricks", field.bricks());
        // The movers (the swivel chair) with their own field, as the window
        // hands them in: traced where they stand (so their place is the
        // identity), multiplied with the room's in the shader.
        let movers = soup.only(&[MOVES]);
        if movers.cut.is_empty() || std::env::var("AO_NO_MOVERS").is_ok() {
            gpu.set_ao_field(Some(&field), &[]);
        } else {
            let (mut lo, mut hi) = (Vec3::splat(f32::MAX), Vec3::splat(f32::MIN));
            for p in &movers.pos {
                lo = lo.min(Vec3::from_array(*p));
                hi = hi.max(Vec3::from_array(*p));
            }
            let occ = bake::ao_field::Occluders { positions: &movers.pos, normals: &movers.nrm, two_sided: &movers.two_sided, see_through: |t, u, v| movers.see_through(t, u, v) };
            let reach = Vec3::splat(0.6);
            let own = bake::ao_field::AoField::build(&occ, (lo - reach, hi + reach), bake::ao_field::AoSettings { rays: 128, ..Default::default() });
            gpu.set_ao_field(Some(&field), &[("movers".to_string(), &own)]);
            gpu.set_ao_mover_places(&[("movers".to_string(), Mat4::IDENTITY)]);
            eprintln!("movers: own field, {} bricks", own.bricks());
        }
    }
    let started = std::time::Instant::now();
    let bvh = Bvh::build(&soup.pos);
    eprintln!("bvh {:.1} s", started.elapsed().as_secs_f32());
    let light = value["light"]["direction"]
        .as_array()
        .and_then(|d| Lighting::from_direction([0, 1, 2].map(|i| d[i].as_f64().unwrap_or(0.0) as f32)))
        .unwrap_or_default();
    let mut post = yugodo::render::window_fx();
    for (key, v) in &settings.fx {
        if let Some(n) = v.as_f64().or_else(|| v.as_bool().map(f64::from)) {
            post.set(key, n);
        }
    }
    if let Ok(list) = std::env::var("AO_SET") {
        for kv in list.split(',') {
            if let Some((k, v)) = kv.split_once('=') {
                post.set(k.trim(), v.trim().parse().unwrap_or(0.0));
            }
        }
    }
    let radius: f32 = std::env::var("AO_RADIUS").ok().and_then(|v| v.parse().ok()).unwrap_or(post.ssao_radius.max(0.05));
    let rays: u32 = std::env::var("AO_RAYS").ok().and_then(|v| v.parse().ok()).unwrap_or(256);
    let (w, h): (u32, u32) = (960, 600);
    // AO_DEBUG_VIEW: another view than "ao" (e.g. "final": the picture).
    gpu.debug_view = yugodo::debug_view::index(&std::env::var("AO_DEBUG_VIEW").unwrap_or_else(|_| "ao".into())).unwrap();
    gpu.set_screen_gi_warmup(std::env::var("AO_WARMUP").ok().and_then(|v| v.parse().ok()).unwrap_or(64));
    let models: Vec<&GpuModel> = characters.iter().chain(props.iter()).collect();
    let out = here.join("target/out");
    std::fs::create_dir_all(&out).unwrap();
    // `name:eye x,y,z,target x,y,z,fov;...` (the window's cameras).
    let views = std::env::var("AO_VIEWS").unwrap_or_else(|_| {
        "live:-0.78,1.82,8.35,3.25,1.01,1.35,22;wide:-1.29,2.2,12.03,-0.02,1.14,0.02,30;close:-1.8,1.42,4.48,0.58,0.89,0.02,30".into()
    });
    let room = Subject { min: Vec3::new(-5.0, 0.0, -1.4), max: Vec3::new(5.0, 3.0, 4.6), head: None, eyes: None };
    for spec in views.split(';') {
        let Some((name, nums)) = spec.split_once(':') else { continue };
        let n: Vec<f32> = nums.split(',').filter_map(|v| v.trim().parse().ok()).collect();
        assert_eq!(n.len(), 7, "AO_VIEWS {name}: eye, target, fov");
        let fixed = yugodo::camera::Fixed::new(Vec3::new(n[0], n[1], n[2]), Vec3::new(n[3], n[4], n[5]), n[6]).unwrap();
        let subject = room;
        let view = View { preset: Preset::Fixed(fixed), ..View::default() };
        let camera = yugodo::camera::camera(&subject, &view, w, h).unwrap();
        // AO_REPEAT: more rounds first, so the history holds as many frames
        // as the window's (each round is 16 + 1; the window keeps ~64).
        for _ in 1..std::env::var("AO_REPEAT").ok().and_then(|v| v.parse::<usize>().ok()).unwrap_or(1) {
            let _ = gpu.render_scene(&models, &subject, &view, &light, w, h, [43, 30, 38], 4, &post).unwrap();
        }
        let ours_frame = gpu.render_scene(&models, &subject, &view, &light, w, h, [43, 30, 38], 4, &post).unwrap();
        // AO_TIME: the picture's time with the field as set, then without
        // (fastest of 12, history already there).
        if std::env::var("AO_TIME").is_ok() {
            gpu.set_screen_gi_warmup(0);
            let mut time = |gpu: &mut Gpu| {
                (0..12)
                    .map(|_| {
                        let started = std::time::Instant::now();
                        let _ = gpu.render_scene(&models, &subject, &view, &light, w, h, [43, 30, 38], 4, &post).unwrap();
                        started.elapsed().as_secs_f64() * 1000.0
                    })
                    .fold(f64::MAX, f64::min)
            };
            let with = time(&mut gpu);
            let field = std::env::var("AO_FIELD").ok().and_then(|p| std::fs::read(p).ok()).and_then(|b| bake::ao_field::AoField::from_bytes(&b));
            gpu.set_ao_field(None, &[]);
            let _ = gpu.render_scene(&models, &subject, &view, &light, w, h, [43, 30, 38], 4, &post).unwrap();
            let without = time(&mut gpu);
            gpu.set_ao_field(field.as_ref(), &[]);
            eprintln!("{name}: picture {with:.2} ms with the field, {without:.2} ms without");
        }
        let started = std::time::Instant::now();
        let seen = reference(&soup, &bvh, &camera, w, h, rays, radius);
        let truth: Vec<f32> = seen.iter().map(|s| s.vis).collect();
        let character: Vec<bool> = seen.iter().map(|s| s.class == CHARACTER).collect();
        eprintln!("{name}: reference {rays} rays, R {radius} m, {:.1} s", started.elapsed().as_secs_f32());
        let ours: Vec<f32> = (0..(w * h) as usize).map(|i| ours_frame.rgb[3 * i] as f32 / 255.0).collect();
        // Errors where both see a surface.
        let mut sums = [[0.0f64; 3]; 3];
        for i in 0..ours.len() {
            if truth[i].is_nan() {
                continue;
            }
            let d = (ours[i] - truth[i]) as f64;
            for k in [0, if character[i] { 2 } else { 1 }] {
                sums[k][0] += d.abs();
                sums[k][1] += d;
                sums[k][2] += 1.0;
            }
        }
        let report = |k: usize| format!("MAE {:.3} bias {:+.3} ({} px)", sums[k][0] / sums[k][2].max(1.0), sums[k][1] / sums[k][2].max(1.0), sums[k][2] as u64);
        eprintln!("{name}: all {} | props {} | characters {}", report(0), report(1), report(2));
        // Where the error is: share of the total absolute error per kind of
        // pixel (outside: the reference sees > 9 m, through the windows;
        // edge: the reference changes by > 0.1 to a neighbour; flat: the
        // rest of the props; characters).
        let mut kinds = [(0.0f64, 0u64); 4];
        for y in 1..h as usize - 1 {
            for x in 1..w as usize - 1 {
                let i = y * w as usize + x;
                if truth[i].is_nan() {
                    continue;
                }
                let s = &seen[i];
                let d = (ours[i] - truth[i]).abs() as f64;
                let edge = [i - 1, i + 1, i - w as usize, i + w as usize].iter().any(|&j| !truth[j].is_nan() && (truth[j] - truth[i]).abs() > 0.1);
                let k = if s.class == CHARACTER {
                    3
                } else if s.p.distance(camera.eye) > 9.0 {
                    0
                } else if edge {
                    1
                } else {
                    2
                };
                kinds[k].0 += d;
                kinds[k].1 += 1;
            }
        }
        let total: f64 = kinds.iter().map(|k| k.0).sum::<f64>().max(1e-9);
        let part = |k: usize, label: &str| format!("{label} {:.0}% of the error (MAE {:.3}, {} px)", 100.0 * kinds[k].0 / total, kinds[k].0 / kinds[k].1.max(1) as f64, kinds[k].1);
        eprintln!("{name}: {} | {} | {} | {}", part(0, "outside"), part(1, "edges"), part(2, "flat"), part(3, "characters"));
        let reference_frame = grey(&truth, w, h);
        std::fs::write(out.join(format!("ao-ref-{name}.png")), yugodo::render::encode_png(&reference_frame).unwrap()).unwrap();
        std::fs::write(out.join(format!("ao-ours-{name}.png")), yugodo::render::encode_png(&ours_frame).unwrap()).unwrap();
        // Side by side: ours | reference | difference.
        let mut rgb = Vec::with_capacity((3 * w * h * 3) as usize);
        for y in 0..h as usize {
            let row = y * w as usize;
            for x in 0..w as usize {
                rgb.extend_from_slice(&ours_frame.rgb[3 * (row + x)..3 * (row + x) + 3]);
            }
            for x in 0..w as usize {
                rgb.extend_from_slice(&reference_frame.rgb[3 * (row + x)..3 * (row + x) + 3]);
            }
            for x in 0..w as usize {
                let i = row + x;
                if truth[i].is_nan() {
                    rgb.extend_from_slice(&[0, 0, 0]);
                    continue;
                }
                let d = ours[i] - truth[i];
                let m = (d.abs() * 2.0 * 255.0).min(255.0) as u8;
                rgb.extend_from_slice(&if d < 0.0 { [m, 0, 0] } else { [0, m / 3, m] });
            }
        }
        let cmp = Frame { width: w * 3, height: h, rgb, alpha: Vec::new(), transparent: false };
        std::fs::write(out.join(format!("ao-cmp-{name}.png")), yugodo::render::encode_png(&cmp).unwrap()).unwrap();
    }
}


/// The room's props (and characters) as a triangle soup, without the GPU.
fn room_soup(settings: &yugodo::settings::Settings, value: &serde_json::Value) -> Soup {
    let here = Path::new(env!("CARGO_MANIFEST_DIR"));
    let mut soup = Soup::default();
    let mut places = Vec::new();
    for c in value["characters"].as_array().unwrap() {
        let model = yugodo::model::load_file(&here.join("models").join(c["model"].as_str().unwrap())).unwrap();
        let p = &c["placement"];
        let f = |k: &str| p[k].as_f64().unwrap_or(0.0) as f32;
        let place = Mat4::from_translation(Vec3::new(f("x"), 0.0, f("z"))) * Mat4::from_rotation_y(f("yaw").to_radians());
        soup.add(&model, place, CHARACTER);
        places.push(place);
    }
    for (f, params) in &settings.active_features() {
        for prop in &f.props {
            for (group, bytes) in feature::prop_groups(prop) {
                let row = match prop.attach {
                    feature::Attach::Character { row } => places.get(row).copied(),
                    _ => None,
                };
                let m = feature::group_matrix(prop, &group, params, row, |_| None);
                soup.add(&feature::group_model(&bytes, &group).unwrap(), m, prop_class(prop, &group));
            }
        }
    }
    soup
}

/// The room's baked AO field (bake::ao_field, by world position) against a
/// reference traced through the same still props: how close the bake gets,
/// and what it costs. CPU only (no GPU, the window is not touched).
/// `AO_SETTINGS` as above; `AO_CELL` (m, default 0.02), `AO_BAKE_RAYS`
/// (default 256), `AO_BOUNDS` (`x0,y0,z0,x1,y1,z1`, default the room).
/// Writes `target/out/ao-bake-<view>.png`: baked | reference | difference.
#[test]
#[ignore]
fn baked_ao_against_reference() {
    let Ok(path) = std::env::var("AO_SETTINGS") else {
        eprintln!("SKIP: AO_SETTINGS not set");
        return;
    };
    let text = std::fs::read_to_string(path).unwrap();
    let settings: yugodo::settings::Settings = serde_json::from_str(&text).unwrap();
    let value: serde_json::Value = serde_json::from_str(&text).unwrap();
    let env = |k: &str, d: f32| std::env::var(k).ok().and_then(|v| v.parse().ok()).unwrap_or(d);
    let all = room_soup(&settings, &value);
    let still = all.only(&[STILL]);
    eprintln!("{} triangles, {} still", all.cut.len(), still.cut.len());
    let radius = env("AO_RADIUS", 0.6);
    let bounds: Vec<f32> = std::env::var("AO_BOUNDS").unwrap_or_else(|_| "-5.6,-0.1,-2.0,5.6,3.3,5.2".into()).split(',').filter_map(|v| v.trim().parse().ok()).collect();
    let bounds = (Vec3::new(bounds[0], bounds[1], bounds[2]), Vec3::new(bounds[3], bounds[4], bounds[5]));
    let ao = bake::ao_field::AoSettings { cell: env("AO_CELL", 0.02), radius, rays: env("AO_BAKE_RAYS", 256.0) as u32, threads: 0 };
    let started = std::time::Instant::now();
    let occ = bake::ao_field::Occluders { positions: &still.pos, normals: &still.nrm, two_sided: &still.two_sided, see_through: |t, u, v| still.see_through(t, u, v) };
    let cached = std::env::var("AO_FIELD").ok().and_then(|p| std::fs::read(p).ok()).and_then(|b| bake::ao_field::AoField::from_bytes(&b));
    let field = cached.unwrap_or_else(|| {
        let f = bake::ao_field::AoField::build(&occ, bounds, ao);
        // AO_FIELD_SAVE: keep it as the AO_FIELD cache.
        if let (Ok(p), Ok(_)) = (std::env::var("AO_FIELD"), std::env::var("AO_FIELD_SAVE")) {
            let _ = std::fs::write(p, f.to_bytes());
        }
        f
    });
    let bake_s = started.elapsed().as_secs_f32();
    eprintln!(
        "bake: cell {} m, {} rays, {:.1} s, {} bricks, {:.1} MB",
        ao.cell,
        ao.rays,
        bake_s,
        field.bricks(),
        (field.values.len() * 12 + field.index.len() * 4) as f32 / 1e6
    );
    // What moves without changing shape (the swivel chair): its own field,
    // traced against its own triangles only, so it is right wherever it is
    // carried (here at its current place; in the window it moves with it).
    let movers = all.only(&[MOVES]);
    let mover_field = (!movers.cut.is_empty()).then(|| {
        let (mut lo, mut hi) = (Vec3::splat(f32::MAX), Vec3::splat(f32::MIN));
        for p in &movers.pos {
            lo = lo.min(Vec3::from_array(*p));
            hi = hi.max(Vec3::from_array(*p));
        }
        let started = std::time::Instant::now();
        let occ = bake::ao_field::Occluders { positions: &movers.pos, normals: &movers.nrm, two_sided: &movers.two_sided, see_through: |t, u, v| movers.see_through(t, u, v) };
        let f = bake::ao_field::AoField::build(&occ, (lo - Vec3::splat(radius), hi + Vec3::splat(radius)), ao);
        eprintln!("movers: {} triangles, own bake {:.1} s, {} bricks", movers.cut.len(), started.elapsed().as_secs_f32(), f.bricks());
        (f, lo - Vec3::splat(0.3), hi + Vec3::splat(0.3))
    });
    // Characters: each vertex's AO from the character's own triangles
    // (what a load-time bake per vertex would store).
    let chars = all.only(&[CHARACTER]);
    let character_ao = (!chars.cut.is_empty()).then(|| {
        let started = std::time::Instant::now();
        let bvh_c = Bvh::build(&chars.pos);
        let mut map = vec![usize::MAX; all.cut.len()];
        let mut k = 0;
        for (t, c) in all.class.iter().enumerate() {
            if *c == CHARACTER {
                map[t] = k;
                k += 1;
            }
        }
        let rays = env("AO_VERTEX_RAYS", 64.0) as u32;
        let corners: Vec<f32> = (0..chars.pos.len())
            .map(|i| {
                let t = i / 3;
                let [a, b, c] = [0, 1, 2].map(|k| Vec3::from_array(chars.pos[3 * t + k]));
                let ng = (b - a).cross(c - a).normalize_or_zero();
                let mut n = chars.nrm[i];
                if n == Vec3::ZERO {
                    n = ng;
                }
                let p = Vec3::from_array(chars.pos[i]);
                // Rays around the vertex normal, from just off the vertex.
                let origin = p + n * 2e-3;
                let up = if n.y.abs() < 0.9 { Vec3::Y } else { Vec3::X };
                let tx = up.cross(n).normalize();
                let ty = n.cross(tx);
                let mut occ = 0.0;
                for r in 0..rays {
                    let u1 = (r as f32 + 0.5) / rays as f32;
                    let phi = r as f32 * 2.399_963;
                    let radial = u1.sqrt();
                    let d = (tx * (radial * phi.cos()) + ty * (radial * phi.sin()) + n * (1.0 - u1).sqrt()).normalize();
                    if let Some((th, ..)) = chars.trace(&bvh_c, origin, d, radius) {
                        occ += ((radius - th) / (0.615 * radius)).clamp(0.0, 1.0);
                    }
                }
                1.0 - occ / rays as f32
            })
            .collect();
        eprintln!("characters: {} corners, vertex AO {:.1} s", corners.len(), started.elapsed().as_secs_f32());
        (map, corners)
    });
    let bvh_all = Bvh::build(&all.pos);
    let both = all.only(&[STILL, MOVES]);
    let bvh_both = Bvh::build(&both.pos);
    let bvh = Bvh::build(&still.pos);
    let (w, h): (u32, u32) = (960, 600);
    let views = std::env::var("AO_VIEWS").unwrap_or_else(|_| "close:-1.8,1.42,4.48,0.58,0.89,0.02,30;floor:-2.6,0.9,3.8,0.6,0.35,0.2,40;side:3.6,1.5,3.9,0.3,0.8,0.3,38".into());
    let room = Subject { min: Vec3::new(-5.0, 0.0, -1.4), max: Vec3::new(5.0, 3.0, 4.6), head: None, eyes: None };
    let out = Path::new(env!("CARGO_MANIFEST_DIR")).join("target/out");
    std::fs::create_dir_all(&out).unwrap();
    for spec in views.split(';') {
        let Some((name, nums)) = spec.split_once(':') else { continue };
        let n: Vec<f32> = nums.split(',').filter_map(|v| v.trim().parse().ok()).collect();
        let fixed = yugodo::camera::Fixed::new(Vec3::new(n[0], n[1], n[2]), Vec3::new(n[3], n[4], n[5]), n[6]).unwrap();
        let camera = yugodo::camera::camera(&room, &View { preset: Preset::Fixed(fixed), ..View::default() }, w, h).unwrap();
        let seen = reference(&still, &bvh, &camera, w, h, 256, radius);
        let truth: Vec<f32> = seen.iter().map(|s| s.vis).collect();
        let baked: Vec<f32> = seen.iter().map(|s| if s.vis.is_nan() { f32::NAN } else { field.lookup(s.p, s.n).unwrap_or(f32::NAN) }).collect();
        // AO_PROBE_WORST=x0,y0,x1,y1: the pixel there where the bake is
        // darkest against the reference, explained.
        if let Ok(r) = std::env::var("AO_PROBE_WORST") {
            let r: Vec<u32> = r.split(',').filter_map(|s| s.trim().parse().ok()).collect();
            let mut worst = (0.0f32, 0usize);
            for y in r[1]..r[3].min(h) {
                for x in r[0]..r[2].min(w) {
                    let i = (y * w + x) as usize;
                    let d = truth[i] - baked[i];
                    if d > worst.0 {
                        worst = (d, i);
                    }
                }
            }
            let s = seen[worst.1];
            let tri = s.tri;
            let [a, b, c] = [0, 1, 2].map(|k| Vec3::from_array(still.pos[3 * tri + k]));
            eprintln!(
                "{name} worst px {},{}: p {:.3} n {:.2} (triangle normal {:.2}, two-sided {}) truth {:.2} baked {:?}\n{}",
                worst.1 as u32 % w,
                worst.1 as u32 / w,
                s.p,
                s.n,
                (b - a).cross(c - a).normalize(),
                still.two_sided[tri],
                s.vis,
                field.lookup(s.p, s.n),
                field.explain(s.p, s.n)
            );
        }
        // AO_PROBE=x,y[;x,y...]: what the lookup sees at those pixels.
        if let Ok(list) = std::env::var("AO_PROBE") {
            for xy in list.split(';') {
                let v: Vec<u32> = xy.split(',').filter_map(|s| s.trim().parse().ok()).collect();
                if v.len() == 2 && v[0] < w && v[1] < h {
                    let s = seen[(v[1] * w + v[0]) as usize];
                    eprintln!("{name} px {xy}: p {:.3} n {:.2} truth {:.2} baked {:?}\n{}", s.p, s.n, s.vis, field.lookup(s.p, s.n), field.explain(s.p, s.n));
                }
            }
        }
        let (mut sum, mut bias, mut count, mut missing) = (0.0f64, 0.0f64, 0u64, 0u64);
        for i in 0..truth.len() {
            if truth[i].is_nan() {
                continue;
            }
            if baked[i].is_nan() {
                missing += 1;
                continue;
            }
            let d = (baked[i] - truth[i]) as f64;
            sum += d.abs();
            bias += d;
            count += 1;
        }
        eprintln!("{name}: baked MAE {:.3} bias {:+.3} ({count} px, {missing} without a value)", sum / count.max(1) as f64, bias / count.max(1) as f64);
        let a = grey(&baked, w, h);
        let b = grey(&truth, w, h);
        let mut rgb = Vec::with_capacity((9 * w * h) as usize);
        for y in 0..h as usize {
            let row = y * w as usize;
            rgb.extend_from_slice(&a.rgb[3 * row..3 * (row + w as usize)]);
            rgb.extend_from_slice(&b.rgb[3 * row..3 * (row + w as usize)]);
            for x in 0..w as usize {
                let i = row + x;
                if truth[i].is_nan() || baked[i].is_nan() {
                    rgb.extend_from_slice(&if truth[i].is_nan() { [0, 0, 0] } else { [255, 255, 0] });
                    continue;
                }
                let d = baked[i] - truth[i];
                let m = (d.abs() * 2.0 * 255.0).min(255.0) as u8;
                rgb.extend_from_slice(&if d < 0.0 { [m, 0, 0] } else { [0, m / 3, m] });
            }
        }
        let cmp = Frame { width: w * 3, height: h, rgb, alpha: Vec::new(), transparent: false };
        std::fs::write(out.join(format!("ao-bake-{name}.png")), yugodo::render::encode_png(&cmp).unwrap()).unwrap();
        // Characters: AO per vertex from their own triangles (rest pose),
        // interpolated, against the reference (which has the room too).
        if let Some(corner_ao) = &character_ao {
            let corner_ao = (&corner_ao.0, &corner_ao.1);
            let seen = reference(&all, &bvh_all, &camera, w, h, 256, radius);
            let (mut before, mut after, mut n) = (0.0f64, 0.0f64, 0u64);
            for s in seen.iter().filter(|s| !s.vis.is_nan() && s.class == CHARACTER) {
                // The triangle under the pixel: its corners' AO at the hit.
                let (map, corners) = corner_ao;
                let c = map[s.tri];
                if c != usize::MAX {
                    let v = corners[3 * c] * (1.0 - s.u - s.v) + corners[3 * c + 1] * s.u + corners[3 * c + 2] * s.v;
                    after += (v - s.vis).abs() as f64;
                    before += (1.0 - s.vis).abs() as f64;
                    n += 1;
                }
            }
            eprintln!("{name}: characters, no AO {:.3} -> vertex AO {:.3} ({n} px)", before / n.max(1) as f64, after / n.max(1) as f64);
        }
        // The room's bake times the movers' own bake, against a reference
        // with both; near the movers apart.
        if let Some((mf, lo, hi)) = &mover_field {
            let seen = reference(&both, &bvh_both, &camera, w, h, 256, radius);
            let (mut all_e, mut all_n, mut near_e, mut near_n) = (0.0f64, 0u64, 0.0f64, 0u64);
            for s in &seen {
                if s.vis.is_nan() {
                    continue;
                }
                let a = field.lookup(s.p, s.n);
                let b = mf.lookup(s.p, s.n);
                if a.is_none() && b.is_none() {
                    continue;
                }
                let d = (a.unwrap_or(1.0) * b.unwrap_or(1.0) - s.vis).abs() as f64;
                all_e += d;
                all_n += 1;
                if s.p.cmpge(*lo).all() && s.p.cmple(*hi).all() {
                    near_e += d;
                    near_n += 1;
                }
            }
            eprintln!("{name}: room x movers MAE {:.3} | near the movers {:.3} ({near_n} px)", all_e / all_n.max(1) as f64, near_e / near_n.max(1) as f64);
        }
    }
}