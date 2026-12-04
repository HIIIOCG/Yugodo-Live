//! Tests against the downloaded sample models in `models/` (see
//! `models/SOURCES.md`). Each test prints a SKIP line and passes when its file
//! has not been downloaded; the GPU test also skips on a machine without a
//! usable graphics adapter.

use std::path::PathBuf;
use yugodo::camera::{Preset, View};
use yugodo::model::{self, Model};
use yugodo::render::{self, Gpu};
use yugodo::vrm::VrmVersion;

const COOL_BANANA: &str = "cool-banana/24_CoolBanana.vrm";
const HAIR_SAMPLE: &str = "vroid-hairsample-female/HairSample_Female.vrm";
const SHAPELL: &str = "shapell-vrm1/shapell.vrm";

/// Path of a sample model, or `None` (after printing why) when it is absent.
fn sample(name: &str) -> Option<PathBuf> {
    let path = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("models")
        .join(name);
    if path.is_file() {
        Some(path)
    } else {
        eprintln!("SKIP: sample model models/{name} is not present (see models/SOURCES.md)");
        None
    }
}

fn load(name: &str) -> Option<Model> {
    let path = sample(name)?;
    Some(model::load_file(&path).unwrap_or_else(|e| panic!("{name} failed to load: {e}")))
}

#[test]
fn cool_banana_is_vrm_0x() {
    let Some(path) = sample(COOL_BANANA) else {
        return;
    };
    let info = model::load_info(&path).expect("info");
    assert_eq!(info.vrm_version, "0.x");
    assert_eq!(info.spec_version.as_deref(), Some("0.0"));
    assert_eq!(info.title, "Cool Banana");
    assert_eq!(info.authors, vec!["Polygonal Mind"]);
    assert_eq!(info.license.name.as_deref(), Some("CC0"));
    assert_eq!(info.license.summary, "CC0");
    assert_eq!(info.exporter.as_deref(), Some("UniVRM-0.58.1"));
    assert_eq!(info.humanoid_bone_count, 52);
    assert_eq!(info.counts.meshes, 1);
    assert_eq!(info.counts.primitives, 1);
    assert_eq!(info.counts.vertices, 2795);
    assert_eq!(info.counts.triangles, 4004);
    assert_eq!(info.counts.materials, 1);
    assert_eq!(info.counts.textures, 1);
    assert_eq!(info.counts.morph_targets, 16);
    assert_eq!(info.counts.spring_bone_joints, 0);
    assert!(info.expressions.is_empty());
    assert_eq!(info.orientation.source_facing, "-Z");
    assert!(info.bounds.is_none(), "load_info reads no geometry");

    let model = load(COOL_BANANA).expect("present");
    assert_eq!(model.version, VrmVersion::V0);
    assert_eq!(model.draws.len(), 1);
    assert_eq!(model.draws[0].indices.len(), 4004 * 3);
    assert!(model.info.bounds.is_some());
}

#[test]
fn hair_sample_is_vrm_0x() {
    let Some(path) = sample(HAIR_SAMPLE) else {
        return;
    };
    let info = model::load_info(&path).expect("info");
    assert_eq!(info.vrm_version, "0.x");
    assert_eq!(info.title, "HairSample_Female");
    assert_eq!(info.authors, vec!["VRoidプロジェクト"]);
    assert_eq!(info.license.name.as_deref(), Some("CC0"));
    assert_eq!(info.license.permissions["commercialUssageName"], "Allow");
    assert_eq!(info.humanoid_bone_count, 54);
    assert_eq!(info.counts.meshes, 3);
    assert_eq!(info.counts.primitives, 124);
    // Face 2054 + Body 7123 + Hair 10028: shared vertex buffers counted once.
    assert_eq!(info.counts.vertices, 19205);
    assert_eq!(info.counts.materials, 14);
    assert_eq!(info.counts.textures, 25);
    assert_eq!(info.counts.morph_targets, 56);
    assert_eq!(info.counts.expressions, 15);
    let names: Vec<&str> = info.expressions.iter().map(|e| e.name.as_str()).collect();
    assert!(
        names.contains(&"Blink") && names.contains(&"Joy"),
        "{names:?}"
    );
    assert_eq!(info.counts.spring_chains, 19);
    assert!(info.counts.spring_bone_joints > info.counts.spring_chains);
    assert!(info.counts.spring_colliders > 0);
    // MToon materials of every alpha mode are present in this file.
    for mode in ["OPAQUE", "MASK", "BLEND"] {
        assert!(
            info.materials
                .iter()
                .any(|m| m.alpha_mode == mode && m.shader == "mtoon"),
            "{mode}"
        );
    }
}

