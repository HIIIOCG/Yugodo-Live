"""Reading a run and working out its numbers, by the project's spec.

Nothing here measures anything. Every number comes from the files in the run's folder
and the rules in the project's bench_spec.py, so a report can be made again from the
same run at any time and comes out the same.
"""
import bisect
import csv
import hashlib
import importlib.util
import json
import math
import os
import subprocess

from .words import of as words_of

TRACE_SCHEMA = "bench.trace/1"
VERSION = "1.3.0"


# MARK: The spec

def load_spec(path):
    """The project's bench_spec.py, as a module."""
    path = os.path.abspath(path)
    module = importlib.util.spec_from_file_location("bench_spec", path)
    spec = importlib.util.module_from_spec(module)
    module.loader.exec_module(spec)
    spec.__path_on_disk__ = path
    for name in ("SPEC_VERSION", "SCENARIOS", "PROBES", "METRICS", "STEPS"):
        if not hasattr(spec, name):
            raise SystemExit(words_of(spec)("spec_missing", path=path, name=name))
    check_spec(spec)
    return spec


KINDS = ("rate", "share", "percentile", "mean", "max", "min", "sum_rate", "expr_percentile", "gap_percentile", "gap_share",
         "counter_rate", "counter_per_row", "sample_max", "custom")


def check_spec(spec):
    """Every name the spec points at exists, so a typo stops here with its place named,
    and not as a number quietly missing from the report."""
    w = words_of(spec)
    problems = []
    keys = [m.get("key") for m in spec.METRICS]
    known = set(keys)
    for key in sorted({k for k in keys if keys.count(k) > 1}, key=str):
        problems.append(w("spec_dup", key=key))
    for m in spec.METRICS:
        kind = (m.get("calc") or {}).get("kind")
        if kind not in KINDS:
            problems.append(w("spec_kind", key=m.get("key"), kind=kind))
        if m.get("probe") and m["probe"] not in spec.PROBES:
            problems.append(w("spec_probe", key=m.get("key"), probe=m["probe"]))
    for step in spec.STEPS:
        where = w("spec_step", title=step.get("title"))
        for label, key, _ in step.get("facts", []):
            if key not in known:
                problems.append(w("spec_fact", where=where, label=label, key=key))
        b = step.get("breakdown") or {}
        for part in b.get("parts", []):
            if part.get("probe") not in spec.PROBES:
                problems.append(w("spec_part_probe", where=where, label=part.get("label"), probe=part.get("probe")))
            for key in part.get("metrics", []):
                if key not in known:
                    problems.append(w("spec_part_metric", where=where, label=part.get("label"), key=key))
        if b and b.get("total_probe") not in spec.PROBES:
            problems.append(w("spec_total_probe", where=where, probe=b.get("total_probe")))
    for key in opt(spec, "HEADLINE", []):
        if key not in known:
            problems.append(w("spec_headline", key=key))
    if problems:
        raise SystemExit(w("spec_problems", path=spec.__path_on_disk__, n=len(problems)) + "\n  " + "\n  ".join(problems))


def report_name(spec):
    """A run's report file: report.html, or report.en.html for a spec in English, so both
    languages' reports of one run can sit side by side."""
    return f"report{words_of(spec).suffix}.html"


def spec_hash(spec):
    return hashlib.sha256(open(spec.__path_on_disk__, "rb").read()).hexdigest()[:12]


def opt(spec, name, default):
    return getattr(spec, name, default)


# MARK: Reading a run

def read_csv(path):
    """Rows as dicts of floats (None where a cell isn't a number), each with `_line`:
    its line number in the file, so every number can say which lines it used."""
    if not os.path.exists(path):
        return []
    with open(path, newline="") as f:
        reader = csv.reader(f)
        header = next(reader, None)
        if not header:
            return []
        rows = []
        for n, values in enumerate(reader, start=2):
            row = dict.fromkeys(header)  # a short line still has every column, as missing
            for k, v in zip(header, values):
                try:
                    row[k] = float(v)
                except ValueError:
                    row[k] = None
            row["_line"] = n
            rows.append(row)
        return rows


