"""A run's report in layers, shortest first, for a reader who may be an AI.

`digest` works the layers out once: the verdict, what stands out, the headline numbers,
each step in one line, where a step's time goes. The page draws its top and its folded
steps from it; `text` writes it as short Markdown (report.md beside the page, and what
`run` and `report` print); `explain` opens one number. So a person and an AI are told
the same thing, and each can go one layer further when they need to.

The text carries each number's key in brackets: the page keeps IDs out of sight, but a
reader that asks for more by command needs a name to ask with.
"""
import os

from . import core, words


def probe_sites(run, probe):
    """Where a probe is in the code (file:line), when it is in the program's code."""
    return [site for p in run["meta"].get("probes", []) if p["id"] == probe for site in p["sites"]]


def where_words(run, probe, w):
    sites = probe_sites(run, probe)
    return f"{probe} @ {', '.join(sites)}" if sites else str(probe or "")


def explain_command(spec, run_path, key=""):
    """The project's own command to open a number, made from its REPORT_COMMAND."""
    command = core.opt(spec, "REPORT_COMMAND", "python3 -I <bench.py> report {run}")
    command = command.replace(" report ", " explain ", 1) if " report " in command else "explain {run}"
    return (command.format(run=run_path) + " " + key).strip()


def digest(run, summary, spec, repo):
    """The report's layers as data: the same for the page, the text and the terminal."""
    w = words.of(spec)
    by_key = {m["key"]: m for m in spec.METRICS}
    values = summary["metrics"]
    refs = {}
    for step in spec.STEPS:
        for label, key, ref in step["facts"]:
            refs.setdefault(key, ref)
    scenario_key = summary["scenario"]
    scenario = spec.SCENARIOS.get(scenario_key, {})

    def number(key, label=None, ref=None):
        return {"key": key, "label": label or by_key[key]["name"], "value": core.fmt(values[key], by_key[key]),
                "size": core.size_words(values[key], ref, w)}

    steps, findings = [], []
    for i, step in enumerate(spec.STEPS):
        skipped = bool(step.get("skip") and step["skip"](scenario_key, scenario))
        shown = [] if skipped else [(label, key, ref) for label, key, ref in step["facts"] if values.get(key) is not None]
        over = False
        for label, key, ref in shown:
            if ref and ref[0] == "budget" and values[key] > ref[1]:
                over = True
                findings.append(w("dg_over", label=label, words=ref[2], value=core.fmt(values[key], by_key[key]), p=f"{100 * values[key] / ref[1]:.0f}"))
        parts = None
        b = None if skipped else summary["breakdowns"].get(step["title"])
        if b:
            unit = step["breakdown"].get("unit", "")
            items = [{"label": p["label"], "value": f"{p['mean']:.2f} {unit}".strip(), "share": p["mean"] / (b["total"] or 1),
                      "probe": p["probe"], "where": where_words(run, p["probe"], w), "other": bool(p.get("other"))}
                     for p in sorted(b["parts"], key=lambda p: -p["mean"])]
            parts = {"total": f"{b['total']:.2f} {unit}".strip(), "items": items}
            named = [p for p in items if not p["other"]]
            if len(named) > 1 and b["total"]:
                findings.append(w("dg_top_part", step=step["title"], part=named[0]["label"], value=named[0]["value"], p=f"{100 * named[0]['share']:.0f}"))
        steps.append({"n": i + 1, "title": step["title"], "cost": bool(step.get("cost")), "over": over,
                      "facts": [number(key, label, ref) for label, key, ref in shown], "parts": parts})

    git = run["host"].get("git", {})
    about = [w("dg_run_id", run=run["id"]), w("dg_seconds", s=f"{run['meta'].get('measure_s', 0):g}")]
    if git.get("sha") or git.get("subject"):
        about.append(w("dg_commit", sha=(git.get("sha") or "?")[:7], subject=core.commit_subject(run, repo, w)) + (w("dg_dirty") if git.get("dirty") else ""))
    elif core.subject(run, spec):
        about.append(w("measured_subject", subject=core.subject(run, spec)))
    return {
        "title": scenario.get("title", scenario_key), "when": core.when(run, w), "about": about,
        "run_path": os.path.relpath(run["folder"], repo), "report": core.report_name(spec),
        "valid": summary["valid"], "checks": len(summary["checks"]),
        "problems": [{"severity": c["severity"], "what": c["what"], "detail": c["detail"]} for c in summary["checks"] if not c["ok"]],
        "findings": findings,
        "headline": [number(key, ref=refs.get(key)) for key in core.opt(spec, "HEADLINE", [m["key"] for m in spec.METRICS[:6]]) if values.get(key) is not None],
        "steps": steps,
        "tables": sorted(name + ".csv" for name in run["tables"]),
    }