#[test]
fn shapell_is_vrm_1_0() {
    let Some(path) = sample(SHAPELL) else { return };
    let info = model::load_info(&path).expect("info");
    assert_eq!(info.vrm_version, "1.0");
    assert_eq!(info.spec_version.as_deref(), Some("1.0"));
    assert_eq!(info.title, "Shapell");
    assert_eq!(info.authors, vec!["lowteq"]);
    assert_eq!(
        info.license.url.as_deref(),
        Some("https://vrm.dev/licenses/1.0/")
    );
    assert_eq!(
        info.license.other_url.as_deref(),
        Some("https://creativecommons.org/publicdomain/zero/1.0/")
    );
    assert_eq!(info.license.permissions["allowRedistribution"], true);
    assert_eq!(info.license.permissions["creditNotation"], "unnecessary");
    assert_eq!(info.humanoid_bone_count, 53);
    assert_eq!(info.counts.meshes, 1);
    assert_eq!(info.counts.primitives, 5);
    assert_eq!(info.counts.materials, 5);
    assert_eq!(info.counts.textures, 5);
    assert_eq!(info.counts.morph_targets, 14);
    assert_eq!(info.counts.expressions, 18);
    assert!(info.expressions.iter().any(|e| e.name == "happy"));
    assert_eq!(info.counts.spring_chains, 45);
    assert_eq!(info.counts.spring_bone_joints, 144);
    assert_eq!(info.orientation.source_facing, "+Z");
    assert_eq!(info.orientation.applied_rotation_y_degrees, 0.0);
    assert!(info.materials.iter().all(|m| m.shader == "mtoon"));
}

/// After normalisation every model must face +Z whatever its VRM version:
/// the left hand on +X, the toes (or eyes) in front of the ankles (or head).
#[test]
fn both_versions_face_the_same_way() {
    let mut checked = 0;
    for name in [COOL_BANANA, HAIR_SAMPLE, SHAPELL] {
        let Some(model) = load(name) else { continue };
        let bone = |bone: &str| model.bone_position(bone);
        let (left, right) = (
            bone("leftHand").expect("leftHand"),
            bone("rightHand").expect("rightHand"),
        );
        assert!(
            left.x > 0.1 && right.x < -0.1,
            "{name}: hands at {left:?} / {right:?}"
        );
        let forward = match (
            bone("leftFoot"),
            bone("leftToes"),
            bone("head"),
            bone("leftEye"),
        ) {
            (Some(foot), Some(toes), _, _) => toes.z - foot.z,
            (_, _, Some(head), Some(eye)) => eye.z - head.z,
            _ => panic!("{name}: no toe or eye bones to judge facing by"),
        };
        assert!(
            forward > 0.01,
            "{name} ({:?}) does not face +Z: {forward}",
            model.version
        );
        // Upright, standing on the ground, human sized.
        let hips = bone("hips").expect("hips");
        let head = bone("head").expect("head");
        assert!(
            head.y > hips.y && hips.y > 0.2,
            "{name}: hips {hips:?}, head {head:?}"
        );
        assert!(model.bounds_min.y > -0.1 && model.bounds_max.y > 0.5 && model.bounds_max.y < 3.0);
        checked += 1;
    }
    if checked == 0 {
        eprintln!("SKIP: no sample models present");
    }
}

