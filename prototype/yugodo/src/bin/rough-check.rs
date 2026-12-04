//! Roughness check of props (see `yugodo::rough_check`), no GPU.
//!
//! ```text
//! cargo run --release --bin rough-check -- <input> [--all]
//! ```
//! `<input>`: a `GET /api/window/settings` dump, one feature's JSON or a
//! JSON array of features. Prints the material presets' check, then every
//! feature's findings grouped by kind (`--all`: every finding, not the
//! first 6 of each kind). Exits 1 when there is an `Error` on verified
//! grounds (see `rough_check::Source`): none today, every number is
//! still an unverified estimate.

use yugodo::feature::Feature;
use yugodo::rough_check;
use yugodo::texgen::Material;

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

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let Some(path) = args.iter().find(|a| !a.starts_with("--")) else {
        eprintln!("usage: rough-check <feature.json | settings.json> [--all]");
        std::process::exit(2);
    };
    let per_code = if args.iter().any(|a| a == "--all") { usize::MAX } else { 6 };
    let text = std::fs::read_to_string(path).unwrap_or_else(|e| {
        eprintln!("{path}: {e}");
        std::process::exit(2)
    });
    let features = serde_json::from_str(&text).map_err(|e| e.to_string()).and_then(features_of).unwrap_or_else(|e| {
        eprintln!("{path}: {e}");
        std::process::exit(2)
    });

    let mut findings = Vec::new();
    println!("material presets (median, 2-98 %, fine / grain / breakup std, tile):");
    for m in Material::ALL.into_iter().filter(|m| !m.is_plain()) {
        let p = rough_check::profile(m, 256);
        let bad = rough_check::check_preset(m, &p);
        println!(
            "  {:15} {:.2}  {:.2}-{:.2}  {:.3} / {:.3} / {:.3}  {:.2} m{}",
            m.id(), p.median, p.p2, p.p98, p.fine, p.grain, p.breakup, p.tile,
            if bad.is_empty() { "" } else { "  <-" }
        );
        findings.extend(bad);
    }
    let medians = rough_check::Medians::measure();
    for f in &features {
        findings.extend(rough_check::check_feature(f, &medians));
    }
    println!("\n{} features, {} findings\n{}", features.len(), findings.len(), rough_check::report(&findings, per_code));
    println!("grounds: real ranges {}; thresholds {}", rough_check::REFERENCE[0].source.label(), rough_check::LIMITS.source.label());
    let gate = rough_check::gate_failures(&findings);
    println!("failures on verified grounds: {gate}");
    if gate > 0 {
        std::process::exit(1);
    }
}
