//! Repeatable GPU benchmark of the live room, scored per pass, so every
//! change can be measured before and after with one command:
//!
//! ```text
//! cargo test --release --test bench -- --ignored --nocapture
//! ```
//!
//! The room comes from a `GET /api/window/settings` dump (`BENCH_SETTINGS`,
//! default `%TEMP%\lead\settings-1945.json`): its feature props (PBR, as the
//! window draws them), lamps and halos, characters (rest pose), the sun, the
//! quality card; plus the city crowd (`BENCH_CROWD`, default 350 people of
//! the 8 bundled VRoid models, spring bones on) and the street traffic
//! (`BENCH_TRAFFIC`, default 1). Each frame goes through
//! `Gpu::bench_frame`: the window's own path (culling, crowd runs, shadows,
//! reflection probe, post-processing) on the window's backend (DX12 on
//! Windows), 1920×1080 (`BENCH_SIZE=WxH`), fixed camera (`BENCH_VIEW=yaw,
//! pitch,distance`), animation at a fixed 60 Hz clock.
//!
//! Per setup: `BENCH_FRAMES` (40) timed frames in `BENCH_ROUNDS` (3) rounds
//! over all setups (so a change in the GPU's load hits them alike), each
//! after `BENCH_WARM` (12) untimed ones;
//! median and p95 of every pass and of the scene pass's split (PBR props,
//! MToon, instanced, blended). Setups: renderer forward / deferred × GI
//! real time / baked × render scale 1.0 / 0.75 / 0.67 (deferred only; the
//! forward renderer has no render scale), then the dump's own settings with
//! one thing off at a time. `BENCH_ONLY=text` runs the setups whose name
//! contains it. Writes `target/bench/<time>/results.csv` (one row per setup
//! and pass) and `summary.md`, and prints the summary.

use std::collections::BTreeMap;
use std::fmt::Write as _;
use std::path::{Path, PathBuf};
use std::time::{Instant, SystemTime, UNIX_EPOCH};

use glam::{Mat4, Vec3};
use yugodo::camera::{Preset, Subject, View};
use yugodo::feature;
use yugodo::gi_bake::{GiGroup, GiInputs};
use yugodo::light::Lighting;
use yugodo::render::crowd::{Crowd, Share};
use yugodo::render::traffic::Traffic;
use yugodo::render::{Gpu, GpuModel};

const CROWD_MODELS: [&str; 8] = [
    "vroid-hairsample-female/HairSample_Female.vrm",
    "vroid-hairsample-male/HairSample_Male.vrm",
    "shapell-vrm1/shapell.vrm",
    "vroid-fumiriya/Sakurada_Fumiriya.vrm",
    "vroid-sample-shibu/AvatarSample_D.vrm",
    "vroid-sample-vivi/AvatarSample_E.vrm",
    "vroid-sample-vita/AvatarSample_F.vrm",
    "vroid-sample-victoria/AvatarSample_G.vrm",
];

fn env<T: std::str::FromStr>(name: &str, default: T) -> T {
    std::env::var(name).ok().and_then(|v| v.parse().ok()).unwrap_or(default)
}

/// `YYYYMMDD-HHMMSS` (UTC) for the output folder.
fn stamp() -> String {
    let secs = SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |d| d.as_secs()) as i64;
    let (days, rest) = (secs.div_euclid(86_400), secs.rem_euclid(86_400));
    // Civil date from days since 1970-01-01 (Howard Hinnant's algorithm).
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let y = yoe + era * 400 + i64::from(m <= 2);
    format!("{y:04}{m:02}{d:02}-{:02}{:02}{:02}", rest / 3600, rest / 60 % 60, rest % 60)
}

fn percentile(sorted: &[f64], p: f64) -> f64 {
    if sorted.is_empty() {
        return f64::NAN;
    }
    let i = ((sorted.len() - 1) as f64 * p).round() as usize;
    sorted[i.min(sorted.len() - 1)]
}

/// One setup to time: its name, picture settings and what is in the scene.
struct Setup {
    name: String,
    post: fx::Settings,
    crowd: bool,
    traffic: bool,
}