def load_run(folder):
    folder = os.path.abspath(folder)

    def js(name):
        p = os.path.join(folder, name)
        return json.load(open(p)) if os.path.exists(p) else {}

    tables = {}
    for name in sorted(os.listdir(folder)):
        if name.endswith(".csv"):
            tables[name[:-4]] = read_csv(os.path.join(folder, name))
    return {"folder": folder, "id": os.path.basename(folder), "meta": js("meta.json"), "host": js("host.json"), "tables": tables}


def percentile(values, p):
    """Linear interpolation between closest ranks (numpy's default)."""
    if not values:
        return None
    s = sorted(values)
    k = (len(s) - 1) * p / 100
    lo, hi = math.floor(k), math.ceil(k)
    return s[lo] + (s[hi] - s[lo]) * (k - lo)


def lines(rows, w=None):
    w = w or words_of()
    return w("lines", a=rows[0]["_line"], b=rows[-1]["_line"], n=len(rows)) if rows else w("no_rows")


OPS = {"==": lambda a, b: a == b, "!=": lambda a, b: a != b, ">": lambda a, b: a is not None and a > b,
       ">=": lambda a, b: a is not None and a >= b, "<": lambda a, b: a is not None and a < b,
       "<=": lambda a, b: a is not None and a <= b}


def matches(row, where):
    if not where:
        return True
    column, op, value = where
    return OPS[op](row.get(column), value)


# MARK: The numbers

class Context:
    """One run seen through the spec: the measuring window and its rows, table by table."""

    def __init__(self, run, spec):
        self.run, self.spec = run, spec
        meta = run["meta"]
        self.start, self.end = meta.get("measure_start_ms", 0), meta.get("measure_end_ms", 0)
        self.seconds = max((self.end - self.start) / 1000, 1e-9)
        self.scenario = spec.SCENARIOS.get(meta.get("scenario"), {})

    def table(self, name):
        return self.run["tables"].get(name, [])

    def window(self, name, where=None):
        """Rows timed inside the measuring window (`start ≤ t_ms < end`)."""
        return [r for r in self.table(name) if r.get("t_ms") is not None and self.start <= r["t_ms"] < self.end and matches(r, where)]

    def samples(self, name):
        """For tables sampled now and then (counters): the samples inside the window, or
        the whole table when fewer than two fall inside."""
        inside = [r for r in self.table(name) if r.get("t_ms") is not None and self.start <= r["t_ms"] <= self.end]
        return inside if len(inside) >= 2 else self.table(name)

    def need(self, table, column, who):
        """Stop, saying what is missing, when the spec asks a table for a column it doesn't have."""
        rows = self.table(table)
        if table and column and rows and column not in rows[0]:
            w = words_of(self.spec)
            have = w("list_sep").join(k for k in rows[0] if k != "_line")
            raise SystemExit(w("need", table=table, column=column, who=who, have=have))


