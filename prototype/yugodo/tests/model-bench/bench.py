"""The Yugodo model quality benchmark runner (report-benchmark skill; the standard is bench_spec.py).

  python tests/model-bench/bench.py run <scenario> [--model <file>] [--repeat 3] [--baseline] [--no-build]
  python tests/model-bench/bench.py compare                  the newest run against the baseline
  python tests/model-bench/bench.py compare <before run> <after run>
  python tests/model-bench/bench.py baseline <run>
  python tests/model-bench/bench.py noise <run>              how far apart its repeats are
  python tests/model-bench/bench.py report <run>
  python tests/model-bench/bench.py explain <run> [<number's name>]
  python tests/model-bench/bench.py list

(from prototype/yugodo; any folder works, paths are worked out from this file. Runs are
kept in prototype/yugodo/Benchmarks/model/runs.)

`run` measures one model: a feature pack's JSON with the object in it, by default the
scenario's own (bench_spec.SCENARIOS[...]["settings"]["model"]), or `--model <file>` for
another version of the same thing. Beside the model sits `<name>.bench.json`: what to
call it, which prop it is, how the contact check is to be run. Nothing is drawn and no
window is touched: the four checking tools read the file (normal-audit, rough-check,
texel-audit, contact_check, built from this folder's crate), model_probes.py reads it
too, and their outputs become the run's tables.

A run made with --repeat counts as one thing: naming any one of its runs means all of them.
"""
import argparse
import csv
import hashlib
import json
import os
import re
import shutil
import subprocess
import sys
import time

HERE = os.path.dirname(os.path.abspath(__file__))

# The report engine writes its files with the system's text encoding; on a Chinese
# Windows that is cp950, which cannot hold every character. Start again in UTF-8 mode.
if not sys.flags.utf8_mode:
    sys.exit(subprocess.call([sys.executable, "-X", "utf8", os.path.abspath(__file__), *sys.argv[1:]]))

sys.path.insert(0, HERE)
import benchkit  # noqa: E402
from benchkit import cli  # noqa: E402
import model_probes  # noqa: E402

SPEC = benchkit.load_spec(os.path.join(HERE, "bench_spec.py"))
REPO = benchkit.project_root(HERE)
PROJECT = os.path.dirname(os.path.dirname(HERE))            # prototype/yugodo
RUNS = os.path.join(PROJECT, "Benchmarks", "model", "runs")
COMPARE = os.path.join(PROJECT, "Benchmarks", "model", "compare")
EXE = ".exe" if os.name == "nt" else ""
RELEASE = os.path.join(PROJECT, "target", "release")
TOOLS = {"normal-audit": os.path.join(RELEASE, "normal-audit" + EXE),
         "rough-check": os.path.join(RELEASE, "rough-check" + EXE),
         "texel-audit": os.path.join(RELEASE, "texel-audit" + EXE),
         "contact_check": os.path.join(RELEASE, "examples", "contact_check" + EXE)}
MATERIALS = ["plain", "wood", "wood_dark", "fabric", "leather", "metal_brushed", "metal_painted", "concrete", "plaster",
             "marble", "plastic_glossy", "rubber", "glass_frosted", "carpet", "paper", "chrome", "metal_polished", "mirror",
             "glass_clear", "ceramic_glossy", "lacquer", "sheer"]


def sh(args, **kw):
    return subprocess.run(args, capture_output=True, text=True, encoding="utf-8", errors="replace", **kw)


def say(text):
    print(text, flush=True)


def sha256(path):
    with open(path, "rb") as f:
        return hashlib.sha256(f.read()).hexdigest()


def read_json(path):
    with open(path, encoding="utf-8") as f:
        return json.load(f)


def write_json(path, value):
    with open(path, "w", encoding="utf-8") as f:   # ASCII only, so any reader gets it right
        json.dump(value, f, ensure_ascii=True, indent=2)


def write_table(folder, name, rows, columns):
    """One of the run's raw tables: numbers only, `t_ms` is the row's number."""
    with open(os.path.join(folder, name + ".csv"), "w", newline="", encoding="ascii") as f:
        out = csv.writer(f)
        out.writerow(["t_ms", *columns])
        for i, row in enumerate(rows):
            out.writerow([i, *(_cell(row.get(c, "")) for c in columns)])
    return len(rows)


def _cell(v):
    if isinstance(v, float):
        return f"{v:.4f}".rstrip("0").rstrip(".") if v == v and abs(v) != float("inf") else ""
    return v


# MARK: the tools

