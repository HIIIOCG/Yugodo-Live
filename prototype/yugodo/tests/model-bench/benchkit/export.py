"""A run, or two sides set against each other, as files a README can show: a Markdown
table of the story's numbers and each chart as an SVG picture. A repository page shows
neither HTML nor scripts, so the report itself can only be linked to (GitHub Pages, any
static host); this is the short form that sits in the README above that link.
"""
import html
import math
import os
import unicodedata

from . import core, files, words

W, H, LEFT, RIGHT, TOP, BOTTOM = 480, 236, 44, 12, 56, 26
STYLE = """<style>
.ink{fill:#1d1d1f}.ink2{fill:#6c6c70}.grid{stroke:#e5e5ea}.ref{stroke:#8e8e93}
.s1{stroke:#007aff}.s2{stroke:#ff9500}.f1{fill:#007aff}.f2{fill:#ff9500}
@media (prefers-color-scheme:dark){.ink{fill:#f5f5f7}.ink2{fill:#aeaeb2}.grid{stroke:#38383a}
.s1{stroke:#0a84ff}.s2{stroke:#ff9f0a}.f1{fill:#0a84ff}.f2{fill:#ff9f0a}}
</style>"""


# MARK: A chart as a picture

def nice_max(v):
    if v <= 0:
        return 1
    power = 10 ** math.floor(math.log10(v))
    for m in (1, 1.2, 1.5, 2, 2.5, 3, 4, 5, 6, 8, 10):
        if m * power >= v:
            return m * power
    return 10 * power


def width(text, size):
    """About how wide a text is drawn, for placing what comes after it."""
    return sum(size if unicodedata.east_asian_width(c) in "WF" else size * 0.56 for c in text)


def svg(chart, w):
    """One chart (core.series' shape: title, unit, ref, series of [seconds, value] points)
    as a standalone SVG, readable on a light or a dark page; None when it has no points."""
    lines = [s for s in chart["series"] if s["points"]][:2]
    if not lines:
        return None
    xs, ys = [p[0] for s in lines for p in s["points"]], [p[1] for s in lines for p in s["points"]]
    ref = chart.get("ref")
    x1, y1 = max(max(xs), 1), nice_max(max(max(ys), ref or 0) * 1.05)

    def x(v):
        return LEFT + (W - LEFT - RIGHT) * v / x1

    def y(v):
        return TOP + (H - TOP - BOTTOM) * (1 - v / y1)

    def t(text):
        return html.escape(str(text))

    title = chart["title"]
    out = [f'<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 {W} {H}" width="{W}" height="{H}" role="img" aria-label="{t(title)}" '
           'font-family="-apple-system,BlinkMacSystemFont,\'Segoe UI\',\'PingFang TC\',\'Noto Sans TC\',sans-serif">', STYLE,
           f'<text x="1" y="15" font-size="14" font-weight="600" class="ink">{t(title)}</text>']
    if chart.get("unit"):
        out.append(f'<text x="{LEFT - 6}" y="{TOP - 9}" text-anchor="end" font-size="11" class="ink2">{t(chart["unit"])}</text>')
    at = 0
    for i, s in enumerate(lines):
        out.append(f'<rect x="{at:.0f}" y="31" width="14" height="3" rx="1.5" class="f{i + 1}"/>'
                   f'<text x="{at + 19:.0f}" y="36" font-size="12" class="ink2">{t(s["name"])}</text>')
        at += 19 + width(s["name"], 12) + 16
    for i in range(5):
        v = y1 * i / 4
        label = f"{v:.2f}".rstrip("0").rstrip(".")
        out.append(f'<line x1="{LEFT}" x2="{W - RIGHT}" y1="{y(v):.1f}" y2="{y(v):.1f}" class="grid"/>'
                   f'<text x="{LEFT - 6}" y="{y(v) + 4:.1f}" text-anchor="end" font-size="11" class="ink2">{label}</text>')
    step = 10 if x1 > 40 else 5
    for s in range(0, int(x1) + 1, step):
        out.append(f'<text x="{x(s):.1f}" y="{H - 8}" text-anchor="middle" font-size="11" class="ink2">{t(w("js_seconds", s=s))}</text>')
    if ref:
        out.append(f'<line x1="{LEFT}" x2="{W - RIGHT}" y1="{y(ref):.1f}" y2="{y(ref):.1f}" class="ref" stroke-dasharray="4 4"/>'
                   f'<text x="{W - RIGHT}" y="{y(ref) - 5:.1f}" text-anchor="end" font-size="11" class="ink2">{t(chart.get("ref_label", ""))}</text>')
    for i, s in enumerate(lines):
        path = "".join(f"{'L' if n else 'M'}{x(p[0]):.1f} {y(p[1]):.1f}" for n, p in enumerate(s["points"]))
        out.append(f'<path d="{path}" fill="none" class="s{i + 1}" stroke-width="2" stroke-linejoin="round" stroke-linecap="round"/>')
    out.append("</svg>\n")
    return "\n".join(out)


def write_charts(charts, base, out_dir, w):
    """Writes each chart beside the summary; returns the Markdown lines that show them."""
    shown = []
    for i, chart in enumerate(charts):
        picture = svg(chart, w)
        if picture:
            name = f"{base}.chart{i + 1}.svg"
            with open(os.path.join(out_dir, name), "w") as f:
                f.write(picture)
            shown.append(f"![{cell(chart['title'])}]({name})")
    return shown


# MARK: The numbers as a table