/// Skinning sanity on real files: every skinned vertex must stay near the
/// figure. A wrong joint matrix throws vertices far away or onto the origin.
#[test]
fn rest_pose_has_no_exploded_or_collapsed_vertices() {
    for name in [COOL_BANANA, HAIR_SAMPLE, SHAPELL] {
        let Some(model) = load(name) else { continue };
        let size = model.bounds_max - model.bounds_min;
        // T-pose figures are about as wide as they are tall and shallow.
        assert!(size.y > 0.5 && size.y < 3.0, "{name}: height {}", size.y);
        assert!(
            size.x > 0.3 * size.y && size.x < 1.6 * size.y,
            "{name}: size {size:?}"
        );
        assert!(size.z < 0.8 * size.y, "{name}: depth {}", size.z);
        // The head sits near the top of the box and the box is centred on it.
        let head = model.bone_position("head").expect("head");
        assert!(
            head.y > model.bounds_min.y + 0.6 * size.y,
            "{name}: head at {head:?}"
        );
        let center_x = (model.bounds_min.x + model.bounds_max.x) * 0.5;
        assert!(
            (center_x - head.x).abs() < 0.15 * size.x,
            "{name}: off-centre"
        );
        assert!(
            model.info.warnings.is_empty(),
            "{name}: {:?}",
            model.info.warnings
        );
    }
}

/// Byte ranges of the number tokens in a JSON text (outside strings).
fn number_tokens(json: &[u8]) -> Vec<(usize, usize)> {
    let mut tokens = Vec::new();
    let mut in_string = false;
    let mut i = 0;
    while i < json.len() {
        let byte = json[i];
        if in_string {
            match byte {
                b'\\' => i += 1,
                b'"' => in_string = false,
                _ => {}
            }
            i += 1;
        } else if byte == b'"' {
            in_string = true;
            i += 1;
        } else if byte == b'-' || byte.is_ascii_digit() {
            let start = i;
            while i < json.len()
                && matches!(json[i], b'-' | b'+' | b'.' | b'e' | b'E' | b'0'..=b'9')
            {
                i += 1;
            }
            tokens.push((start, i));
        } else {
            i += 1;
        }
    }
    tokens
}

/// Produces variants of a real file whose JSON stays syntactically valid
/// while numbers all over it (indices, counts, offsets, lengths, component
/// types, matrices, colours) are swapped for hostile values. Random byte
/// flips mostly just break the JSON syntax; this reaches the bounds checks
/// behind it. Deterministic (xorshift), so a failure reproduces.
struct HostileFiles {
    original: Vec<u8>,
    json_end: usize,
    tokens: Vec<(usize, usize)>,
    seed: u64,
}

impl HostileFiles {
    const REPLACEMENTS: [&'static str; 16] = [
        "-1",
        "0",
        "1",
        "2",
        "3",
        "255",
        "65535",
        "65536",
        "4294967295",
        "99999999999",
        "-0.5",
        "1e30",
        "-1e30",
        "1e-30",
        "null",
        "[]",
    ];

    fn new(original: Vec<u8>, seed: u64) -> HostileFiles {
        let json_end = 20
            + u32::from_le_bytes([original[12], original[13], original[14], original[15]]) as usize;
        let tokens = number_tokens(&original[20..json_end]);
        assert!(tokens.len() > 100, "found only {} numbers", tokens.len());
        HostileFiles {
            original,
            json_end,
            tokens,
            seed,
        }
    }

    fn random(&mut self) -> usize {
        self.seed ^= self.seed << 13;
        self.seed ^= self.seed >> 7;
        self.seed ^= self.seed << 17;
        self.seed as usize
    }