/// The shared GPU lock (`%TEMP%\lead\gpu-lock.md`): one heavy GPU job at a
/// time on this machine, so the user's window keeps its frame rate. Taken
/// before the GPU is opened (waiting for it, removing a lock left more than
/// 12 minutes untouched), kept fresh while the bench runs ([`GpuLock::touch`]),
/// released when dropped (also when the bench panics). `BENCH_NO_LOCK=1`
/// skips it.
struct GpuLock {
    dir: PathBuf,
}

impl GpuLock {
    fn take() -> Option<GpuLock> {
        if std::env::var_os("BENCH_NO_LOCK").is_some_and(|v| v == "1") {
            return None;
        }
        let lead = std::env::temp_dir().join("lead");
        let _ = std::fs::create_dir_all(&lead);
        let dir = lead.join("gpu.lock");
        let mut said = false;
        loop {
            if std::fs::create_dir(&dir).is_ok() {
                let _ = std::fs::write(lead.join("gpu.owner"), format!("PerfSession bench {}\n", stamp()));
                eprintln!("GPU lock taken ({})", dir.display());
                return Some(GpuLock { dir });
            }
            let stale = std::fs::metadata(&dir)
                .and_then(|m| m.modified())
                .ok()
                .and_then(|t| t.elapsed().ok())
                .is_some_and(|age| age.as_secs() > 12 * 60);
            if stale {
                let _ = std::fs::remove_dir_all(&dir);
                continue;
            }
            if !said {
                let owner = std::fs::read_to_string(lead.join("gpu.owner")).unwrap_or_default();
                eprintln!("waiting for the GPU lock (held by {})", owner.trim());
                said = true;
            }
            std::thread::sleep(std::time::Duration::from_secs(20));
        }
    }

    /// Mark the lock as in use (its folder's time), so it is not taken as stale.
    fn touch(&self) {
        let file = self.dir.join("alive");
        let _ = std::fs::write(&file, b"");
        let _ = std::fs::remove_file(&file);
    }
}

impl Drop for GpuLock {
    fn drop(&mut self) {
        // Only our own lock (another job may have taken over a lock it
        // thought stale).
        let owner = self.dir.parent().map(|d| d.join("gpu.owner")).and_then(|f| std::fs::read_to_string(f).ok()).unwrap_or_default();
        if owner.starts_with("PerfSession bench") {
            let _ = std::fs::remove_dir_all(&self.dir);
            eprintln!("GPU lock released");
        } else {
            eprintln!("GPU lock now held by {}: left alone", owner.trim());
        }
    }
}