def compute(metric, ctx):
    """(value, rows used, file) for one metric."""
    calc = metric["calc"]
    kind = calc["kind"]
    table = calc.get("table")
    file = f"{table}.csv" if table else ""
    scale = calc.get("scale", 1)
    for column in (calc.get("column"), (calc.get("where") or [None])[0]):
        ctx.need(table, column, words_of(ctx.spec)("who_metric", key=metric["key"]))
    if kind == "custom":
        value, rows, file = calc["fn"](ctx)
        return value, rows, file
    if kind in ("rate", "share", "percentile", "mean", "max", "min", "sum_rate", "expr_percentile", "gap_percentile", "gap_share"):
        rows = ctx.window(table, calc.get("where") if kind != "share" else None)
        if kind == "rate":
            return len(rows) / ctx.seconds * scale, rows, file
        if kind == "share":
            return (100 * sum(1 for r in rows if matches(r, calc["where"])) / len(rows) if rows else None), rows, file
        if kind == "sum_rate":
            return sum(r[calc["column"]] or 0 for r in rows) / ctx.seconds * scale, rows, file
        if kind in ("gap_percentile", "gap_share"):
            gaps = [b["t_ms"] - a["t_ms"] for a, b in zip(rows, rows[1:])]
            if kind == "gap_percentile":
                v = percentile(gaps, calc["p"])
                return (v * scale if v is not None else None), rows, file
            return (100 * sum(g > calc["over"] for g in gaps) / len(gaps) if gaps else None), rows, file
        if kind == "expr_percentile":
            values = [calc["expr"](r) for r in rows]
        else:
            values = [r[calc["column"]] * scale for r in rows if r.get(calc["column"]) is not None]
        if kind in ("percentile", "expr_percentile"):
            return percentile(values, calc["p"]), rows, file
        if not values:
            return None, rows, file
        return {"mean": sum(values) / len(values), "max": max(values), "min": min(values)}[kind], rows, file
    if kind in ("counter_rate", "counter_per_row"):
        # Counters only ever grow: the change from the first sample in the window to the last.
        rows = ctx.samples(table)
        if len(rows) < 2 or rows[-1]["t_ms"] <= rows[0]["t_ms"]:
            return None, rows, file
        a, b = rows[0], rows[-1]
        change = (b[calc["column"]] or 0) - (a[calc["column"]] or 0)
        if kind == "counter_rate":
            return change / (b["t_ms"] - a["t_ms"]) * 1000 * scale, rows, file
        per = sum(1 for r in ctx.table(calc["per"]) if r.get("t_ms") is not None and a["t_ms"] <= r["t_ms"] < b["t_ms"]) or 1
        return change / per * scale, rows, f"{file} ＋ {calc['per']}.csv"
    if kind == "sample_max":
        rows = ctx.samples(table)
        values = [r[calc["column"]] * scale for r in rows if r.get(calc["column"]) is not None]
        return (max(values) if values else None), rows, file
    raise SystemExit(words_of(ctx.spec)("unknown_kind", kind=kind, key=metric["key"]))


def builtin_checks(ctx, values):
    run, spec = ctx.run, ctx.spec
    meta, git = run["meta"], run["host"].get("git", {})
    w = words_of(spec)
    planned = meta.get("measure_s", -1)
    last = max((r["t_ms"] for t in run["tables"].values() for r in t[-1:] if r.get("t_ms") is not None), default=0)
    checks = [
        (w("check_format"), "fail", meta.get("trace_schema") == opt(spec, "TRACE_SCHEMA", TRACE_SCHEMA), meta.get("trace_schema", w("no_meta"))),
        (w("check_window"),
         "fail", "error" not in meta and abs(ctx.seconds - planned) < 1 and last >= ctx.end - 1000,
         meta.get("error", w("measured_for", s=ctx.seconds))),
    ]
    if git.get("sha"):  # a program measured from outside isn't built from this repository: no commit to check
        checks.append((w("check_commit"), "warn", not git.get("dirty"), w("dirty") if git.get("dirty") else w("clean")))
    return checks


def summarize(run, spec):
    ctx = Context(run, spec)
    w = words_of(spec)
    values, trace = {}, {}
    for metric in spec.METRICS:
        if metric.get("when") and not metric["when"](ctx):
            values[metric["key"]] = None
            continue
        value, rows, file = compute(metric, ctx)
        values[metric["key"]] = value
        trace[metric["key"]] = {"file": file, "rows": lines(rows, w)}

    checks = []
    for what, severity, ok, detail in builtin_checks(ctx, values):
        checks.append({"what": what, "severity": severity, "ok": bool(ok), "detail": str(detail)})
    for c in opt(spec, "CHECKS", []):
        ok, detail = c["fn"](ctx, values)
        checks.append({"what": c["what"], "severity": c.get("severity", "fail"), "ok": bool(ok), "detail": str(detail)})

    return {
        "spec": spec.SPEC_VERSION,
        "spec_sha256": spec_hash(spec),
        "trace_schema": TRACE_SCHEMA,
        "benchkit": VERSION,
        "run": run["id"],
        "scenario": run["meta"].get("scenario"),
        "valid": all(c["ok"] for c in checks if c["severity"] == "fail"),
        "checks": checks,
        "window": {"start_ms": ctx.start, "end_ms": ctx.end, "seconds": ctx.seconds},
        "metrics": values,
        "trace": trace,
        "breakdowns": breakdowns(ctx),
        "series": series(ctx),
    }


