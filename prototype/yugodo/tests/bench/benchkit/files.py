"""Writing a run's files: what a runner calls before and after the measuring."""
import datetime
import hashlib
import json
import os
import platform
import subprocess

from . import core, digest, page, words


def sh(args, cwd=None):
    return subprocess.run(args, capture_output=True, text=True, cwd=cwd)


def project_root(path):
    """The git repository a file is in (code locations in reports are relative to it)."""
    folder = path if os.path.isdir(path) else os.path.dirname(os.path.abspath(path))
    top = sh(["git", "-C", folder, "rev-parse", "--show-toplevel"]).stdout.strip()
    return top or folder


def git_state(repo, exclude=("Benchmarks",), new_files_in=()):
    """The commit being measured, and every change not yet committed as one patch (new,
    untracked files in `new_files_in` included), so a dirty run can still be traced.
    `exclude` (where the runs are kept) is left out of both: earlier runs are not code."""
    sha = sh(["git", "-C", repo, "rev-parse", "HEAD"]).stdout.strip()
    subject = sh(["git", "-C", repo, "log", "-1", "--format=%s"]).stdout.strip()
    excluded = [f":(exclude){x}" for x in exclude]
    patch = sh(["git", "-C", repo, "diff", "HEAD", "--", ".", *excluded]).stdout
    if new_files_in:
        listed = sh(["git", "-C", repo, "ls-files", "--others", "--exclude-standard", "-z", "--", *new_files_in, *excluded]).stdout
        for path in filter(None, listed.split("\0")):  # -z: names with spaces stay whole
            patch += sh(["git", "diff", "--no-index", "--", "/dev/null", path], cwd=repo).stdout
    dirty = bool(patch.strip())
    return {"sha": sha, "subject": subject, "dirty": dirty,
            "patch_sha256": hashlib.sha256(patch.encode()).hexdigest()[:12] if dirty else None}, patch


def new_run_folder(runs_dir, scenario, started=None):
    """runs_dir/<date>_<time>_<scenario>, with _2, _3… when that minute is taken."""
    started = started or datetime.datetime.now()
    base = f"{started:%Y-%m-%d_%H%M}_{scenario}"
    name, n = base, 2
    while os.path.exists(os.path.join(runs_dir, name)):
        name, n = f"{base}_{n}", n + 1
    folder = os.path.join(runs_dir, name)
    os.makedirs(folder)
    return folder, started


def write_host(folder, spec, scenario, started, git=None, patch="", **extra):
    """host.json (and source.patch when the code wasn't all committed). No `git` for a
    program that isn't built from this repository (measured from outside)."""
    git = git or {}
    if git.get("dirty"):
        open(os.path.join(folder, "source.patch"), "w").write(patch)
    host = {"spec": spec.SPEC_VERSION, "run": os.path.basename(folder), "scenario": scenario,
            "started": f"{started:%Y-%m-%d %H:%M:%S}", "git": git,
            "host": {"os": platform.platform(), "python": platform.python_version()}, **extra}
    with open(os.path.join(folder, "host.json"), "w") as f:
        json.dump(host, f, ensure_ascii=False, indent=2)
    return host


def write_run(folder, spec, repo=None):
    """summary.json, the short text (report.md) and the page (report.html) for one run."""
    repo = repo or project_root(spec.__path_on_disk__)
    run = core.load_run(folder)
    summary = core.summarize(run, spec)
    layers = digest.digest(run, summary, spec, repo)
    with open(os.path.join(run["folder"], "summary.json"), "w") as f:
        json.dump({k: v for k, v in summary.items() if k != "series"}, f, ensure_ascii=False, indent=2, sort_keys=True, default=str)
    with open(text_path(run, spec), "w") as f:
        f.write(digest.text(layers, spec))
    with open(os.path.join(run["folder"], core.report_name(spec)), "w") as f:
        f.write(page.run_page(run, summary, spec, repo, layers))
    return run, summary


def text_path(run, spec):
    """The short text of a run's report: report.md beside report.html (report.en.md beside report.en.html)."""
    return os.path.join(run["folder"], core.report_name(spec)[:-len(".html")] + ".md")


def compare_runs(before, after, spec, out_dir, repo=None):
    """A before/after page in out_dir. Each side is one run folder, or a list of them
    (repeats of the same thing). Returns (the page's path, core.compare's result)."""
    repo = repo or project_root(spec.__path_on_disk__)
    a, b = ([write_run(folder, spec, repo) for folder in ([side] if isinstance(side, (str, os.PathLike)) else side)] for side in (before, after))
    result = core.compare(a, b, spec)
    os.makedirs(out_dir, exist_ok=True)
    path = os.path.join(out_dir, compare_name(result, spec) + ".html")
    with open(path[:-len(".html")] + ".md", "w") as f:
        f.write(digest.compare_text(result, spec, os.path.basename(path), everything=True))
    with open(path, "w") as f:
        f.write(page.compare_page(result, spec, repo, os.path.abspath(out_dir)))
    return path, result


def compare_name(result, spec):
    """What a comparison's files are called, without the extension."""
    return f"{result['a'][0][0]['id']}__vs__{result['b'][0][0]['id']}{words.of(spec).suffix}"


def write_compare(base, new, spec, out_dir, repo=None):
    """compare_runs, returning only the page's path."""
    return compare_runs(base, new, spec, out_dir, repo)[0]


# MARK: Which runs belong together

def read_json(path):
    return json.load(open(path)) if os.path.exists(path) else {}


def repeats(folder):
    """The run folders measured in the same `--repeat` batch as this one, in the order
    they ran; the folder alone when it wasn't part of one."""
    folder = os.path.abspath(folder)
    runs = os.path.dirname(folder)

    def batch(name):
        return read_json(os.path.join(runs, name, "host.json")).get("batch") or {}

    first = batch(os.path.basename(folder)).get("first")
    if not first:
        return [folder]
    names = [name for name in os.listdir(runs) if batch(name).get("first") == first]
    return [os.path.join(runs, name) for name in sorted(names, key=lambda name: batch(name).get("n", 0))]


def baselines(runs):
    """{scenario: [run folder names]}: what later runs of each scenario are compared against."""
    return read_json(os.path.join(runs, "baseline.json"))


def baseline_for(runs, scenario):
    return [os.path.join(runs, name) for name in baselines(runs).get(scenario, []) if os.path.isdir(os.path.join(runs, name))]


def set_baseline(folders):
    """Make these runs (of one scenario, in one runs folder) the baseline; returns the scenario."""
    folders = [os.path.abspath(f) for f in folders]
    runs = os.path.dirname(folders[0])
    scenario = read_json(os.path.join(folders[0], "meta.json")).get("scenario")
    marked = {**baselines(runs), scenario: [os.path.basename(f) for f in folders]}
    with open(os.path.join(runs, "baseline.json"), "w") as f:
        json.dump(marked, f, ensure_ascii=False, indent=2, sort_keys=True)
    return scenario


def newest(runs):
    """The newest run that isn't a baseline (run folders sort by date and time), or None."""
    marked = {name for names in baselines(runs).values() for name in names}
    names = [name for name in sorted(os.listdir(runs)) if name not in marked and os.path.exists(os.path.join(runs, name, "meta.json"))]
    return os.path.join(runs, names[-1]) if names else None
