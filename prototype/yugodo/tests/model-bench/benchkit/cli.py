"""The commands every benchmark shares (report, explain, compare, list, baseline, noise,
export) and what they print, so a project's runner only adds its own `run`.

What `run`, `report` and `compare` print is the report's short text (benchkit.digest): the
verdict, what stands out, each step in a line; `explain` opens one number further.

    sub = parser.add_subparsers(dest="command", required=True)
    cli.add_commands(sub)
    ...
    sys.exit(cli.run_command(args, spec, repo, runs_folder))
"""
import json
import os
import unicodedata

from . import core, digest, export, files, words


def pad(text, width, right=False):
    """Pads to a width on screen, where a Chinese character takes two columns."""
    text = str(text)
    used = sum(2 if unicodedata.east_asian_width(c) in "WF" else 1 for c in text)
    space = " " * max(width - used, 0)
    return space + text if right else text + space


def title_of(spec, scenario):
    return spec.SCENARIOS.get(scenario, {}).get("title", scenario)


# MARK: What each command prints

def print_summary(run, summary, spec):
    """The run's short text, as files.write_run just wrote it beside the page."""
    w = words.of(spec)
    with open(files.text_path(run, spec)) as f:
        print("\n" + f.read().rstrip())
    print("\n" + w("report_at", path=os.path.relpath(os.path.join(run["folder"], core.report_name(spec)))))


def print_list(runs, spec):
    w = words.of(spec)
    marked = {name for names in files.baselines(runs).values() for name in names} if os.path.isdir(runs) else set()
    for name in sorted(os.listdir(runs)) if os.path.isdir(runs) else []:
        path = os.path.join(runs, name, "summary.json")
        if not os.path.exists(path):
            continue
        s = json.load(open(path))
        batch = files.read_json(os.path.join(runs, name, "host.json")).get("batch")
        nth = w("nth_of", n=batch["n"], of=batch["of"]) if batch else ""
        print(f"{'✓' if s['valid'] else '✕'} {pad(name, 36)} {title_of(spec, s['scenario'])}{nth}{w('baseline_mark') if name in marked else ''}")


def print_compare(result, spec, path, everything=False):
    """The verdict and what moved, worst first; with `everything`, the numbers that didn't too."""
    print("\n" + digest.compare_text(result, spec, os.path.relpath(path), everything).rstrip())


def print_noise(folders, spec):
    """How far apart repeated runs of the same code are, next to each number's tolerance."""
    w = words.of(spec)
    runs = [core.load_run(folder) for folder in folders]
    sides = [(run, core.summarize(run, spec)) for run in runs]
    good = [(run, s) for run, s in sides if s["valid"]]
    if len(good) < 2:
        raise SystemExit(w("noise_need", n=len(sides), good=len(good)))
    print("\n" + w("noise_head", title=title_of(spec, good[0][1]["scenario"]), n=len(good)))
    if len(core.unique((run["host"].get("git", {}).get("sha"), run["host"].get("git", {}).get("patch_sha256")) for run, s in good)) > 1:
        print(w("noise_versions"))
    print(f"    {pad(w('item'), 30)} {pad(w('col_middle'), 16, right=True)} {pad(w('col_spread'), 16, right=True)} {pad(w('col_tolerance'), 16, right=True)}")
    small = 0
    for metric in spec.METRICS:
        values = [s["metrics"].get(metric["key"]) for run, s in good]
        values = [v for v in values if v is not None]
        if not metric.get("better") or len(values) < 2:
            continue
        middle, spread = core.percentile(values, 50), max(values) - min(values)
        tolerance = max(metric.get("tol_rel", 0) * abs(middle), metric.get("tol_abs", 0))
        small += spread > tolerance
        print(f"    {pad(metric['name'], 30)} {pad(core.fmt(middle, metric), 16, right=True)} {pad(core.fmt(spread, metric), 16, right=True)} "
              f"{pad(core.fmt(tolerance, metric), 16, right=True)}   {w('noise_small') if spread > tolerance else '✓'}")
    print("\n" + (w("noise_sum_small", n=small) if small else w("noise_sum_ok")) + w("noise_tail"))
    return small


# MARK: The commands

def compare(before, after, spec, repo, out, everything=False):
    """Writes the page, prints the result; returns (comparable, anything got worse)."""
    path, result = files.compare_runs(before, after, spec, out, repo)
    print_compare(result, spec, path, everything)
    return result["ok"], result["counts"]["worse"] > 0


def mark_baseline(folders, spec):
    w = words.of(spec)
    good = [f for f in folders if files.read_json(os.path.join(f, "summary.json")).get("valid")]
    if not good:
        raise SystemExit(w("baseline_bad"))
    scenario = files.set_baseline(good)
    print(w("baseline_set", title=title_of(spec, scenario), runs=w("list_sep").join(os.path.basename(f) for f in good)))