    fn next_file(&mut self) -> Vec<u8> {
        // Pick a few tokens; replace them back to front so offsets stay valid.
        let count = 1 + self.random() % 4;
        let mut picks: Vec<usize> = (0..count)
            .map(|_| self.random() % self.tokens.len())
            .collect();
        picks.sort_unstable();
        picks.dedup();
        let mut json = self.original[20..self.json_end].to_vec();
        for &pick in picks.iter().rev() {
            let (start, end) = self.tokens[pick];
            let replacement = Self::REPLACEMENTS[self.random() % Self::REPLACEMENTS.len()];
            json.splice(start..end, replacement.bytes());
        }
        while !json.len().is_multiple_of(4) {
            json.push(b' ');
        }
        let mut file = self.original[..12].to_vec();
        file.extend_from_slice(&(json.len() as u32).to_le_bytes());
        file.extend_from_slice(b"JSON");
        file.extend_from_slice(&json);
        file.extend_from_slice(&self.original[self.json_end..]);
        let total = file.len() as u32;
        file[8..12].copy_from_slice(&total.to_le_bytes());
        file
    }
}

/// `YUGODO_FUZZ=<n>` multiplies the number of fuzz rounds (default 1).
fn fuzz_scale() -> usize {
    std::env::var("YUGODO_FUZZ")
        .ok()
        .and_then(|v| v.parse::<usize>().ok())
        .unwrap_or(1)
        .clamp(1, 1000)
}

/// Untrusted input, the nasty way (see [`HostileFiles`]). Every variant must
/// come back as `Ok` or `Err`, in both VRM versions; a panic fails the test.
#[test]
fn hostile_numbers_in_valid_json_never_panic() {
    for (name, rounds) in [(COOL_BANANA, 400), (SHAPELL, 120), (HAIR_SAMPLE, 80)] {
        let Some(path) = sample(name) else { continue };
        let mut files =
            HostileFiles::new(std::fs::read(&path).expect("read"), 0x9E37_79B9_7F4A_7C15);
        let (mut loaded, mut refused) = (0, 0);
        for _ in 0..rounds * fuzz_scale() {
            match model::load_bytes(files.next_file(), "hostile.vrm") {
                Ok(model) => {
                    // Whatever survived must still be sane enough to draw.
                    assert!(model.bounds_min.is_finite() && model.bounds_max.is_finite());
                    for draw in &model.draws {
                        let vertices = model.streams[draw.stream].vertices.len() as u32;
                        assert!(
                            draw.indices.iter().all(|&i| i < vertices),
                            "{name}: index out of range"
                        );
                        assert!(draw.material < model.materials.len());
                        let joints = model.palette.len() as u32;
                        assert!(draw.joint_offset < joints, "{name}: palette offset");
                    }
                    loaded += 1;
                }
                Err(_) => refused += 1,
            }
        }
        eprintln!("hostile-number test, {name}: {loaded} loaded, {refused} refused, 0 panics");
    }
}

/// The same hostile files, taken all the way through the GPU: upload and
/// render must succeed or return an error, never panic and never leave the
/// device unusable for the next model.
#[test]
fn hostile_files_render_or_fail_cleanly() {
    let Some(path) = sample(COOL_BANANA) else {
        return;
    };
    let mut gpu = match Gpu::new() {
        Ok(gpu) => gpu,
        Err(error) if !error.starts_with("no usable GPU adapter") => {
            panic!("GPU setup failed (not a missing GPU): {error}")
        }
        Err(error) => {
            eprintln!("SKIP: no usable GPU for the hostile render test ({error})");
            return;
        }
    };
    let original = std::fs::read(&path).expect("read");
    let mut files = HostileFiles::new(original.clone(), 0xD1B5_4A32_D192_ED03);
    let background = render::DEFAULT_BACKGROUND;
    let (mut rendered, mut refused) = (0, 0);
    let mut reasons: std::collections::BTreeMap<String, usize> = Default::default();
    for _ in 0..120 * fuzz_scale() {
        let Ok(model) = model::load_bytes(files.next_file(), "hostile.vrm") else {
            continue;
        };
        let result = gpu
            .upload(&model)
            .and_then(|gpu_model| gpu.render(&gpu_model, &View::default(), 96, 96, background));
        match result {
            Ok(frame) => {
                assert_eq!(frame.rgb.len(), 96 * 96 * 3);
                rendered += 1;
            }
            Err(error) => {
                // `Gpu` turns a panic inside a dependency into an error that
                // says "failed:"; that would still be a bug worth seeing.
                assert!(
                    !error.contains(" failed: "),
                    "panic while rendering: {error}"
                );
                refused += 1;
                *reasons.entry(error.chars().take(90).collect()).or_default() += 1;
            }
        }
    }
    eprintln!("hostile render test: {rendered} rendered, {refused} refused, 0 panics");
    for (reason, count) in &reasons {
        eprintln!("  refused x{count}: {reason}");
    }
    // The device still works for a healthy model afterwards.
    let model = model::load_bytes(original, "healthy.vrm").expect("healthy model");
    let gpu_model = gpu.upload(&model).expect("upload after hostile files");
    let frame = gpu
        .render(&gpu_model, &View::default(), 96, 96, background)
        .expect("render after hostile files");
    assert!(coverage(&frame, background) > 0.05);
}

