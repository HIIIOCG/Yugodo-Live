//! Normal audit of props (see `yugodo::normal_audit`).
//!
//! ```text
//! cargo run --release --bin normal-audit -- <input> [--out <dir>] [--examples <n>]
//! ```
//! `<input>`: a `GET /api/window/settings` dump, one feature's JSON, a JSON
//! array of features, or a folder of feature JSON files. Writes
//! `normal-audit.md` and `normal-audit.json` to `--out` (default
//! `target/out`), prints the summary, exits 1 when a check fails.
//! Materials are graded against `references/normal.json` (`--refs <file>`).
//!
//! Adding a real reference (a scan whose real width is known):
//! ```text
//! normal-audit --measure-scan <normal map png/jpg> --size-mm <width mm> --material <id>
//!     --name <asset> --url <page> [--source <who>] [--license <l>] [--note <text>]
//! ```
//! measures its band spectrum and appends it to the references file (only
//! the numbers; keep the image out of the repo).

use std::path::{Path, PathBuf};

use yugodo::feature::Feature;
use yugodo::normal_audit;
use yugodo::normal_ref::{self, Reference, References};

fn features_of(value: serde_json::Value) -> Result<Vec<Feature>, String> {
    let list = match value {
        serde_json::Value::Array(a) => a,
        serde_json::Value::Object(ref o) if o.contains_key("features") && !o.contains_key("props") => {
            o["features"].as_array().cloned().ok_or("`features` is not a list")?
        }
        v => vec![v],
    };
    let mut out = Vec::new();
    for v in list {
        let id = v.get("id").and_then(|i| i.as_str()).unwrap_or("?").to_owned();
        out.push(serde_json::from_value(v).map_err(|e| format!("{id}: {e}"))?);
    }
    Ok(out)
}

/// The cameras and characters of a settings dump (empty otherwise).
fn view_of(path: &Path) -> normal_audit::View {
    std::fs::read_to_string(path)
        .ok()
        .and_then(|t| serde_json::from_str::<serde_json::Value>(&t).ok())
        .filter(|v| v.get("camera").is_some())
        .map(|v| normal_audit::View::from_settings(&v))
        .unwrap_or_default()
}

fn read(path: &Path) -> Result<Vec<Feature>, String> {
    if path.is_dir() {
        let mut files: Vec<PathBuf> = std::fs::read_dir(path).map_err(|e| e.to_string())?.flatten().map(|e| e.path()).filter(|p| p.extension().is_some_and(|x| x == "json")).collect();
        files.sort();
        let mut all = Vec::new();
        for f in files {
            all.extend(read(&f)?);
        }
        return Ok(all);
    }
    let text = std::fs::read_to_string(path).map_err(|e| format!("{}: {e}", path.display()))?;
    let value: serde_json::Value = serde_json::from_str(&text).map_err(|e| format!("{}: {e}", path.display()))?;
    features_of(value).map_err(|e| format!("{}: {e}", path.display()))
}

fn main() {
    let mut args = std::env::args().skip(1);
    let mut input = None;
    let mut out = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("target").join("out");
    let mut examples = 12usize;
    let mut refs_path = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("references").join("normal.json");
    let mut scan: Option<PathBuf> = None;
    let (mut size_mm, mut material, mut name, mut url) = (None, None, None, None);
    let (mut source, mut license, mut note) = ("Poly Haven".to_string(), "CC0".to_string(), String::new());
    while let Some(a) = args.next() {
        let mut val = || args.next().unwrap_or_else(|| panic!("{a} needs a value"));
        match a.as_str() {
            "--out" => out = PathBuf::from(val()),
            "--examples" => examples = val().parse().expect("--examples <n>"),
            "--refs" => refs_path = PathBuf::from(val()),
            "--measure-scan" => scan = Some(PathBuf::from(val())),
            "--size-mm" => size_mm = Some(val().parse::<f32>().expect("--size-mm <mm>")),
            "--material" => material = Some(val()),
            "--name" => name = Some(val()),
            "--url" => url = Some(val()),
            "--source" => source = val(),
            "--license" => license = val(),
            "--note" => note = val(),
            _ => input = Some(PathBuf::from(a)),
        }
    }
    if let Some(scan) = scan {
        let (Some(size_mm), Some(material), Some(name), Some(url)) = (size_mm, material, name, url) else {
            eprintln!("--measure-scan needs --size-mm, --material, --name, --url");
            std::process::exit(2);
        };
        let img = image::open(&scan).unwrap_or_else(|e| panic!("{}: {e}", scan.display())).to_rgb8();
        let texel = size_mm / img.width() as f32;
        let bands = normal_ref::to_bands(&normal_ref::scan_spectrum(&img, size_mm));
        let r = Reference {
            material,
            name,
            kind: "scan".into(),
            source,
            url,
            license,
            size_mm: Some(size_mm),
            image: scan.file_name().map(|f| f.to_string_lossy().into_owned()),
            derivation: format!(
                "掃描法線圖 {}×{} px 對應實寬 {size_mm} mm（一個像素 {texel:.3} mm）；斜率 = −n.xy／n.z，拉普拉斯金字塔每層的均方根斜率＝那個八度波長帶，最細一層（2–4 px，JPEG 雜訊）不算，再換到固定的頻帶",
                img.width(),
                img.height()
            ),
            note,
            bands,
        };
        let mut refs = References::load(&refs_path);
        refs.references.retain(|x| !(x.material == r.material && x.name == r.name));
        println!("{}", serde_json::to_string_pretty(&r).unwrap());
        refs.references.push(r);
        refs.references.sort_by(|a, b| (a.material.as_str(), a.name.as_str()).cmp(&(b.material.as_str(), b.name.as_str())));
        std::fs::create_dir_all(refs_path.parent().unwrap()).unwrap();
        std::fs::write(&refs_path, serde_json::to_string_pretty(&refs).unwrap() + "
").unwrap();
        eprintln!("written {}", refs_path.display());
        return;
    }
    let Some(input) = input else {
        eprintln!("usage: normal-audit <settings.json | feature.json | dir> [--out <dir>] [--examples <n>]");
        std::process::exit(2);
    };
    let features = match read(&input) {
        Ok(f) => f,
        Err(e) => {
            eprintln!("{e}");
            std::process::exit(2);
        }
    };
    let t = std::time::Instant::now();
    let view = if input.is_file() { view_of(&input) } else { Default::default() };
    let refs = References::load(&refs_path);
    let report = normal_audit::audit_with(&features, &view, &refs);
    let md = report.to_markdown(examples);
    std::fs::create_dir_all(&out).unwrap();
    std::fs::write(out.join("normal-audit.md"), &md).unwrap();
    std::fs::write(out.join("normal-audit.json"), serde_json::to_string_pretty(&report).unwrap()).unwrap();
    println!("{md}");
    eprintln!("({:.0} ms; {})", t.elapsed().as_secs_f64() * 1000.0, out.join("normal-audit.md").display());
    if !report.passed() {
        std::process::exit(1);
    }
}