#[test]
#[ignore]
fn bench_live_room() {
    let default_settings = std::env::temp_dir().join("lead").join("settings-1945.json");
    let path = std::env::var("BENCH_SETTINGS").map(PathBuf::from).unwrap_or(default_settings);
    let Ok(text) = std::fs::read_to_string(&path) else {
        eprintln!("SKIP: no settings dump at {} (set BENCH_SETTINGS)", path.display());
        return;
    };
    let settings: yugodo::settings::Settings = serde_json::from_str(&text).expect("settings dump");
    let value: serde_json::Value = serde_json::from_str(&text).unwrap();
    // The window's backend: DX12 (with DXC) on Windows. Left to wgpu, a test
    // picks Vulkan; `WGPU_BACKEND` set by the caller wins.
    if cfg!(windows) && std::env::var_os("WGPU_BACKEND").is_none() {
        // SAFETY: set before any other thread of this test starts.
        unsafe { std::env::set_var("WGPU_BACKEND", "dx12") };
    }
    // One GPU job at a time on this machine (released when this returns).
    let lock = GpuLock::take();
    let mut gpu = match Gpu::new() {
        Ok(gpu) => gpu,
        Err(e) => {
            eprintln!("SKIP: no GPU ({e})");
            return;
        }
    };
    if !gpu.has_gpu_timer() {
        eprintln!("SKIP: this GPU cannot time passes");
        return;
    }
    let here = Path::new(env!("CARGO_MANIFEST_DIR"));
    let setup_started = Instant::now();

    // Characters, at their places, with their shaders.
    // The dump's picture settings; `BENCH_BASE=key=value,...` on top (e.g.
    // `renderer=1,gi_mode=1` to score the toggles on the deferred renderer).
    let mut base = settings.post();
    for kv in std::env::var("BENCH_BASE").unwrap_or_default().split(',').filter(|s| !s.is_empty()) {
        if let Some((k, v)) = kv.split_once('=') {
            base.set(k.trim(), v.trim().parse().unwrap_or(0.0));
        }
    }
    let base = base;
    let mut characters = Vec::new();
    let mut places = Vec::new();
    for (row, c) in value["characters"].as_array().into_iter().flatten().enumerate() {
        let Some(name) = c["model"].as_str() else { continue };
        let Ok(model) = yugodo::model::load_file(&here.join("models").join(name)) else {
            eprintln!("character {name}: not found, left out");
            continue;
        };
        let gm = gpu.upload(&model).unwrap();
        let p = &c["placement"];
        let f = |k: &str| p[k].as_f64().unwrap_or(0.0) as f32;
        let place = Mat4::from_translation(Vec3::new(f("x"), 0.0, f("z"))) * Mat4::from_rotation_y(f("yaw").to_radians());
        gpu.place_at(&gm, place);
        let probe = gpu.probe_light(&gm);
        gpu.set_character(&gm, row, base.character(row), probe);
        places.push(place);
        characters.push(gm);
    }

    // Feature props as the window draws them, their lamps and halos, and
    // the groups that stand still (for the baked GI).
    let active = settings.active_features();
    let mut props = Vec::new();
    let mut lamps = Vec::new();
    let mut halos = Vec::new();
    let mut baked_groups = Vec::new();
    for (f, params) in &active {
        for prop in &f.props {
            for (group, bytes) in feature::prop_groups(prop) {
                let row = match prop.attach {
                    feature::Attach::Character { row } => places.get(row).copied(),
                    _ => None,
                };
                let m = feature::group_matrix(prop, &group, params, row, |_| None);
                lamps.extend(feature::group_lamp_list(prop, &group, params, m));
                halos.extend(feature::group_halos(prop, &group, m));
                let mut source = feature::group_model(&bytes, &group).unwrap();
                yugodo::merge::merge_static_draws(&mut source);
                let gm = gpu.upload_scene(&source).unwrap();
                gm.set_shadowless(feature::shadowless_draws(&source));
                if feature::group_pbr(prop, &group) {
                    gpu.shade_prop_pbr(&gm);
                }
                gpu.place_at(&gm, m);
                props.push(gm);
                let moves = matches!(prop.attach, feature::Attach::Bone { .. }) || prop.follow.iter().any(|x| x.group == group);
                if !moves {
                    baked_groups.push((format!("{}/{}/{group}", f.id, prop.id), prop, group, m));
                }
            }
        }
    }
    gpu.set_lamps(lamps.clone());
    gpu.set_halos(halos);
    let light = value["light"]["direction"]
        .as_array()
        .and_then(|d| Lighting::from_direction([0, 1, 2].map(|i| d[i].as_f64().unwrap_or(0.0) as f32)))
        .unwrap_or_default();

    // The baked GI volume (as the window bakes it), for the baked setups.
    let inputs = GiInputs {
        groups: baked_groups.iter().map(|(n, p, g, m)| GiGroup { name: n.clone(), built_from: "", prop: p, group: g, matrix: *m }).collect(),
        lamps: lamps.clone(),
        sun_towards: light.direction(),
        sun_color: Vec3::ONE,
        ambient: 0.3,
    };
    let bake_started = Instant::now();
    match yugodo::gi_bake::start(&inputs, std::env::temp_dir().join("yugodo-bench-gi"), yugodo::gi_bake::QUALITIES.len() - 1).0.wait() {
        Ok(volume) => {
            gpu.set_gi_volume(Some(&volume.grids));
            eprintln!("GI bake {:.1} s", bake_started.elapsed().as_secs_f64());
        }
        Err(e) => eprintln!("GI bake failed ({e}): the baked setups fall back to real time"),
    }

    // Crowd and traffic, as `POST /api/window/crowd?...&layout=city` and
    // `/traffic?on=1&density=1` make them.
    let crowd_count: u32 = env("BENCH_CROWD", 350);
    let loaded: Vec<(yugodo::model::Model, String)> = if crowd_count > 0 {
        CROWD_MODELS
            .iter()
            .filter_map(|n| yugodo::model::load_file(&here.join("models").join(n)).ok().map(|m| (m, n.to_string())))
            .collect()
    } else {
        Vec::new()
    };
    let mut crowd = (!loaded.is_empty()).then(|| {
        let models: Vec<(&yugodo::model::Model, String, Share)> = loaded.iter().map(|(m, n)| (m, n.clone(), Share::Weight(1.0))).collect();
        let threads = std::thread::available_parallelism().map_or(4, |n| n.get().saturating_sub(1).max(1));
        let depth = (crowd_count as f32 * 0.8 / 2.0).sqrt();
        Crowd::mixed(&mut gpu, &models, crowd_count, threads, true, true, (1.5, depth * 2.0, depth)).expect("crowd")
    });
    let rider = loaded.first().map(|(m, _)| (m, "HairSample_Female".to_string()));
    let mut traffic = (env("BENCH_TRAFFIC", 1) != 0).then(|| Traffic::new(&mut gpu, 1.0, true, rider).expect("traffic"));

    // Fixed camera on the room (x -5..5, z -1.4..4.6, ceiling 3).
    let subject = Subject { min: Vec3::new(-5.0, 0.0, -1.4), max: Vec3::new(5.0, 3.0, 4.6), head: None, eyes: None };
    let view_numbers: Vec<f32> =
        std::env::var("BENCH_VIEW").unwrap_or_else(|_| "352,14,0.75".into()).split(',').filter_map(|v| v.trim().parse().ok()).collect();
    let view = View {
        preset: Preset::Body,
        yaw_degrees: view_numbers.first().copied().unwrap_or(352.0),
        pitch_degrees: view_numbers.get(1).copied().unwrap_or(14.0),
        distance: view_numbers.get(2).copied().unwrap_or(0.75),
        pan: Vec3::ZERO,
    };
    let size: Vec<u32> = std::env::var("BENCH_SIZE").unwrap_or_else(|_| "1920x1080".into()).split('x').filter_map(|v| v.parse().ok()).collect();
    let (w, h) = (size.first().copied().unwrap_or(1920), size.get(1).copied().unwrap_or(1080));
    let camera = yugodo::camera::camera(&subject, &view, w, h).unwrap();
    let background = settings.display.background;
    let samples = settings.display.samples();
    eprintln!(
        "bench: {} props groups, {} characters, crowd {}, traffic {}, {w}x{h}, MSAA {samples}, setup {:.1} s",
        props.len(),
        characters.len(),
        crowd.as_ref().map_or(0, |_| crowd_count),
        traffic.is_some(),
        setup_started.elapsed().as_secs_f64()
    );

    // The setups.
    let mut setups: Vec<Setup> = Vec::new();
    for deferred in [false, true] {
        for (gi_name, gi) in [("gi realtime", fx::settings::GiMode::Realtime), ("gi baked", fx::settings::GiMode::Baked)] {
            let scales: &[f32] = if deferred { &[1.0, 0.75, 0.67] } else { &[1.0] };
            for &scale in scales {
                let mut post = base.clone();
                post.deferred = deferred;
                post.gi_mode = gi;
                post.set("render_scale", f64::from(scale));
                let renderer = if deferred { "deferred" } else { "forward" };
                setups.push(Setup { name: format!("{renderer} / {gi_name} / scale {scale:.2}"), post, crowd: true, traffic: true });
            }
        }
    }
    setups.push(Setup { name: "dump as is".into(), post: base.clone(), crowd: true, traffic: true });
    for key in ["rt_shadows", "rt_reflections", "ssr", "ssao", "gi", "reflections", "lamp_shadows", "lamp_effects", "city_shadows"] {
        let mut post = base.clone();
        post.set(key, 0.0);
        setups.push(Setup { name: format!("dump, no {key}"), post, crowd: true, traffic: true });
    }
    setups.push(Setup { name: "dump, no crowd".into(), post: base.clone(), crowd: false, traffic: true });
    setups.push(Setup { name: "dump, no traffic".into(), post: base.clone(), crowd: true, traffic: false });
    if let Ok(only) = std::env::var("BENCH_ONLY") {
        setups.retain(|s| s.name.contains(&only));
    }

    let warm: usize = env("BENCH_WARM", 12);
    let frames: usize = env("BENCH_FRAMES", 40);
    let out = here.join("target").join("bench").join(stamp());
    std::fs::create_dir_all(&out).unwrap();
    let rounds: usize = env("BENCH_ROUNDS", 3).max(1);
    let per_round = frames.div_ceil(rounds);
    let mut clock = 0.0f32;
    // `BENCH_TRACE=<file>`: every timed frame as one JSON line (setup, round,
    // time since the first frame, each pass's ms), for tests/bench/bench.py.
    let trace_path = std::env::var("BENCH_TRACE").ok();
    let mut trace_text = String::new();
    let trace_started = Instant::now();
    #[cfg(feature = "benchmark")]
    yugodo::perf::trace::watch_sites();
    // Per setup: samples per pass, and the passes in first-seen order.
    let mut gathered: Vec<(BTreeMap<String, Vec<f64>>, Vec<String>)> = setups.iter().map(|_| (BTreeMap::new(), Vec::new())).collect();
    // Rounds of every setup in turn, so a change in the GPU's load (other
    // programs, clocks) falls on all setups alike.
    for round in 0..rounds {
        for (index, setup) in setups.iter().enumerate() {
            if let Some(lock) = &lock {
                lock.touch();
            }
            let (samples_by_pass, order) = &mut gathered[index];
            for frame in 0..warm + per_round {
                clock += 1.0 / 60.0;
                let mut models: Vec<&GpuModel> = characters.iter().chain(props.iter()).collect();
                if setup.crowd
                    && let Some(crowd) = crowd.as_mut()
                {
                    crowd.set_view(Some((camera.eye, camera.view_proj)));
                    crowd.update(&gpu, clock);
                }
                if setup.traffic
                    && let Some(traffic) = traffic.as_mut()
                {
                    traffic.update(&gpu, f64::from(clock));
                }
                if setup.crowd
                    && let Some(crowd) = crowd.as_ref()
                {
                    models.extend(crowd.models());
                }
                if setup.traffic
                    && let Some(traffic) = traffic.as_ref()
                {
                    models.extend(traffic.models());
                }
                let frame_site = (file!(), line!() + 2);
                let started = Instant::now();
                let passes = gpu.bench_frame(&models, &subject, &view, &light, w, h, background, samples, &setup.post).expect("frame");
                let wall = started.elapsed().as_secs_f64() * 1000.0;
                if frame < warm {
                    continue;
                }
                // Passes of the same name in one frame are added together.
                let mut this: Vec<(String, f64)> = Vec::new();
                let mut gpu_total = 0.0;
                for (name, ms) in passes {
                    let Some(ms) = ms else { continue };
                    if !name.starts_with("frame span") && !name.starts_with("seg: ") {
                        gpu_total += ms;
                    }
                    match this.iter_mut().find(|(n, _)| *n == name) {
                        Some((_, v)) => *v += ms,
                        None => this.push((name, ms)),
                    }
                }
                this.push(("GPU total (passes)".into(), gpu_total));
                this.push(("CPU+wait per frame".into(), wall));
                for (name, ms) in yugodo::perf::cpu_parts() {
                    if let Some(label) = name.strip_prefix("gpu| ") {
                        this.push((format!("scene: {label}"), ms));
                    } else if let Some(label) = name.strip_prefix("bench: ") {
                        // CPU of `Gpu::bench_frame` (smoothed over ~10 frames).
                        this.push((format!("CPU {label}"), ms));
                    }
                }
                if trace_path.is_some() {
                    if trace_text.is_empty() {
                        let _ = writeln!(trace_text, "{{\"site\":\"gpu:(frame)\",\"at\":{:?}}}", format!("{}:{}", frame_site.0, frame_site.1));
                    }
                    let t_ms = trace_started.elapsed().as_secs_f64() * 1000.0;
                    let _ = write!(trace_text, "{{\"setup\":{:?},\"round\":{round},\"t_ms\":{t_ms:.3},\"passes\":{{", setup.name);
                    for (i, (name, ms)) in this.iter().enumerate() {
                        let _ = write!(trace_text, "{}{name:?}:{ms:.4}", if i > 0 { "," } else { "" });
                    }
                    trace_text.push_str("},\"parts\":{");
                    for (i, (name, ms)) in yugodo::perf::cpu_parts().iter().enumerate() {
                        let _ = write!(trace_text, "{}{name:?}:{ms:.4}", if i > 0 { "," } else { "" });
                    }
                    trace_text.push_str("}}\n");
                }
                for (name, ms) in this {
                    if !order.contains(&name) {
                        order.push(name.clone());
                    }
                    samples_by_pass.entry(name).or_default().push(ms);
                }
            }
        }
        eprintln!("round {} of {rounds} done", round + 1);
    }
    let mut csv = String::from("setup,pass,median_ms,p95_ms,frames
");
    let mut results: Vec<(String, Vec<(String, f64, f64)>)> = Vec::new();
    for (setup, (mut samples_by_pass, order)) in setups.iter().zip(gathered) {
        let mut rows = Vec::new();
        for name in &order {
            let mut v = samples_by_pass.remove(name).unwrap_or_default();
            v.sort_by(f64::total_cmp);
            let (median, p95) = (percentile(&v, 0.5), percentile(&v, 0.95));
            let _ = writeln!(csv, "\"{}\",\"{}\",{median:.3},{p95:.3},{}", setup.name, name, v.len());
            rows.push((name.clone(), median, p95));
        }
        let total = rows.iter().find(|r| r.0 == "GPU total (passes)").map_or(f64::NAN, |r| r.1);
        eprintln!("{:40} GPU {total:7.2} ms", setup.name);
        results.push((setup.name.clone(), rows));
    }

    // A picture per renderer setup (`BENCH_PNG=0` skips), to check that a
    // faster setup still draws the same room: the window's path after a few
    // frames of history, read back from the offscreen targets.
    if env("BENCH_PNG", 1) != 0 {
        let mut models: Vec<&GpuModel> = characters.iter().chain(props.iter()).collect();
        if let Some(crowd) = crowd.as_ref() {
            models.extend(crowd.models());
        }
        if let Some(traffic) = traffic.as_ref() {
            models.extend(traffic.models());
        }
        for setup in setups.iter().filter(|s| s.name.contains(" / ") || s.name == "dump as is") {
            for _ in 0..8 {
                let _ = gpu.render_scene(&models, &subject, &view, &light, w, h, background, samples, &setup.post);
            }
            match gpu.render_scene(&models, &subject, &view, &light, w, h, background, samples, &setup.post) {
                Ok(frame) => {
                    let file = setup.name.replace(" / ", "_").replace([' ', ','], "-") + ".png";
                    std::fs::write(out.join(file), yugodo::render::encode_png(&frame).unwrap()).unwrap();
                }
                Err(e) => eprintln!("{}: no picture ({e})", setup.name),
            }
        }
    }

    // Summary: GPU total, scene pass, its split and the biggest other
    // passes per setup, and each toggle's saving against "dump as is".
    let get = |rows: &[(String, f64, f64)], name: &str| rows.iter().find(|r| r.0 == name).map(|r| (r.1, r.2));
    let mut md = String::new();
    let _ = writeln!(
        md,
        "# Bench {}\n\nSettings `{}`, {w}×{h}, MSAA {samples}, crowd {}, traffic {}; {rounds} rounds of {warm} warm + {per_round} timed frames per setup; GPU ms (median / p95).\n",
        out.file_name().unwrap().to_string_lossy(),
        path.display(),
        crowd.as_ref().map_or(0, |_| crowd_count),
        traffic.is_some()
    );
    md.push_str("| setup | GPU total | p95 | scene | PBR props | instanced | blended | MToon | biggest other passes |\n|---|---|---|---|---|---|---|---|---|\n");
    let baseline = results.iter().find(|r| r.0 == "dump as is").and_then(|r| get(&r.1, "GPU total (passes)")).map(|v| v.0);
    for (name, rows) in &results {
        let total = get(rows, "GPU total (passes)").unwrap_or((f64::NAN, f64::NAN));
        let f = |n: &str| get(rows, n).map_or("–".to_string(), |v| format!("{:.2}", v.0));
        let mut others: Vec<&(String, f64, f64)> = rows
            .iter()
            .filter(|r| !r.0.starts_with("scene") && !r.0.starts_with("frame span") && !r.0.starts_with("GPU total") && !r.0.starts_with("CPU"))
            .collect();
        others.sort_by(|a, b| b.1.total_cmp(&a.1));
        let others: Vec<String> = others.iter().take(4).map(|r| format!("{} {:.2}", r.0, r.1)).collect();
        let delta = match (baseline, name.starts_with("dump, no")) {
            (Some(b), true) => format!(" (saves {:.2})", b - total.0),
            _ => String::new(),
        };
        let _ = writeln!(
            md,
            "| {name}{delta} | {:.2} | {:.2} | {} | {} | {} | {} | {} | {} |",
            total.0,
            total.1,
            f("scene"),
            f("scene: pbr models (props)"),
            f("scene: instanced (crowd, traffic)"),
            f("scene: blended"),
            f("scene: mtoon models"),
            others.join(", ")
        );
    }
    // The renderer's counters of the last frame (`# ...` in perf::cpu_parts:
    // models in view, bundles recorded, palette copies...).
    let counts: Vec<String> = yugodo::perf::cpu_parts()
        .into_iter()
        .filter_map(|(name, v)| name.strip_prefix("# ").map(|n| format!("{n} {v}")))
        .collect();
    if !counts.is_empty() {
        let _ = writeln!(md, "\nCounters (last frame): {}", counts.join(", "));
    }
    // Other programs on the GPU while this ran (they slow every number).
    if let Ok(o) = std::process::Command::new("nvidia-smi").args(["pmon", "-c", "1", "-s", "u"]).output() {
        let text = String::from_utf8_lossy(&o.stdout);
        let others: Vec<String> = text
            .lines()
            .filter(|l| !l.starts_with('#'))
            .filter_map(|l| {
                let f: Vec<&str> = l.split_whitespace().collect();
                (f.len() >= 10 && f[3] != "-").then(|| format!("{} {}% SM", f[f.len() - 1], f[3]))
            })
            .collect();
        let _ = writeln!(md, "
Other GPU users at the end (nvidia-smi pmon): {}", if others.is_empty() { "none".to_string() } else { others.join(", ") });
    }
    if let Some(path) = &trace_path {
        // Benchmark builds also say where each probe is in the source.
        #[cfg(feature = "benchmark")]
        for (name, place) in yugodo::perf::trace::sites() {
            let _ = writeln!(trace_text, "{{\"site\":{name:?},\"at\":{place:?}}}");
        }
        let _ = writeln!(trace_text, "{{\"size\":[{w},{h}],\"msaa\":{samples},\"warm\":{warm},\"rounds\":{rounds},\"per_round\":{per_round},\"release\":{}}}", !cfg!(debug_assertions));
        std::fs::write(path, &trace_text).unwrap();
    }
    std::fs::write(out.join("results.csv"), &csv).unwrap();
    std::fs::write(out.join("summary.md"), &md).unwrap();
    eprintln!("\n{md}\nwritten to {}", out.display());
}