def breakdowns(ctx):
    """For each step with a breakdown: the mean of each part per row, and what is left."""
    out = {}
    w = words_of(ctx.spec)
    for step in ctx.spec.STEPS:
        b = step.get("breakdown")
        if not b:
            continue
        rows = ctx.window(b["table"])
        for column in [b["total_column"]] + [part["column"] for part in b["parts"]]:
            ctx.need(b["table"], column, w("who_breakdown", title=step["title"]))
        scale = b.get("scale", 1)
        parts = []
        for part in b["parts"]:
            mean = sum(r[part["column"]] or 0 for r in rows) * scale / len(rows) if rows else 0
            parts.append({**{k: v for k, v in part.items() if k != "fn"}, "mean": mean})
        total = sum(r[b["total_column"]] or 0 for r in rows) * scale / len(rows) if rows else 0
        parts.append({"label": b.get("other_label", w("other")), "column": w("rest_column", column=b["total_column"]),
                      "probe": b["total_probe"], "mean": max(total - sum(p["mean"] for p in parts), 0), "other": True})
        out[step["title"]] = {"total": total, "parts": parts, "rows": lines(rows, w), "file": f"{b['table']}.csv"}
    return out


def series(ctx):
    """Per-second points for the charts, x in seconds from the start of the window."""
    out = []
    for chart in opt(ctx.spec, "CHARTS", []):
        lines_ = []
        for s in chart["series"]:
            agg, scale = s.get("agg", "count"), s.get("scale", 1)
            for column in (s.get("column"), (s.get("where") or [None])[0]):
                ctx.need(s["table"], column, words_of(ctx.spec)("who_chart", title=chart["title"]))
            points = []
            if agg == "counter_rate":
                rows = ctx.table(s["table"])
                for a, b in zip(rows, rows[1:]):
                    if b["t_ms"] < ctx.start or a["t_ms"] > ctx.end or b["t_ms"] <= a["t_ms"]:
                        continue
                    x = ((a["t_ms"] + b["t_ms"]) / 2 - ctx.start) / 1000
                    points.append([round(x, 3), ((b[s["column"]] or 0) - (a[s["column"]] or 0)) / (b["t_ms"] - a["t_ms"]) * 1000 * scale])
            elif agg == "value":
                for r in ctx.samples(s["table"]):
                    points.append([round((r["t_ms"] - ctx.start) / 1000, 3), (r[s["column"]] or 0) * scale])
            else:
                buckets = {}
                for r in ctx.window(s["table"], s.get("where")):
                    buckets.setdefault(int((r["t_ms"] - ctx.start) // 1000), []).append(r.get(s.get("column")) or 0)
                for second, v in sorted(buckets.items()):
                    y = len(v) if agg == "count" else percentile(v, float(agg[1:])) * scale if agg.startswith("p") else sum(v) / len(v) * scale
                    points.append([second + 0.5, y])
            lines_.append({"name": s["name"], "points": points})
        out.append({**{k: v for k, v in chart.items() if k != "series"}, "series": lines_})
    return out


# MARK: Describing a run in words

def fmt(value, metric):
    if value is None:
        return "—"
    if metric.get("format"):
        return metric["format"](value)
    digits = metric.get("digits", 2)
    number = f"{value:,.{digits}f}" if digits else f"{value:,.0f}"
    unit = metric.get("unit", "")
    return number + ("" if unit in ("%", "") else " ") + unit


def size_words(value, ref, w=None):
    """What a number is held against, in words: out of a most, a share of a budget, or
    how many of some unit it comes to. `ref` is a fact's scale, or None."""
    if not ref or value is None:
        return ""
    w = w or words_of()
    kind, target, said = ref
    if kind == "times":
        return w("about_times", n=f"{value / target:.1f}", words=said)
    return w("of_budget", words=said, p=f"{100 * value / target:.0f}") if kind == "budget" else said


def commit_subject(run, repo, w=None):
    w = w or words_of()
    git = run["host"].get("git", {})
    if git.get("subject"):
        return git["subject"]
    if not git.get("sha"):
        return w("unknown")
    out = subprocess.run(["git", "-C", repo, "log", "-1", "--format=%s", git["sha"]], capture_output=True, text=True).stdout.strip()
    return out or w("commit_missing")


def subject(run, spec):
    """What was measured, as the user would name it: the spec's describe_subject, else the
    app's name and version from meta.json; None when the run doesn't say."""
    if hasattr(spec, "describe_subject"):
        return spec.describe_subject(run)
    app = run["meta"].get("app", {})
    return " ".join(str(v) for v in (app.get("name"), app.get("version")) if v) if app.get("name") else None


def when(run, w=None):
    w = w or words_of()
    started = run["host"].get("started", "")
    try:
        date, time_ = started.split(" ")
        y, m, d = date.split("-")
        return w("date", y=int(y), m=w("months").split()[int(m) - 1], d=int(d), t=time_[:5])
    except (ValueError, IndexError):
        return started or "?"


def unique(values):
    out = []
    for v in values:
        if v not in out:
            out.append(v)
    return out


def comparable(a, b, spec):
    """What must be the same in every run of both sides (each a list of (run, summary))
    before their numbers are set against each other."""
    # The version each run was measured under (host.json). The summaries were both just
    # worked out by today's spec, so their version is always the same and says nothing.
    w = words_of(spec)
    rules = [(w("gate_spec"), lambda r, s: r["host"].get("spec", w("not_recorded"))),
             (w("gate_scenario"), lambda r, s: spec.SCENARIOS.get(s["scenario"], {}).get("title", s["scenario"]))]
    rules += [(c["what"], lambda r, s, fn=c["fn"]: fn(r)) for c in opt(spec, "COMPARABLE", [])]
    out = []
    for what, fn in rules:
        va, vb = unique(fn(r, s) for r, s in a), unique(fn(r, s) for r, s in b)
        out.append({"what": what, "a": w("list_sep").join(str(v) for v in va), "b": w("list_sep").join(str(v) for v in vb), "ok": len(unique(va + vb)) == 1})
    return out


def change(metric, base, cand, w=None, versus=False):
    """(class, words) for how a number moved, by the spec's tolerance for it; or, with
    `versus`, how one product's number stands against another's."""
    w = w or words_of()
    if base is None or cand is None:
        return "same", "—"
    if not metric.get("better"):
        return "same", w("condition")
    delta = cand - base
    tol = max(metric.get("tol_rel", 0) * abs(base), metric.get("tol_abs", 0))
    if metric.get("unit") == "%":  # 2% → 3% is one point more, not "50% worse"
        size = w("points", n=f"{abs(delta):.{metric.get('digits', 2)}f}")
    else:
        size = f"{abs(delta) / abs(base) * 100:.0f}%" if base else f"{abs(delta):.{metric.get('digits', 2)}f} {metric.get('unit', '')}"
    if abs(delta) <= tol:
        return "same", w("same")
    improved = delta < 0 if metric["better"] == "lower" else delta > 0
    which = ("vs_" if versus else "") + ("better" if improved else "worse")
    return ("better" if improved else "worse"), w(which, size=size)


def change_between(metric, before, after, w=None, versus=False):
    """(class, words, before's value, after's value) for a number measured one or more
    times on each side. A side's value is the median of its runs. A change counts when
    the medians differ by more than the tolerance and no run of one side reaches into
    the other side's runs; when they overlap, it is "unsure"."""
    before, after = [v for v in before if v is not None], [v for v in after if v is not None]
    base, cand = percentile(before, 50), percentile(after, 50)
    w = w or words_of()
    cls, words = change(metric, base, cand, w, versus)
    if cls in ("better", "worse"):
        apart = max(after) < min(before) if cand < base else min(after) > max(before)
        if not apart:
            cls, words = "unsure", w("unsure")
    return cls, words, base, cand


def story_numbers(spec):
    """(step title, [(label, metric key)]) for every number the story shows, in order."""
    w = words_of(spec)
    for step in spec.STEPS:
        facts = [(label, key) for label, key, _ in step["facts"]]
        for part in (step.get("breakdown") or {}).get("parts", []):
            for words, key in zip(part.get("metric_words", [w("typical"), w("slowest5")]), part.get("metrics", [])):
                facts.append((w("paren", label=part["label"], words=words), key))
        yield step["title"], facts


def compare(before, after, spec):
    """How `after` stands against `before`. Each side is a list of (run, summary): one
    run, or repeats of the same thing. Runs that failed their own checks are left out
    (and listed) as long as the side has a run that passed.

    When the spec has describe_subject and the two sides are different things (two
    products, two versions), it is a comparison of one against the other and not of
    before and after: the sides are called by their names, and a number is better or
    worse, not improved or regressed (`versus` in the result)."""
    w = words_of(spec)
    passed = [[x for x in side if x[1]["valid"]] for side in (before, after)]
    a, b = passed[0] or before, passed[1] or after
    names = [unique(subject(r, spec) for r, s in side) for side in (a, b)]
    versus = hasattr(spec, "describe_subject") and names[0] != names[1]
    labels = [str(names[0][0]), str(names[1][0])] if versus else [w("before"), w("after")]
    gates = comparable(a, b, spec)
    why = [w("differs", what=g["what"], a=g["a"], b=g["b"]) for g in gates if not g["ok"]]
    why += [w("no_good_runs", label=label) for label, side in zip(labels, passed) if not side]
    if versus:
        why += [w("mixed", label=label, names=w("list_sep").join(str(n) for n in side)) for label, side in zip(labels, names) if len(side) > 1]
    left_out = [(label, r) for label, side, ok in zip(labels, (before, after), passed) if ok for r, s in side if not s["valid"]]

    by_key = {m["key"]: m for m in spec.METRICS}
    counts = {"better": 0, "worse": 0, "same": 0, "unsure": 0}
    steps = []
    for title, facts in story_numbers(spec):
        rows = []
        for label, key in facts:
            metric = by_key[key]
            each = [[s["metrics"].get(key) for r, s in side] for side in (a, b)]
            cls, words, va, vb = change_between(metric, each[0], each[1], w, versus)
            if va is None and vb is None:
                continue
            judged = bool(metric.get("better")) and va is not None and vb is not None
            if judged:
                counts[cls] += 1
            spans = [(min(v), max(v)) if len(v) > 1 else None for v in ([x for x in side if x is not None] for side in each)]
            rows.append({"label": label, "key": key, "a": va, "b": vb, "a_range": spans[0], "b_range": spans[1],
                         "cls": cls, "words": words, "judged": judged})
        steps.append({"title": title, "rows": rows})
    return {"scenario": b[0][1]["scenario"], "ok": not why, "why": why, "gates": gates, "left_out": left_out,
            "a": a, "b": b, "steps": steps, "counts": counts, "versus": versus, "labels": labels}


def counts_words(counts, w=None, versus=False, b=""):
    """How many numbers went each way; with `versus`, for the side called `b` against the other."""
    w = w or words_of()
    words = w("vs_counts" if versus else "counts", b=b, **{k: counts[k] for k in ("better", "worse", "same")})
    return words + (w("counts_unsure", unsure=counts["unsure"]) if counts["unsure"] else "")


def compare_title(result, spec):
    """"<scenario>: before and after", or "<scenario>: A vs B" for two different things."""
    w = words_of(spec)
    a, b = result["labels"]
    title = spec.SCENARIOS.get(result["scenario"], {}).get("title", result["scenario"])
    return w("cmp_title", title=title, what=w("cmp_versus", a=a, b=b) if result["versus"] else w("cmp_change"))


def result_words(result, spec):
    """counts_words for core.compare's result."""
    return counts_words(result["counts"], words_of(spec), result["versus"], result["labels"][1])


# MARK: Small helpers for specs

def match_by_time(sent, received, tolerance):
    """How many of the `sent` times have a `received` time within `tolerance`."""
    times = sorted(received)
    got = 0
    for t in sent:
        i = bisect.bisect_left(times, t - tolerance)
        if i < len(times) and times[i] <= t + tolerance:
            got += 1
    return got