/// Untrusted input: cut and corrupt a real file in many ways. Every variant
/// must come back as `Ok` or `Err`; a panic fails the test.
#[test]
fn corrupted_files_never_panic() {
    let Some(path) = sample(COOL_BANANA) else {
        return;
    };
    let original = std::fs::read(&path).expect("read");
    let json_end =
        20 + u32::from_le_bytes([original[12], original[13], original[14], original[15]]) as usize;

    // Truncation at structural boundaries and at arbitrary points.
    for cut in [
        0,
        4,
        11,
        12,
        19,
        20,
        21,
        json_end - 1,
        json_end,
        json_end + 7,
        json_end + 8,
        original.len() / 2,
        original.len() - 1,
    ] {
        assert!(
            model::load_bytes(original[..cut].to_vec(), "cut.vrm").is_err(),
            "cut at {cut}"
        );
    }

    // Deterministic pseudo-random corruption (xorshift), so failures reproduce.
    let mut seed = 0x2545_F491_4F6C_DD1Du64;
    let mut next = move || {
        seed ^= seed << 13;
        seed ^= seed >> 7;
        seed ^= seed << 17;
        seed
    };
    let mut accepted = 0;
    for round in 0..240 {
        let mut bytes = original.clone();
        // Rounds alternate between the JSON chunk, the chunk headers and the
        // geometry at the start of the binary chunk.
        let (start, end) = match round % 3 {
            0 => (20, json_end),
            1 => (0, 28.min(bytes.len())),
            _ => (json_end + 8, (json_end + 8 + 400_000).min(bytes.len())),
        };
        let flips = 1 + (next() % 6) as usize;
        for _ in 0..flips {
            let at = start + (next() as usize) % (end - start);
            bytes[at] = (next() & 0xFF) as u8;
        }
        if model::load_bytes(bytes, "fuzz.vrm").is_ok() {
            accepted += 1;
        }
    }
    eprintln!("corruption test: {accepted} of 240 corrupted files still loaded");

    // The JSON replaced wholesale by things that are valid JSON but not glTF.
    for json in [
        "null",
        "[]",
        "42",
        "{}",
        r#"{"extensions":{"VRM":{}}}"#,
        r#"{"extensions":{"VRMC_vrm":{}},"meshes":[{"primitives":[{"attributes":{"POSITION":0}}]}],"nodes":[{"mesh":0}]}"#,
    ] {
        let mut file = original[..12].to_vec();
        let mut chunk = json.as_bytes().to_vec();
        while chunk.len() % 4 != 0 {
            chunk.push(b' ');
        }
        file.extend_from_slice(&(chunk.len() as u32).to_le_bytes());
        file.extend_from_slice(b"JSON");
        file.extend_from_slice(&chunk);
        let total = file.len() as u32;
        file[8..12].copy_from_slice(&total.to_le_bytes());
        assert!(model::load_bytes(file, "empty.vrm").is_err(), "{json}");
    }
}

