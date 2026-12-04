//! How well the baked irradiance volume's lookup (`render::gi_volume`, the
//! CPU twin of `gi_volume_grid` in screen_gi_apply.wgsl) lights the live
//! room's surfaces, measured against the bake's own lightmap of the same
//! light. Ignored: needs a settings dump of the window
//! (`REALISM_SETTINGS`, `GET /api/window/settings`) and bakes it.
//!
//! `cargo test --release --test gi_volume_quality -- --ignored --nocapture`
//!
//! Every lightmapped triangle facing the camera inside the room (the
//! finest probe grid; `GI_ALL=1`: everywhere) is sampled on a 4 cm grid.
//! Per neighbouring pair of samples on the same triangle:
//! * blocky: how much more the volume's light changes between the two than
//!   the lightmap's (log luminance, the excess only). The lightmap is
//!   smooth where the light is; a volume that jumps where it does not is
//!   what shows as patches, crosses and diamonds on a wall or a blind.
//!
//! Per sample:
//! * error: |log(volume / lightmap)|, how far the volume's light is from
//!   the surface's own.
//!
//! Each line is one way of weighting the probes (`gi_volume::Tuning`); the
//! first is what the shader does now.

use glam::{Vec2, Vec3};
use yugodo::feature;
use yugodo::gi_bake::{GiGroup, GiInputs};
use yugodo::light::Lighting;
use yugodo::render::gi_volume::{lookup_tuned, Tuning};

/// Sample spacing on the surfaces (m).
const STEP: f32 = 0.04;
/// Samples per triangle at most (big walls), and in all.
const PER_TRIANGLE: usize = 1500;
/// A pair counts as a visible jump above this excess (log luminance: ~5 %).
const JUMP: f32 = 0.05;

fn luma(v: Vec3) -> f32 {
    v.dot(Vec3::new(0.2126, 0.7152, 0.0722))
}

struct Sample {
    p: Vec3,
    n: Vec3,
    lightmap: f32,
    /// Index into the part names (feature/prop/group and material).
    part: usize,
}

/// The gate: at most this much excess change per pair on average, and this
/// share of pairs jumping. The shader's weights measured 0.0144 / 4.6 % on
/// the streamer room (2026-12-02); the old ones 0.060 / 12.2 %.
const MAX_BLOCKY: f32 = 0.02;
const MAX_JUMPS_PERCENT: f32 = 6.5;
/// A part is listed as a problem above this share of jumping pairs (and
/// with enough pairs to tell).
const PART_JUMPS_PERCENT: f32 = 20.0;
const PART_MIN_PAIRS: usize = 400;