def sides(args, runs, spec=None):
    """The two sides `compare` was asked for, as lists of run folders."""
    w = words.of(spec)
    if args.before or args.after:
        if not (args.before and args.after) or args.runs:
            raise SystemExit(w("sides_both"))
        return args.before, args.after
    if len(args.runs) == 2:
        return files.repeats(args.runs[0]), files.repeats(args.runs[1])
    if len(args.runs) > 2:
        raise SystemExit(w("sides_many"))
    if args.runs:
        after = files.repeats(args.runs[0])
        runs = os.path.dirname(after[0])
    else:
        latest = files.newest(runs) if runs and os.path.isdir(runs) else None
        if not latest:
            raise SystemExit(w("sides_no_new"))
        after = files.repeats(latest)
    scenario = files.read_json(os.path.join(after[0], "meta.json")).get("scenario")
    before = files.baseline_for(runs, scenario)
    if not before:
        raise SystemExit(w("sides_no_baseline", scenario=scenario))
    return before, after


def export_command(args, spec, repo, out):
    """A Markdown table and chart pictures for a README: of one run (or batch), or of two sides."""
    w = words.of(spec)
    if args.before and args.after and not args.runs:
        before, after = args.before, args.after
    elif len(args.runs) == 2 and not (args.before or args.after):
        before, after = files.repeats(args.runs[0]), files.repeats(args.runs[1])
    elif len(args.runs) == 1 and not (args.before or args.after):
        before, after = None, files.repeats(args.runs[0])
    else:
        raise SystemExit(w("export_usage"))
    out = out or os.path.join(os.path.dirname(os.path.dirname(os.path.abspath(after[0]))), "export")
    if before:
        path, charts, result = export.export_compare(before, after, spec, out, repo)
    else:
        path, charts = export.export_side(after, spec, out, repo)
    print(w("export_at", path=os.path.relpath(path), n=charts))


def add_commands(sub):
    sub.add_parser("report", help="從原始資料重新產生一次執行的報表，並印出精簡的文字版").add_argument("run")
    e = sub.add_parser("explain", help="展開一個數字：怎麼算、用了哪些列、在哪裡量的；不給名字就列出每一個數字")
    e.add_argument("run")
    e.add_argument("key", nargs="?", help="數字的名字（文字版方括號裡的那個）")
    c = sub.add_parser("compare", help="比較兩邊：<之前> <之後>，或兩個要互比的對象；只給一次就和基準比；都不給就拿最新的一次和基準比")
    x = sub.add_parser("export", help="給 README 用的 Markdown 摘要表和圖（SVG）：一次執行，或兩邊 <A> <B>")
    for p in (c, x):
        p.add_argument("runs", nargs="*", help="同一批 --repeat 的其他幾次會自動算進來")
        p.add_argument("--before", nargs="+", help="自己列出第一邊（「之前」）的每一次")
        p.add_argument("--after", nargs="+", help="自己列出第二邊（「之後」）的每一次")
    c.add_argument("--out", help="比較報表放哪裡（預設：runs 資料夾旁邊的 compare/）")
    c.add_argument("--strict", action="store_true", help="不能比較或有項目變差時，結束碼為 1")
    c.add_argument("--all", action="store_true", help="差不多的項目也列出來（預設只列有變的）")
    x.add_argument("--out", help="摘要和圖放哪裡（預設：runs 資料夾旁邊的 export/）")
    sub.add_parser("list", help="列出所有執行").add_argument("folder", nargs="?")
    sub.add_parser("baseline", help="把一次執行（和同一批的其他幾次）設成基準；不給就列出現在的基準").add_argument("run", nargs="?")
    sub.add_parser("noise", help="同樣的程式重複跑的幾次之間差多少，和容許範圍對照").add_argument("runs", nargs="+")


def run_command(args, spec, repo=None, runs=None, compare_dir=None):
    """Runs one of add_commands' commands; returns the exit code."""
    w = words.of(spec)
    if args.command == "report":
        print_summary(*files.write_run(args.run, spec, repo), spec)
    elif args.command == "compare":
        before, after = sides(args, runs, spec)
        out = args.out or compare_dir or os.path.join(os.path.dirname(os.path.dirname(os.path.abspath(after[0]))), "compare")
        ok, worse = compare(before, after, spec, repo, out, args.all)
        return 1 if args.strict and (worse or not ok) else 0
    elif args.command == "explain":
        run = core.load_run(args.run)
        summary = core.summarize(run, spec)
        print(digest.explain(run, summary, spec, args.key) if args.key else digest.numbers(summary, spec))
    elif args.command == "export":
        export_command(args, spec, repo, args.out or (os.path.join(os.path.dirname(compare_dir), "export") if compare_dir else None))
    elif args.command == "list":
        print_list(args.folder or runs or ".", spec)
    elif args.command == "baseline":
        if args.run:
            mark_baseline(files.repeats(args.run), spec)
        else:
            marked = files.baselines(runs) if runs else {}
            for scenario, names in sorted(marked.items()):
                print(w("baseline_line", title=title_of(spec, scenario), runs=w("list_sep").join(names)))
            if not marked:
                print(w("baseline_none"))
    elif args.command == "noise":
        print_noise(files.repeats(args.runs[0]) if len(args.runs) == 1 else args.runs, spec)
    return 0