/// Fraction of pixels that differ from the background colour.
fn coverage(frame: &render::Frame, background: [u8; 3]) -> f32 {
    let different = frame
        .rgb
        .as_chunks::<3>()
        .0
        .iter()
        .filter(|p| p.iter().zip(background).any(|(a, b)| a.abs_diff(b) > 6))
        .count();
    different as f32 / (frame.width * frame.height) as f32
}

/// Fraction of pixels that are the "texture failed to load" magenta.
fn magenta(frame: &render::Frame) -> f32 {
    let count = frame
        .rgb
        .as_chunks::<3>()
        .0
        .iter()
        .filter(|p| p[0] > 230 && p[1] < 40 && p[2] > 230)
        .count();
    count as f32 / (frame.width * frame.height) as f32
}

#[test]
fn renders_offscreen_on_the_gpu() {
    let mut gpu = match Gpu::new() {
        Ok(gpu) => gpu,
        Err(error) if !error.starts_with("no usable GPU adapter") => {
            panic!("GPU setup failed (not a missing GPU): {error}")
        }
        Err(error) => {
            eprintln!("SKIP: no usable GPU for the render test ({error})");
            return;
        }
    };
    eprintln!("render test on {}", gpu.adapter.describe());
    let background = render::DEFAULT_BACKGROUND;
    let mut rendered = 0;
    for name in [COOL_BANANA, HAIR_SAMPLE, SHAPELL] {
        let Some(model) = load(name) else { continue };
        let gpu_model = gpu
            .upload(&model)
            .unwrap_or_else(|e| panic!("{name}: upload failed: {e}"));
        assert!(
            gpu_model.warnings.is_empty(),
            "{name}: {:?}",
            gpu_model.warnings
        );

        let body = gpu
            .render(&gpu_model, &View::default(), 256, 256, background)
            .expect("body");
        assert_eq!(
            (body.width, body.height, body.rgb.len()),
            (256, 256, 256 * 256 * 3)
        );
        let covered = coverage(&body, background);
        assert!(
            covered > 0.05 && covered < 0.7,
            "{name}: body covers {covered}"
        );
        assert!(magenta(&body) < 0.005, "{name}: missing textures");
        // The corners of a framed figure are background (give or take the
        // rounding of the sRGB round trip).
        let corner = &body.rgb[..3];
        assert!(
            corner
                .iter()
                .zip(background)
                .all(|(a, b)| a.abs_diff(b) <= 2),
            "{name}: top-left pixel is {corner:?}, background is {background:?}"
        );

        let face = gpu
            .render(
                &gpu_model,
                &View {
                    preset: Preset::Face,
                    ..View::default()
                },
                256,
                256,
                background,
            )
            .expect("face");
        let face_covered = coverage(&face, background);
        assert!(
            face_covered > covered,
            "{name}: face close-up covers {face_covered} vs body {covered}"
        );
        assert!(
            magenta(&face) < 0.005,
            "{name}: missing textures in close-up"
        );

        // A different size reuses the device and produces a valid PNG.
        let wide = gpu
            .render(
                &gpu_model,
                &View {
                    yaw_degrees: 35.0,
                    ..View::default()
                },
                320,
                200,
                background,
            )
            .expect("wide");
        let png = render::encode_png(&wide).expect("png");
        assert_eq!(&png[..8], b"\x89PNG\r\n\x1a\n");
        assert_eq!(
            u32::from_be_bytes([png[16], png[17], png[18], png[19]]),
            320
        );
        assert_eq!(
            u32::from_be_bytes([png[20], png[21], png[22], png[23]]),
            200
        );
        rendered += 1;
    }
    // Sizes outside the supported range are refused, not attempted.
    if let Some(model) = load(COOL_BANANA) {
        let gpu_model = gpu.upload(&model).expect("upload");
        assert!(
            gpu.render(&gpu_model, &View::default(), 0, 64, background)
                .is_err()
        );
        assert!(
            gpu.render(&gpu_model, &View::default(), 64, 100_000, background)
                .is_err()
        );
    }
    if rendered == 0 {
        eprintln!("SKIP: no sample models present for the render test");
    }
}