#[test]
#[ignore]
fn volume_against_lightmap() {
    let Ok(path) = std::env::var("REALISM_SETTINGS") else {
        eprintln!("SKIP: REALISM_SETTINGS not set");
        return;
    };
    let text = std::fs::read_to_string(path).unwrap();
    let settings: yugodo::settings::Settings = serde_json::from_str(&text).unwrap();
    let value: serde_json::Value = serde_json::from_str(&text).unwrap();
    let active = settings.active_features();
    let mut lamps = Vec::new();
    let mut groups = Vec::new();
    for (f, params) in &active {
        for prop in &f.props {
            for (group, _) in feature::prop_groups(prop) {
                let m = feature::group_matrix(prop, &group, params, None, |_| None);
                lamps.extend(feature::group_lamp_list(prop, &group, params, m));
                let moves = matches!(prop.attach, feature::Attach::Bone { .. }) || prop.follow.iter().any(|x| x.group == group);
                if !moves {
                    groups.push((format!("{}/{}/{group}", f.id, prop.id), prop, group, m));
                }
            }
        }
    }
    let light = value["light"]["direction"]
        .as_array()
        .and_then(|d| Lighting::from_direction([0, 1, 2].map(|i| d[i].as_f64().unwrap_or(0.0) as f32)))
        .unwrap_or_default();
    let inputs = GiInputs {
        groups: groups.iter().map(|(n, p, g, m)| GiGroup { name: n.clone(), built_from: "", prop: p, group: g, matrix: *m }).collect(),
        lamps,
        sun_towards: light.direction(),
        sun_color: Vec3::ONE,
        ambient: 0.3,
    };
    let level = std::env::var("GI_LEVEL").ok().and_then(|v| v.parse().ok()).unwrap_or(1);
    let (scene, baked, grids) = yugodo::gi_bake::bake_now(&inputs, level).expect("bake");
    // The camera the view bias looks from (the window's "書桌主角" view).
    let eye = std::env::var("GI_EYE")
        .ok()
        .and_then(|e| {
            let v: Vec<f32> = e.split(',').filter_map(|x| x.trim().parse().ok()).collect();
            (v.len() == 3).then(|| Vec3::new(v[0], v[1], v[2]))
        })
        .unwrap_or(Vec3::new(-1.8, 1.42, 4.48));

    // The room: the finest grid (the volume holds the room, the street, then
    // a coarse grid over everything, finest first). What the camera sees up
    // close; the street through the windows sits on a 0.6 m grid and is
    // judged from afar. `GI_ALL=1` samples everything.
    let finest = grids.iter().min_by(|a, b| a.spacing.total_cmp(&b.spacing)).expect("grids");
    let room_lo = finest.origin;
    let room_hi = finest.origin + (finest.dims.as_vec3() - Vec3::ONE) * finest.spacing;
    let everything = std::env::var_os("GI_ALL").is_some();
    eprintln!("room grid {room_lo:.2} .. {room_hi:.2} at {:.2} m{}", finest.spacing, if everything { " (sampling everything)" } else { "" });

    // Samples on a grid per triangle, with their grid neighbours.
    let mut samples: Vec<Sample> = Vec::new();
    let mut pairs: Vec<(usize, usize)> = Vec::new();
    let mut part_names: Vec<String> = Vec::new();
    let mut part_index = std::collections::HashMap::new();
    for unit in &baked.layout.units {
        let stream = &scene.streams[unit.stream];
        let m = scene.palette.get(unit.palette as usize).copied().unwrap_or(glam::Mat4::IDENTITY);
        let pos = |i: u32| m.transform_point3(Vec3::from(stream.vertices[unit.source[i as usize] as usize].position));
        let uv = |i: u32| Vec2::from(unit.uv[i as usize]);
        for (di, t) in unit.indices.iter().enumerate().flat_map(|(di, i)| i.as_chunks::<3>().0.iter().map(move |t| (di, t))) {
            let draw = unit.draws.get(di).and_then(|&d| scene.draws.get(d));
            let label = draw.map_or_else(String::new, |d| {
                // "feature/prop/group part-material flags" (gi_bake.rs).
                scene.materials.get(d.material).map_or_else(|| "?".to_string(), |m| m.name.clone())
            });
            let part = *part_index.entry(label.clone()).or_insert_with(|| {
                part_names.push(label);
                part_names.len() - 1
            });
            let (a, b, c) = (pos(t[0]), pos(t[1]), pos(t[2]));
            let (e1, e2) = (b - a, c - a);
            let cross = e1.cross(e2);
            if cross.length() < 1e-8 {
                continue;
            }
            let n = cross.normalize();
            let centre = (a + b + c) / 3.0;
            if n.dot(eye - centre) <= 0.0 {
                continue;
            }
            if !everything && (centre.cmplt(room_lo).any() || centre.cmpgt(room_hi).any()) {
                continue;
            }
            let (nu, nv) = ((e1.length() / STEP) as usize, (e2.length() / STEP) as usize);
            if nu < 2 || nv < 2 || (nu + 1) * (nv + 1) / 2 > PER_TRIANGLE {
                continue;
            }
            let mut index = std::collections::HashMap::new();
            for i in 0..=nu {
                for j in 0..=nv {
                    let (u, v) = (i as f32 / nu as f32, j as f32 / nv as f32);
                    if u + v > 1.0 {
                        continue;
                    }
                    let p = a + e1 * u + e2 * v;
                    let st = uv(t[0]) * (1.0 - u - v) + uv(t[1]) * u + uv(t[2]) * v;
                    let l = baked.lightmap.sample(st.x, st.y) * std::f32::consts::PI;
                    index.insert((i, j), samples.len());
                    samples.push(Sample { p: p + n * 0.002, n, lightmap: luma(l), part });
                }
            }
            for (&(i, j), &k) in &index {
                for nb in [(i + 1, j), (i, j + 1)] {
                    if let Some(&o) = index.get(&nb) {
                        pairs.push((k, o));
                    }
                }
            }
        }
    }
    let mut lm: Vec<f32> = samples.iter().map(|s| s.lightmap).collect();
    lm.sort_by(f32::total_cmp);
    let floor = (lm[lm.len() / 2] * 0.02).max(1e-4);
    eprintln!("{} samples, {} pairs, eye {eye:?}, median lightmap {:.4}", samples.len(), pairs.len(), lm[lm.len() / 2]);

    let base = Tuning::default();
    let old = Tuning { crush: true, cheb_power: 3, bias: 0.3, bias_normal: 0.2, variance_floor: 0.0004, ..base };
    let variants: Vec<(&str, Tuning)> = if std::env::var_os("GI_COMPARE").is_some() {
        vec![
            ("shader now", base),
            ("before 2026-12-02", old),
            ("variance .03", Tuning { variance_floor: 0.03, ..base }),
            ("variance .3", Tuning { variance_floor: 0.3, ..base }),
            ("bias .3", Tuning { bias: 0.3, bias_normal: 0.2, ..base }),
            ("no visibility", Tuning { visibility: false, ..base }),
        ]
    } else {
        vec![("shader now", base)]
    };
    let median = lm[lm.len() / 2];
    eprintln!("{:<20} {:>9} {:>9} {:>9} {:>9} {:>11}", "weights", "blocky", "jumps %", "error", "error p90", "shade error");
    let mut gate = None;
    for (name, tune) in &variants {
        let vol: Vec<f32> = samples.iter().map(|s| luma(lookup_tuned(&grids, s.p, s.n, Some(eye), tune))).collect();
        let lnv = |k: usize| (vol[k] + floor).ln();
        let lnl = |k: usize| (samples[k].lightmap + floor).ln();
        let mut excess_sum = 0.0f64;
        let mut jumps = 0usize;
        // Per part: pairs, jumping pairs.
        let mut per_part = vec![(0usize, 0usize); part_names.len()];
        for &(a, b) in &pairs {
            let excess = ((lnv(a) - lnv(b)).abs() - (lnl(a) - lnl(b)).abs()).max(0.0);
            excess_sum += excess as f64;
            let part = &mut per_part[samples[a].part];
            part.0 += 1;
            if excess > JUMP {
                jumps += 1;
                part.1 += 1;
            }
        }
        let mut err: Vec<f32> = (0..samples.len()).map(|k| (lnv(k) - lnl(k)).abs()).collect();
        // In the shade (darker than the median): mostly indirect light, what
        // the volume is for; light leaking through a wall shows here.
        let mut shade: Vec<f32> = (0..samples.len()).filter(|&k| samples[k].lightmap < median).map(|k| lnv(k) - lnl(k)).collect();
        shade.sort_by(f32::total_cmp);
        err.sort_by(f32::total_cmp);
        let blocky = (excess_sum / pairs.len().max(1) as f64) as f32;
        let jumps_percent = (100.0 * jumps as f64 / pairs.len().max(1) as f64) as f32;
        eprintln!(
            "{name:<20} {:>9.5} {:>9.3} {:>9.3} {:>9.3} {:>+11.3}",
            blocky,
            jumps_percent,
            err[err.len() / 2],
            err[err.len() * 9 / 10],
            shade[shade.len() / 2]
        );
        if gate.is_none() {
            let mut worst: Vec<(f32, usize, usize)> = per_part
                .iter()
                .enumerate()
                .filter(|&(_, &(n, _))| n >= PART_MIN_PAIRS)
                .map(|(i, &(n, j))| (100.0 * j as f32 / n as f32, n, i))
                .collect();
            worst.sort_by(|a, b| b.0.total_cmp(&a.0));
            eprintln!("  most blocky parts (share of neighbouring samples that jump):");
            for &(share, n, i) in worst.iter().take(12) {
                let flag = if share > PART_JUMPS_PERCENT { "  <- patches" } else { "" };
                eprintln!("  {share:6.1} %  {n:8} pairs  {}{flag}", part_names[i]);
            }
            gate = Some((blocky, jumps_percent));
        }
    }
    let (blocky, jumps_percent) = gate.unwrap();
    assert!(
        blocky <= MAX_BLOCKY && jumps_percent <= MAX_JUMPS_PERCENT,
        "GI volume too blocky on this scene: blocky {blocky:.4} (max {MAX_BLOCKY}), jumps {jumps_percent:.2} % (max {MAX_JUMPS_PERCENT} %); see the parts above"
    );
}