def text(d, spec):
    """The digest as short Markdown."""
    w = words.of(spec)
    sep, join = w("sep"), w("join")

    def line(n):
        return f"{n['label']} {n['value']}" + (w("dg_sized", size=n["size"]) if n["size"] else "") + f" [{n['key']}]"

    fails = [p for p in d["problems"] if p["severity"] == "fail"]
    out = [f"# {d['title']}{sep}{d['when']}", sep.join(d["about"]),
           w("dg_invalid", why=join.join(w("bad_item", what=p["what"], detail=p["detail"]) for p in fails)) if fails
           else w("dg_valid", ok=d["checks"] - len(d["problems"]), n=d["checks"]), ""]
    if d["findings"]:
        out += [w("dg_h_findings")] + [f"- {f}" for f in d["findings"]] + [""]
    out += [w("dg_h_numbers")] + [f"- {line(n)}" for n in d["headline"]] + ["", w("dg_h_steps")]
    for step in d["steps"]:
        facts = join.join(line(n) for n in step["facts"])
        out.append(w("dg_step", n=step["n"], title=step["title"], facts=facts) if facts else f"{step['n']}. {step['title']}")
        if step["parts"]:
            out.append("   " + w("dg_where", total=step["parts"]["total"]))
            out += [f"   - {p['label']} {p['value']}{sep}{100 * p['share']:.0f}%{sep}{p['where']}" for p in step["parts"]["items"]]
    out += ["", w("dg_h_watch")]
    out += [f"- {'✕' if p['severity'] == 'fail' else '!'} {w('bad_item', what=p['what'], detail=p['detail'])}" for p in d["problems"]] or [f"- {w('dg_none')}"]
    out += ["", w("dg_h_more"),
            "- " + w("dg_more_number", command=explain_command(spec, d["run_path"], w("dg_a_name"))),
            "- " + w("dg_more_all", command=explain_command(spec, d["run_path"])),
            "- " + w("dg_more_files", sep=sep, tables=", ".join(d["tables"]), report=d["report"]), ""]
    return "\n".join(out)


def numbers(summary, spec):
    """Every number of a run, one line each: its key, its name, its value."""
    lines = []
    for metric in spec.METRICS:
        if summary["metrics"].get(metric["key"]) is not None:
            lines.append(f"{metric['key']}  {metric['name']}  {core.fmt(summary['metrics'][metric['key']], metric)}")
    return "\n".join(lines)


def explain(run, summary, spec, key):
    """One number opened: what it is, how it is worked out, the rows it used, where it is
    measured, and how far it must move to count as a change."""
    w = words.of(spec)
    by_key = {m["key"]: m for m in spec.METRICS}
    if key not in by_key:
        raise SystemExit(w("ex_unknown", key=key, known=", ".join(by_key)))
    metric, value, trace = by_key[key], summary["metrics"].get(key), summary["trace"].get(key, {})
    probe = metric.get("probe")
    where = w("sep").join(x for x in (spec.PROBES.get(probe, ""), where_words(run, probe, w)) if x)
    way = w("lower_better" if metric.get("better") == "lower" else "higher_better") if metric.get("better") else w("ex_condition")
    tolerance = max(metric.get("tol_rel", 0) * abs(value or 0), metric.get("tol_abs", 0))
    return "\n".join([f"{metric['name']} [{key}] = {core.fmt(value, metric)}",
                      w("ex_line", what=w("what_it_is"), text=metric.get("explain", "")),
                      w("ex_line", what=w("how_worked_out"), text=metric.get("formula", "")),
                      w("ex_line", what=w("raw_data"), text=f"{metric.get('source', trace.get('file', ''))} {trace.get('rows', '')}".strip()),
                      w("ex_line", what=w("measured_at"), text=where),
                      w("ex_tol", way=way, tol=core.fmt(tolerance, metric)) if metric.get("better") else way])


def compare_text(result, spec, report, everything=False):
    """core.compare's result as short text: the verdict, then only what moved, worst
    first; with `everything`, every number."""
    w = words.of(spec)
    by_key = {m["key"]: m for m in spec.METRICS}
    label_a, label_b = result["labels"]
    na, nb = len(result["a"]), len(result["b"])
    out = ["# " + core.compare_title(result, spec) + (w("cmp_many", a=label_a, na=na, b=label_b, nb=nb) if na > 1 or nb > 1 else ""),
           w("cmp_ok", counts=core.result_words(result, spec)) if result["ok"] else w("cmp_no", why=w("join").join(result["why"]))]
    out += [w("cmp_left", label=label, run=run["id"]) for label, run in result["left_out"]]

    def line(row):
        metric = by_key[row["key"]]
        a, b = core.fmt(row["a"], metric), core.fmt(row["b"], metric)
        pair = w("cmp_versus", a=f"{label_a} {a}", b=f"{label_b} {b}") if result["versus"] else f"{a} → {b}"
        sites = probe_sites(result["b"][0][0], metric.get("probe"))
        return f"- {row['words']}{w('sep')}{row['label']} {pair} [{row['key']}]" + (f"{w('sep')}{metric['probe']} @ {', '.join(sites)}" if sites else "")

    rows = [row for step in result["steps"] for row in step["rows"]]
    moved = [row for cls in ("worse", "unsure", "better") for row in rows if row["cls"] == cls]
    out += [""] + ([line(row) for row in moved] or [w("cmp_none_moved")])
    rest = [row for row in rows if row["cls"] == "same"]
    if everything:
        out += ["", w("cmp_rest_all", n=len(rest))] + [line(row) for row in rest]
    elif rest:
        out += ["", w("cmp_rest", n=len(rest))]
    out += ["", w("cmp_at", path=report), ""]
    return "\n".join(out)