def cell(text):
    return str(text).replace("|", "\\|").replace("\n", " ")


def bare(value, metric):
    """A number without its unit, for a range beside a number that already has it."""
    if metric.get("format"):
        return metric["format"](value)
    return f"{value:,.{metric.get('digits', 2)}f}"


def value_cell(value, span, metric, w):
    if value is None:
        return "—"
    if not span or bare(span[0], metric) == bare(span[1], metric):
        return cell(core.fmt(value, metric))
    return cell(w("md_range", value=core.fmt(value, metric), lo=bare(span[0], metric), hi=bare(span[1], metric)))


def link(path, out_dir):
    rel = os.path.relpath(path, out_dir)
    return f"[{os.path.basename(path)}]({rel.replace(os.sep, '/').replace(' ', '%20')})"


def export_side(folders, spec, out_dir, repo=None):
    """One run, or repeats of it (the middle one of each number, lowest and highest in
    brackets). Returns (the Markdown file, how many charts)."""
    from . import page
    w = words.of(spec)
    repo = repo or files.project_root(spec.__path_on_disk__)
    side = [files.write_run(folder, spec, repo) for folder in folders]
    good = [x for x in side if x[1]["valid"]] or side
    run, summary = good[0]
    by_key = {m["key"]: m for m in spec.METRICS}
    scenario = spec.SCENARIOS.get(summary["scenario"], {"title": summary["scenario"]})
    os.makedirs(out_dir, exist_ok=True)
    base = run["id"] + w.suffix

    about = [core.when(run, w), page.device_line(run, spec)]
    version = html.unescape(page.version_line(run, repo, spec))
    out = [f"### {scenario['title']}", "", w("sep").join(about + ([version] if version else [])), ""]
    if len(good) > 1:
        out += [w("md_runs_one", n=len(good)), ""]
    failed = [c for c in summary["checks"] if not c["ok"] and c["severity"] == "fail"]
    if failed:
        out += [w("md_invalid", why=w("join").join(w("bad_item", what=c["what"], detail=c["detail"]) for c in failed)), ""]
    out += [f"| {w('item')} | {w('md_value')} |", "|---|--:|"]
    for title, facts in core.story_numbers(spec):
        rows = []
        for label, key in facts:
            values = [s["metrics"].get(key) for r, s in good if s["metrics"].get(key) is not None]
            if values:
                span = (min(values), max(values)) if len(values) > 1 else None
                rows.append(f"| {cell(label)} | {value_cell(core.percentile(values, 50), span, by_key[key], w)} |")
        if rows:
            out += [f"| **{cell(title)}** | |"] + rows
    charts = write_charts(summary["series"], base, out_dir, w)
    out += [""] + charts + ([""] if charts else [])
    out += [w("md_full") + link(os.path.join(run["folder"], core.report_name(spec)), out_dir), ""]
    path = os.path.join(out_dir, base + ".md")
    with open(path, "w") as f:
        f.write("\n".join(out))
    return path, len(charts)


def export_compare(before, after, spec, out_dir, repo=None):
    """Two sides set against each other; also writes the comparison page the summary
    links to. Returns (the Markdown file, how many charts, core.compare's result)."""
    from . import page
    w = words.of(spec)
    repo = repo or files.project_root(spec.__path_on_disk__)
    page_path, result = files.compare_runs(before, after, spec, out_dir, repo)
    by_key = {m["key"]: m for m in spec.METRICS}
    label_a, label_b = result["labels"]
    base = files.compare_name(result, spec)
    first = result["a"][0][0]

    out = [f"### {core.compare_title(result, spec)}", "", w("sep").join([core.when(first, w), page.device_line(first, spec)]), ""]
    runs = max(len(result["a"]), len(result["b"]))
    if runs > 1:
        out += [w("md_runs_each", n=runs), ""]
    out += [("✓ " + w("can_compare", counts=core.result_words(result, spec))) if result["ok"]
            else w("md_not_comparable", why=w("join").join(result["why"])), ""]
    verdict = w("vs_change", a=label_a, b=label_b) if result["versus"] else w("change")
    out += [f"| {w('item')} | {cell(label_a)} | {cell(label_b)} | {cell(verdict)} |", "|---|--:|--:|---|"]
    for step in result["steps"]:
        if step["rows"]:
            out.append(f"| **{cell(step['title'])}** | | | |")
        for row in step["rows"]:
            metric = by_key[row["key"]]
            out.append(f"| {cell(row['label'])} | {value_cell(row['a'], row['a_range'], metric, w)} | "
                       f"{value_cell(row['b'], row['b_range'], metric, w)} | {cell(row['words'])} |")

    # Each chart's first line, one for each side, on the same axes.
    charts = []
    for ca, cb in zip(result["a"][0][1]["series"], result["b"][0][1]["series"]):
        if ca["series"] and cb["series"]:
            title = ca["title"] if len(ca["series"]) == 1 else w("paren", label=ca["title"], words=ca["series"][0]["name"])
            charts.append({**ca, "title": title, "series": [{"name": label_a, "points": ca["series"][0]["points"]},
                                                           {"name": label_b, "points": cb["series"][0]["points"]}]})
    shown = write_charts(charts, base, out_dir, w)
    out += [""] + shown + ([""] if shown else [])
    if shown and runs > 1:
        out += [w("md_chart_first"), ""]
    out += [w("md_full") + link(page_path, out_dir), ""]
    path = os.path.join(out_dir, base + ".md")
    with open(path, "w") as f:
        f.write("\n".join(out))
    return path, len(shown), result