def build():
    """Build the four checking tools (release). They are small; the engine library they
    link is the slow part and is shared with the normal build."""
    say("編驗證工具（normal-audit、rough-check、texel-audit、contact_check）…")
    done = subprocess.run(["cargo", "build", "--release", "--bin", "normal-audit", "--bin", "rough-check", "--bin", "texel-audit",
                           "--example", "contact_check"], cwd=PROJECT)
    if done.returncode:
        sys.exit("驗證工具編不過（工作區的程式現在編不起來）。等能編了再跑，或用 --no-build 沿用之前編好的。")
    return True


def tool_state():
    missing = [name for name, path in TOOLS.items() if not os.path.exists(path)]
    if missing:
        sys.exit("找不到編好的驗證工具：" + "、".join(missing) + "。先不要加 --no-build 跑一次，讓它編。")
    prints = {name: sha256(path) for name, path in TOOLS.items()}
    built_at = time.strftime("%Y-%m-%d %H:%M", time.localtime(max(os.path.getmtime(p) for p in TOOLS.values())))
    return prints, hashlib.sha256("".join(prints[n] for n in sorted(prints)).encode()).hexdigest()[:12], built_at


def material_code(name, materials):
    if name not in materials:
        materials.append(name)
    return materials.index(name)


def run_tools(folder, prop_id, contact_args, materials):
    """Run each tool on folder/model.json, keep its whole output in the folder, and turn
    it into table rows. Returns (tables, tools, facts)."""
    tables = {"normal": [], "surface": [], "rough": [], "texel": [], "contact": []}
    tools, facts, log = {}, {"ranges_unverified": True}, []

    def run(name, args, stdout_to=None):
        started = time.monotonic()
        done = sh([TOOLS[name], *args], cwd=folder)
        log.append(f"$ {name} {' '.join(args)}\n{done.stdout[-4000:]}\n{done.stderr[-2000:]}")
        if stdout_to:
            with open(os.path.join(folder, stdout_to), "w", encoding="utf-8") as f:
                f.write(done.stdout)
        tools[name] = {"exit": done.returncode, "seconds": round(time.monotonic() - started, 3), "ok": False}
        return done

    # normal-audit: a finding for each sharp edge, facet…, and one row for each material used.
    run("normal-audit", ["model.json", "--out", "."])
    try:
        audit = read_json(os.path.join(folder, "normal-audit.json"))
        for f in audit["findings"]:
            check = SPEC.NORMAL_CHECKS.index(f["check"]) if f["check"] in SPEC.NORMAL_CHECKS else -1
            tables["normal"].append({"check": check, "fail": int(f["severity"] == "fail"), "part": f["part"] if f["part"] is not None else -1})
        for m in audit["materials"]:
            slope_hi, wave_hi = m["real_slope"][1], m["real_wave_mm"][1]
            over = max(m["slope_deg"] / slope_hi if slope_hi else 0.0, m["wave_mm"] / wave_hi if wave_hi and wave_hi < 1e6 else 0.0)
            tables["surface"].append({"material": material_code(m["material"], materials), "parts": m["parts"], "ok": int(bool(m["ok"])),
                                      "slope_deg": m["slope_deg"], "slope_lo": m["real_slope"][0], "slope_hi": slope_hi,
                                      "wave_mm": m["wave_mm"], "wave_lo": m["real_wave_mm"][0],
                                      "wave_hi": wave_hi if wave_hi and wave_hi < 1e6 else "", "over_x": over})
        facts["parts_seen_by_tools"] = audit["parts"]
        tools["normal-audit"]["ok"] = True
    except (OSError, ValueError, KeyError, TypeError) as e:
        tools["normal-audit"]["error"] = str(e)

    # rough-check: text. "Error unlabelled: 105 (…)" then one line for each finding.
    done = run("rough-check", ["model.json", "--all"], "rough-check.txt")
    kind, error, seen = None, 0, False
    for line in done.stdout.splitlines():
        head = re.match(r"^(Error|Warn)\s+(\w+):\s+(\d+)", line)
        if head:
            kind, error, seen = head.group(2), int(head.group(1) == "Error"), True
            continue
        found = re.match(r"^\s+\S+ / .+ / part (\d+)", line)
        if found and kind:
            code = SPEC.ROUGH_KINDS.index(kind) if kind in SPEC.ROUGH_KINDS else SPEC.ROUGH_KINDS.index("other")
            tables["rough"].append({"kind": code, "error": error, "part": int(found.group(1))})
        if re.match(r"^\d+ features, \d+ findings", line):
            seen = True
        if line.startswith("grounds:"):
            facts["ranges_unverified"] = "UNVERIFIED" in line
    tools["rough-check"]["ok"] = seen
    if not seen:
        tools["rough-check"]["error"] = "讀不到它的摘要行"

    # texel-audit: one row for each material used.
    run("texel-audit", ["model.json", "--out", "."])
    try:
        audit = read_json(os.path.join(folder, "texel-audit.json"))
        for m in audit["materials"]:
            tables["texel"].append({"material": material_code(m["material"], materials), "parts": m["parts"], "texels_per_m": m["density_min"]})
        tools["texel-audit"]["ok"] = True
    except (OSError, ValueError, KeyError, TypeError) as e:
        tools["texel-audit"]["error"] = str(e)

    # contact_check: text. CLIPS #a … into #b … depth N mm / FLOATS #a … gap N mm, and a last line of counts.
    done = run("contact_check", ["model.json", prop_id, "--all", *contact_args], "contact-check.txt")
    for line in done.stdout.splitlines():
        clip = re.match(r"^CLIPS\s+#(\d+).*?into\s+#(\d+).*?depth\s+([\d.]+)\s*mm", line)
        if clip:
            a, b = int(clip.group(1)), int(clip.group(2))
            tables["contact"].append({"kind": SPEC.CONTACT_KINDS["CLIPS"], "a": a, "b": b, "pair": min(a, b) * 1000 + max(a, b), "mm": float(clip.group(3))})
            continue
        other = re.match(r"^(FLOATS|SINKS)\s+#(\d+)(?:.*?on\s+#(\d+))?.*?([\d.]+|inf)\s*mm", line)
        if other:
            a = int(other.group(2))
            b = int(other.group(3)) if other.group(3) else -1
            mm = other.group(4)
            tables["contact"].append({"kind": SPEC.CONTACT_KINDS[other.group(1)], "a": a, "b": b, "pair": a * 1000 + a,
                                      "mm": float(mm) if mm != "inf" else ""})
    last = re.search(r"clips=(\d+) floats=(\d+)", done.stdout)
    tools["contact_check"]["ok"] = bool(last)
    if last:
        facts["contact_said"] = {"clips": int(last.group(1)), "floats": int(last.group(2))}
    else:
        tools["contact_check"]["error"] = (done.stderr.strip().splitlines() or ["沒有最後的統計行"])[-1][:200]

    with open(os.path.join(folder, "console.log"), "w", encoding="utf-8") as f:
        f.write("\n".join(log))
    return tables, tools, facts


