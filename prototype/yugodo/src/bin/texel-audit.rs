//! Texel density audit of props (see `yugodo::texel_audit`).
//!
//! ```text
//! cargo run --release --bin texel-audit -- <input> [--height <px>] [--out <dir>] [--examples <n>]
//! ```
//! `<input>`: a `GET /api/window/settings` dump (its fixed camera and view
//! bookmarks are the cameras), one feature's JSON, a JSON array of
//! features, or a folder of feature JSON files (no cameras: the world
//! density only). `--height`: the 3D area's height in pixels (default
//! 1080; the window's `viewport` height from `GET /api/window` is what the
//! user sees). Writes `texel-audit.md` and `texel-audit.json` to `--out`
//! (default `target/out`), prints the summary, exits 1 when it fails.

use std::path::{Path, PathBuf};

use yugodo::feature::Feature;
use yugodo::texel_audit;

fn features_of(value: &serde_json::Value) -> Result<Vec<Feature>, String> {
    let list = match value {
        serde_json::Value::Array(a) => a.clone(),
        serde_json::Value::Object(o) if o.contains_key("features") && !o.contains_key("props") => {
            o["features"].as_array().cloned().ok_or("`features` is not a list")?
        }
        v => vec![v.clone()],
    };
    let mut out = Vec::new();
    for v in list {
        let id = v.get("id").and_then(|i| i.as_str()).unwrap_or("?").to_owned();
        out.push(serde_json::from_value(v).map_err(|e| format!("{id}: {e}"))?);
    }
    Ok(out)
}

fn read(path: &Path, cameras: &mut Vec<texel_audit::Camera>) -> Result<Vec<Feature>, String> {
    if path.is_dir() {
        let mut files: Vec<PathBuf> = std::fs::read_dir(path).map_err(|e| e.to_string())?.flatten().map(|e| e.path()).filter(|p| p.extension().is_some_and(|x| x == "json")).collect();
        files.sort();
        let mut all = Vec::new();
        for f in files {
            all.extend(read(&f, cameras)?);
        }
        return Ok(all);
    }
    let text = std::fs::read_to_string(path).map_err(|e| format!("{}: {e}", path.display()))?;
    let value: serde_json::Value = serde_json::from_str(&text).map_err(|e| format!("{}: {e}", path.display()))?;
    cameras.extend(texel_audit::cameras_from_settings(&value));
    features_of(&value).map_err(|e| format!("{}: {e}", path.display()))
}

fn main() {
    let mut args = std::env::args().skip(1);
    let mut input = None;
    let mut out = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("target").join("out");
    let mut examples = 12usize;
    let mut height = 1080.0f32;
    while let Some(a) = args.next() {
        match a.as_str() {
            "--out" => out = PathBuf::from(args.next().expect("--out <dir>")),
            "--examples" => examples = args.next().and_then(|n| n.parse().ok()).expect("--examples <n>"),
            "--height" => height = args.next().and_then(|n| n.parse().ok()).expect("--height <px>"),
            _ => input = Some(PathBuf::from(a)),
        }
    }
    let Some(input) = input else {
        eprintln!("usage: texel-audit <settings.json | feature.json | dir> [--height <px>] [--out <dir>] [--examples <n>]");
        std::process::exit(2);
    };
    let mut cameras = Vec::new();
    let features = match read(&input, &mut cameras) {
        Ok(f) => f,
        Err(e) => {
            eprintln!("{e}");
            std::process::exit(2);
        }
    };
    let t = std::time::Instant::now();
    let report = texel_audit::audit(&features, &cameras, height);
    let md = report.to_markdown(examples);
    std::fs::create_dir_all(&out).unwrap();
    std::fs::write(out.join("texel-audit.md"), &md).unwrap();
    std::fs::write(out.join("texel-audit.json"), serde_json::to_string_pretty(&report).unwrap()).unwrap();
    println!("{md}");
    eprintln!("({:.0} ms; {})", t.elapsed().as_secs_f64() * 1000.0, out.join("texel-audit.md").display());
    if !report.passed() {
        std::process::exit(1);
    }
}