# MARK: one run

def subject(scenario, model_arg):
    """The model file to measure, and what its sidecar says about it."""
    path = os.path.abspath(model_arg) if model_arg else os.path.join(HERE, scenario["settings"]["model"])
    if not os.path.exists(path):
        sys.exit(f"找不到模型檔：{path}")
    side = os.path.splitext(path)[0] + ".bench.json"
    about = read_json(side) if os.path.exists(side) else {}
    feature = read_json(path)
    props = feature.get("props", [])
    prop_id = about.get("prop") or (props[0]["id"] if props else None)
    prop = next((p for p in props if p.get("id") == prop_id), None)
    if prop is None:
        sys.exit(f"{path} 裡沒有物件 {prop_id!r}（有：{', '.join(p.get('id', '?') for p in props)}）")
    return path, about, feature, prop


def run_once(name, args, batch, built, prints, fingerprint, built_at):
    scenario = SPEC.SCENARIOS[name]
    path, about, feature, prop = subject(scenario, args.model)
    label = about.get("label") or os.path.splitext(os.path.basename(path))[0]
    folder, started = benchkit.new_run_folder(RUNS, name)
    batch["first"] = batch["first"] or os.path.basename(folder)
    say(f"量「{scenario['title']}」的模型「{label}」：{len(prop.get('parts', []))} 個零件…")

    # The model as measured: the feature pack with only this object in it.
    write_json(os.path.join(folder, "model.json"), dict(feature, props=[prop]))
    sheet, sheet_meta = {}, {}
    ref_path = os.path.join(HERE, scenario["settings"].get("reference", "")) if scenario["settings"].get("reference") else ""
    if ref_path and os.path.exists(ref_path):
        shutil.copyfile(ref_path, os.path.join(folder, "reference.json"))
        sheet = read_json(ref_path)
        sheet_meta = {"file": os.path.relpath(ref_path, REPO).replace("\\", "/"), "sha256": sha256(ref_path)[:12],
                      "source": sheet.get("source", ""), "verified": bool(sheet.get("verified"))}

    materials = list(MATERIALS)
    contact_args = about.get("contact_args", ["--floor"])
    tables, tools, facts = run_tools(folder, prop["id"], contact_args, materials)
    mine, parts = model_probes.analyse(prop)
    for row, part in zip(mine["parts"], parts):
        row["material"] = material_code(part.material, materials)
    tables.update(mine)
    tables["reference"] = model_probes.measure_reference(parts, sheet) if sheet else []

    columns = {
        "parts": ["part", "shape", "primitive", "material", "labelled", "in_chain", "chain", "group", "main_group", "grounded",
                  "joined_to", "short_mm", "mid_mm", "long_mm", "vol_cm3", "section_mm2", "thick_mm", "carried_cm3", "strain"],
        "curves": ["chain", "parts", "length_mm", "turn_deg", "first_part", "last_part"],
        "groups": ["group", "parts", "main", "grounded", "vol_cm3", "first_part"],
        "normal": ["check", "fail", "part"],
        "surface": ["material", "parts", "ok", "slope_deg", "slope_lo", "slope_hi", "wave_mm", "wave_lo", "wave_hi", "over_x"],
        "rough": ["kind", "error", "part"],
        "texel": ["material", "parts", "texels_per_m"],
        "contact": ["kind", "a", "b", "pair", "mm"],
        "reference": ["item", "kind", "found", "ok", "value_mm", "lo_mm", "hi_mm"],
    }
    most = max(write_table(folder, table, tables[table], columns[table]) for table in columns)
    if most >= SPEC.MEASURE_S * 1000:
        sys.exit(f"一張表有 {most} 列，超過標準的量測範圍（{SPEC.MEASURE_S * 1000} 列）。這個標準一次量一個物件。")
    write_json(os.path.join(folder, "codes.json"), {
        "shape": model_probes.SHAPES, "material": materials, "normal.check": SPEC.NORMAL_CHECKS, "rough.kind": SPEC.ROUGH_KINDS,
        "contact.kind": {v: k for k, v in SPEC.CONTACT_KINDS.items()}, "reference.kind": {"1": "部位", "2": "尺寸"},
        "reference.item": [c.get("name", c["what"]) for c in sheet.get("components", [])] + [d.get("name", d["what"]) for d in sheet.get("dimensions", [])]})

    meta = {"trace_schema": benchkit.TRACE_SCHEMA, "scenario": name, "warmup_s": SPEC.WARMUP_S, "measure_s": SPEC.MEASURE_S,
            "measure_start_ms": 0, "measure_end_ms": SPEC.MEASURE_S * 1000,
            "app": {"name": label, "version": sha256(path)[:8]},
            "model": {"file": os.path.relpath(path, REPO).replace("\\", "/"), "sha256": sha256(path)[:12], "prop": prop["id"],
                      "parts": len(prop.get("parts", [])), "parts_seen_by_tools": facts.get("parts_seen_by_tools"),
                      "note": about.get("note", "")},
            "reference": sheet_meta, "contact_args": contact_args, "tools": tools, "tools_fingerprint": fingerprint,
            "tools_built_at": built_at, "built": built, "ranges_unverified": facts["ranges_unverified"],
            "contact_said": facts.get("contact_said", {}), "settings": {"touch_mm": model_probes.TOUCH_MM}}
    write_json(os.path.join(folder, "meta.json"), meta)

    extra = {"tools_sha256": prints, "repo_head": sh(["git", "-C", REPO, "rev-parse", "HEAD"]).stdout.strip()}
    if batch["of"] > 1:
        extra["batch"] = dict(batch)
    benchkit.write_host(folder, SPEC, name, started, **extra)   # no commit: what is measured is a model file, not this code
    cli.print_summary(*benchkit.write_run(folder, SPEC, REPO), SPEC)
    return folder


def main():
    parser = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    sub = parser.add_subparsers(dest="command", required=True)
    r = sub.add_parser("run", help="量一個模型")
    r.add_argument("scenario", choices=sorted(SPEC.SCENARIOS))
    r.add_argument("--model", help="同一種東西的另一個模型檔（預設：這個情境自己的）")
    r.add_argument("--repeat", type=int, default=1, help="跑幾次（同一個模型每次都一樣，3 次是為了證明這一點）")
    r.add_argument("--baseline", action="store_true", help="把這次（這幾次）設成之後比較的基準")
    r.add_argument("--no-build", action="store_true", help="不重新編驗證工具，沿用 target/release 裡編好的")
    cli.add_commands(sub)
    args = parser.parse_args()

    if args.command == "run":
        built = False if args.no_build else build()
        prints, fingerprint, built_at = tool_state()
        folders, batch = [], {"first": None, "n": 0, "of": args.repeat}
        for i in range(args.repeat):
            batch.update(n=i + 1)
            folders.append(run_once(args.scenario, args, batch, built, prints, fingerprint, built_at))
        if args.baseline:
            cli.mark_baseline(folders, SPEC)
        elif benchkit.baseline_for(RUNS, args.scenario):
            cli.compare(benchkit.baseline_for(RUNS, args.scenario), folders, SPEC, REPO, COMPARE)
    else:
        sys.exit(cli.run_command(args, SPEC, REPO, RUNS, COMPARE))


if __name__ == "__main__":
    main()
