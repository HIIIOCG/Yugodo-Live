"""The yugodo benchmark runner (report-benchmark skill; the standard is bench_spec.py).

  python tests/bench/bench.py run <scenario> [--repeat 3] [--baseline] [--no-build]
  python tests/bench/bench.py compare                  the newest run against the baseline
  python tests/bench/bench.py compare Benchmarks/runs/<before> Benchmarks/runs/<after>
  python tests/bench/bench.py baseline Benchmarks/runs/<run> [--force]
  python tests/bench/bench.py rejudge Benchmarks/runs/<run>   recompute from the raw trace, no GPU
  python tests/bench/bench.py noise Benchmarks/runs/<run>   how far apart its repeats are
  python tests/bench/bench.py report Benchmarks/runs/<run>
  python tests/bench/bench.py explain Benchmarks/runs/<run> [<number's name>]
  python tests/bench/bench.py list

(from prototype/yugodo; any folder works, paths are worked out from this file.)

`run` builds the benchmark build (`--features benchmark`, in its own target folder
target/benchmark, so the normal build in target/release is never touched), then measures:

* offscreen scenarios: runs tests/bench.rs (the room drawn through Gpu::bench_frame, no
  window) with BENCH_TRACE, and turns its per-frame lines into the trace tables;
* window scenarios: starts its OWN viewer window from a copy of the benchmark build (it
  takes the next free control port; the user's window is only ever read with GET),
  restores the room from the settings dump, measures, and closes it.

A run made with --repeat counts as one thing: naming any one of its runs means all of them.
"""
import argparse
import ctypes
import hashlib
import json
import math
import os
import platform
import shutil
import subprocess
import sys
import tempfile
import threading
import time
import urllib.error
import urllib.request

HERE = os.path.dirname(os.path.abspath(__file__))

# The report engine writes its files with the system's text encoding; on a Chinese
# Windows that is cp950, which cannot hold every character. Start again in UTF-8 mode.
if not sys.flags.utf8_mode:
    sys.exit(subprocess.call([sys.executable, "-X", "utf8", os.path.abspath(__file__), *sys.argv[1:]]))

sys.path.insert(0, HERE)
import benchkit  # noqa: E402
from benchkit import cli  # noqa: E402

SPEC = benchkit.load_spec(os.path.join(HERE, "bench_spec.py"))
REPO = benchkit.project_root(HERE)
PROJECT = os.path.dirname(os.path.dirname(HERE))            # prototype/yugodo
RUNS = os.path.join(PROJECT, "Benchmarks", "runs")
COMPARE = os.path.join(PROJECT, "Benchmarks", "compare")
TARGET = os.path.join(PROJECT, "target", "benchmark")        # the benchmark build's own target folder
STAGE = os.path.join(TARGET, "run")                          # copies of the built programs, the ones that run
DEFAULT_DUMP = os.path.join(tempfile.gettempdir(), "lead", "settings-now.json")
USER_PORT = 4191                                             # the user's own window: read with GET only, never changed
SOURCE_FOLDERS = ["prototype/yugodo/src", "prototype/yugodo/tests", "prototype/fx/src",
                  "prototype/pbr/src", "prototype/bake/src"]


def sh(args, **kw):
    return subprocess.run(args, capture_output=True, text=True, encoding="utf-8", errors="replace", **kw)


def say(text):
    print(text, flush=True)


# MARK: One GPU job at a time

GPU_LOCK = os.path.join(tempfile.gettempdir(), "lead", "gpu.lock")   # shared by every agent on this machine (gpu-lock.md beside it)


class GpuLock:
    """Held while a run uses the GPU, never while building: a folder that only one job can
    make. A lock older than 12 minutes was left behind and may be taken over."""

    def __enter__(self):
        os.makedirs(os.path.dirname(GPU_LOCK), exist_ok=True)
        waited = False
        while True:
            try:
                os.mkdir(GPU_LOCK)
                break
            except FileExistsError:
                try:
                    if time.time() - os.path.getmtime(GPU_LOCK) > 12 * 60:
                        os.rmdir(GPU_LOCK)
                        continue
                except OSError:
                    continue
                if not waited:
                    say("  等別的 GPU 工作做完（顯示卡一次只給一個工作用）…")
                    waited = True
                time.sleep(10)
        try:
            with open(os.path.join(os.path.dirname(GPU_LOCK), "gpu.owner"), "w") as f:
                print(f"Bench (tests/bench/bench.py) {time.strftime('%H:%M')}", file=f)
        except OSError:
            pass
        return self

    def __exit__(self, *exc):
        try:
            os.rmdir(GPU_LOCK)
        except OSError:
            pass


# MARK: Build

def build(no_build=False):
    """The release build with the probes (`--features benchmark`), in target/benchmark.
    Returns {"window": exe, "offscreen": test exe}: copies in target/benchmark/run, so a
    later build never meets a file that is running."""
    staged = {"window": os.path.join(STAGE, "yugodo-bench.exe"), "offscreen": os.path.join(STAGE, "bench-test.exe")}
    if no_build:
        missing = [p for p in staged.values() if not os.path.exists(p)]
        if missing:
            sys.exit("--no-build：還沒有建過 benchmark 版（先不加 --no-build 跑一次）。")
        say("用上次建好的 benchmark 版（--no-build）：量到的不是現在的程式碼。")
        return staged
    say("建置 benchmark 版（cargo，--features benchmark，放在 target/benchmark）…")
    result = sh(["cargo", "test", "--release", "--features", "benchmark", "--target-dir", TARGET, "--test", "bench",
                 "--no-run", "--message-format=json"], cwd=PROJECT)
    built = {}
    errors = []
    for line in result.stdout.splitlines():
        try:
            message = json.loads(line)
        except ValueError:
            continue
        if message.get("reason") == "compiler-artifact" and message.get("executable"):
            kinds = message["target"]["kind"]
            if "bin" in kinds and message["target"]["name"] == "yugodo":
                built["window"] = message["executable"]
            if "test" in kinds and message["target"]["name"] == "bench":
                built["offscreen"] = message["executable"]
        if message.get("reason") == "compiler-message" and message["message"].get("level") == "error":
            errors.append(message["message"].get("rendered", ""))
    if result.returncode != 0 or len(built) < 2:
        os.makedirs(TARGET, exist_ok=True)
        log = os.path.join(TARGET, "bench-build.log")
        with open(log, "w") as f:
            f.write("\n".join(errors) + "\n" + result.stderr)
        sys.exit("建置失敗（程式碼現在編不過，可能有人正在改）。前幾個錯誤：\n" + "\n".join(errors)[:1500]
                 + f"\n完整記錄：{log}\n要用上次建好的版本量，加 --no-build。")
    os.makedirs(STAGE, exist_ok=True)
    for key, path in built.items():
        shutil.copy2(path, staged[key])
    # Which code this build is: kept beside it, so a later --no-build run still says what it measured.
    git, patch = benchkit.git_state(REPO, new_files_in=SOURCE_FOLDERS)
    git["built"] = time.strftime("%Y-%m-%d %H:%M:%S")
    with open(os.path.join(STAGE, "source.json"), "w") as f:
        json.dump(git, f, ensure_ascii=False)
    with open(os.path.join(STAGE, "source.patch"), "w") as f:
        f.write(patch)
    return staged


def built_source():
    """The commit and uncommitted changes the staged build was made from."""
    try:
        return json.load(open(os.path.join(STAGE, "source.json"))), open(os.path.join(STAGE, "source.patch")).read()
    except OSError:   # a build staged before this was recorded
        git, patch = benchkit.git_state(REPO, new_files_in=SOURCE_FOLDERS)
        return dict(git, built="unknown: the code may have changed since the build"), patch


# MARK: What else is on the GPU, and which machine this is

def gpu_others():
    """Other programs using the GPU right now: [{name, sm_pct}] from `nvidia-smi pmon`."""
    try:
        text = sh(["nvidia-smi", "pmon", "-c", "1", "-s", "u"], timeout=20).stdout
    except (OSError, subprocess.TimeoutExpired):
        return []
    users = {}
    for line in text.splitlines():
        f = line.split()
        if line.startswith("#") or len(f) < 10 or not f[3].isdigit():
            continue
        users[f[-1]] = users.get(f[-1], 0) + int(f[3])
    return [{"name": name, "sm_pct": pct} for name, pct in sorted(users.items(), key=lambda u: -u[1]) if pct > 0]


def machine():
    try:
        gpu, driver = [x.strip() for x in sh(["nvidia-smi", "--query-gpu=name,driver_version", "--format=csv,noheader"],
                                             timeout=20).stdout.strip().splitlines()[0].split(",")]
    except (OSError, ValueError, IndexError, subprocess.TimeoutExpired):
        gpu, driver = "?", "?"
    return {"gpu": gpu, "driver": driver, "os": platform.platform(), "cpu": platform.processor()}


def user_window_fps():
    """The user's own window, read only (GET): its frames per second, or None when it is not open."""
    try:
        status = json.load(urllib.request.urlopen(f"http://127.0.0.1:{USER_PORT}/api/window", timeout=3))
        return status.get("fps") if status.get("open") else None
    except (OSError, ValueError):
        return None


def conditions():
    return {"gpu_others": gpu_others(), "user_window_fps": user_window_fps()}


# MARK: From raw frames to the trace tables

def matches(name, patterns):
    return any(name.startswith(p[:-1]) if p.endswith("*") else name == p for p in patterns)


def column_name(kind, name):
    """A raw pass or step as a column of passes.csv: gpu_rt_trace_half_us, cpu_scene_main_pass_us, n_models."""
    slug = "".join(c if c.isalnum() else "_" for c in name.lower())
    slug = "_".join(part for part in slug.split("_") if part)
    return {"gpu": f"gpu_{slug}_us", "cpu": f"cpu_{slug}_us", "split": f"split_{slug}_us", "note": f"n_{slug}"}[kind]


def write_tables(folder, frames):
    """frames.csv (grouped as the spec says) and passes.csv (every raw value) from a list of
    frames: {t_ms, frame_us, gpu{name: ms}, split{label: ms}, cpu{name: ms}, note{name: n},
    cpu_us, ui_us, acquire_us, present_us, draw_calls, triangles}. Missing values stay empty."""
    def us(ms):
        return "" if ms is None else f"{ms * 1000:.1f}"

    def cell(value):
        return "" if value is None else (f"{value:.1f}" if isinstance(value, float) else str(value))

    header = (["t_ms", "frame_us", "gpu_us"] + [g[0] for g in SPEC.PASS_GROUPS] + [SPEC.PASS_OTHER[0]] + [s[0] for s in SPEC.SPLITS]
              + ["cpu_us", "ui_us", "acquire_us", "present_us"] + [c[0] for c in SPEC.CPU_GROUPS] + ["draw_calls", "triangles", "gpu_fresh",
                                                                                                SPEC.INTERRUPT[0]])
    in_span = [i for i, g in enumerate(SPEC.PASS_GROUPS) if g[0] in SPEC.SPAN_GROUPS]
    raw_columns = []
    for frame in frames:
        for kind in ("gpu", "split", "cpu", "note"):
            for name in frame.get(kind, {}):
                if (kind, name) not in raw_columns:
                    raw_columns.append((kind, name))
    previous = None
    with open(os.path.join(folder, "frames.csv"), "w", newline="") as out, open(os.path.join(folder, "passes.csv"), "w", newline="") as raw:
        out.write(",".join(header) + "\n")
        raw.write(",".join(["t_ms"] + [column_name(k, n) for k, n in raw_columns]) + "\n")
        for frame in frames:
            gpu = {n: v for n, v in frame.get("gpu", {}).items() if not matches(n, SPEC.PASS_IGNORED)}
            grouped, left = [], dict(gpu)
            for _, _, _, names in SPEC.PASS_GROUPS:
                mine = [n for n in left if matches(n, names)]
                grouped.append(sum(left.pop(n) for n in mine) if mine else None)
            other = sum(left.values()) if left else (0.0 if gpu else None)
            total = sum(gpu.values()) if gpu else None
            # The frame span minus the stages inside it: other programs' GPU work between our passes.
            span = [v for n, v in frame.get("gpu", {}).items() if matches(n, SPEC.FRAME_SPAN) and v is not None]
            interrupt = max(span[0] - sum(grouped[i] or 0 for i in in_span), 0.0) if span else None
            cpu = frame.get("cpu", {})
            steps = []
            for _, _, _, names in SPEC.CPU_GROUPS:
                mine = [v for n, v in cpu.items() if matches(n, names)]
                steps.append(sum(mine) if mine else None)
            fresh = int(frame.get("gpu") != previous)
            previous = frame.get("gpu")
            row = ([f"{frame['t_ms']:.3f}", cell(frame.get("frame_us")), us(total)] + [us(v) for v in grouped] + [us(other)]
                   + [us(frame.get("split", {}).get(label)) for _, _, _, label in SPEC.SPLITS]
                   + [cell(frame.get(k)) for k in ("cpu_us", "ui_us", "acquire_us", "present_us")] + [us(v) for v in steps]
                   + [cell(frame.get("draw_calls")), cell(frame.get("triangles")), str(fresh), us(interrupt)])
            out.write(",".join(row) + "\n")
            raw.write(",".join([f"{frame['t_ms']:.3f}"] + [
                (us(frame.get(k, {}).get(n)) if k != "note" else cell(frame.get(k, {}).get(n))) for k, n in raw_columns]) + "\n")


def write_quiet(folder):
    """quiet.csv: the rows of frames.csv whose GPU total is within SPEC.QUIET_FACTOR of the
    run's 10th percentile (the frames no other program cut into)."""
    lines = open(os.path.join(folder, "frames.csv")).read().splitlines()
    at = lines[0].split(",").index("gpu_us")
    totals = sorted(float(c) for c in (line.split(",")[at] for line in lines[1:]) if c)
    limit = benchkit.core.percentile(totals, 10) * SPEC.QUIET_FACTOR if totals else 0
    with open(os.path.join(folder, "quiet.csv"), "w", newline="") as f:
        f.write(lines[0] + "\n")
        for line in lines[1:]:
            cell = line.split(",")[at]
            if cell and float(cell) <= limit:
                f.write(line + "\n")


def site_path(place):
    """`src\\render.rs:3251` as the compiler recorded it -> a path from the repository root."""
    path, _, line = place.rpartition(":")
    path = path.replace("\\", "/")
    full = path if os.path.isabs(path) else os.path.join(PROJECT, path)
    return os.path.relpath(full, REPO).replace("\\", "/") + ":" + line


def probes_from(sites):
    """meta.json's probe list: each of the spec's probes with the places in the source its
    passes or steps are measured at, as the compiled program reported them."""
    by_kind = {}
    for name, place in sites:
        kind, _, label = name.partition(":")
        by_kind.setdefault(kind, []).append((label, site_path(place)))

    def places(kind, patterns):
        return sorted({place for label, place in by_kind.get(kind, []) if matches(label, patterns)})

    probes = [{"id": "P0.frame", "sites": places("gpu", ["(frame)"])},
              {"id": "G0.gpu", "sites": places("gpu", ["frame span*"]) or places("gpu", ["scene"])}]
    probes += [{"id": probe, "sites": places("gpu", names)} for _, probe, _, names in SPEC.PASS_GROUPS]
    probes += [{"id": probe, "sites": places("note", ["gpu| " + label]) or places("note", ["gpu| *"])} for _, probe, _, label in SPEC.SPLITS]
    probes += [{"id": probe, "sites": places("cpu", names)} for _, probe, _, names in SPEC.CPU_GROUPS]
    return [p for p in probes if p["sites"]]


def dump_facts(path):
    data = open(path, "rb").read()
    return {"dump": os.path.basename(path), "dump_sha256": hashlib.sha256(data).hexdigest()[:12]}


def write_meta(folder, name, route, start_ms, end_ms, first_ms, warmup, settings, device, app, sites, before, after, **more):
    meta = {"trace_schema": "bench.trace/1", "scenario": name, "route": route,
            "warmup_s": warmup, "measure_s": round((end_ms - start_ms) / 1000, 3),
            "first_frame_ms": first_ms, "measure_start_ms": start_ms, "measure_end_ms": end_ms,
            "device": device, "app": app, "settings": settings,
            "conditions_start": before, "conditions_end": after, "probes": probes_from(sites), **more}
    with open(os.path.join(folder, "meta.json"), "w") as f:
        json.dump(meta, f, ensure_ascii=False, indent=2)


# MARK: Offscreen route (tests/bench.rs)

def read_offscreen(trace):
    """offscreen.jsonl -> (frames, probe sites, facts about the run)."""
    frames, sites, facts = [], [], {}
    for line in open(trace, encoding="utf-8"):
        row = json.loads(line)
        if "site" in row:
            sites.append((row["site"], row["at"]))
        elif "size" in row:
            facts = row
        elif "setup" in row:
            passes = row["passes"]
            frames.append({"t_ms": row["t_ms"], "frame_us": passes.get("CPU+wait per frame", 0) * 1000,
                           "gpu": {n: v for n, v in passes.items() if not n.startswith("scene: ")},
                           "split": {n[len("scene: "):]: v for n, v in passes.items() if n.startswith("scene: ")},
                           "note": {n: v for n, v in row.get("parts", {}).items() if n.startswith("#")}})
    return frames, sites, facts


def run_offscreen(name, scenario, programs, args, folder):
    trace = os.path.join(folder, "offscreen.jsonl")
    fx = ",".join(f"{k}={v}" for k, v in scenario["fx"].items())
    env = dict(os.environ, BENCH_SETTINGS=args.dump, BENCH_ONLY="dump as is", BENCH_BASE=fx, BENCH_TRACE=trace,
               BENCH_FRAMES=str(args.frames), BENCH_ROUNDS="1", BENCH_WARM=str(SPEC.OFFSCREEN_WARM_FRAMES), BENCH_PNG="0",
               BENCH_SIZE=f"{SPEC.SIZE[0]}x{SPEC.SIZE[1]}", BENCH_VIEW=SPEC.OFFSCREEN_VIEW,
               BENCH_CROWD=str(scenario["crowd"]), BENCH_TRAFFIC=str(scenario["traffic"]), WGPU_BACKEND="dx12")
    before = conditions()
    command = [programs["offscreen"], "--ignored", "--nocapture", "--exact", "bench_live_room"]
    result = sh(command, cwd=PROJECT, env=env, timeout=1800)
    after = conditions()
    with open(os.path.join(folder, "console.log"), "w") as f:
        f.write(result.stdout + result.stderr)
    if not os.path.exists(trace):
        output = result.stdout + result.stderr
        at = max(output.find("SKIP:"), 0)   # tests/bench.rs says why it could not run (no dump, a shader that does not compile)
        sys.exit("離屏量測沒有寫出資料（程式現在跑不起來，可能有人正在改）：\n" + (output[at:at + 1500] if at else output[-1500:]))
    frames, sites, facts = read_offscreen(trace)
    if not frames:
        sys.exit("離屏量測沒有量到任何一格：\n" + (result.stdout + result.stderr)[-1500:])
    write_tables(folder, frames)
    write_quiet(folder)
    start, end = math.floor(frames[0]["t_ms"]), math.ceil(frames[-1]["t_ms"]) + 1
    size = facts.get("size") or list(SPEC.SIZE)
    settings = {"fx": scenario["fx"], "crowd": scenario["crowd"], "traffic": scenario["traffic"], "view": SPEC.OFFSCREEN_VIEW,
                "msaa": facts.get("msaa"), "frames": args.frames, "warm_frames": SPEC.OFFSCREEN_WARM_FRAMES, **dump_facts(args.dump)}
    write_meta(folder, name, "offscreen", start, end, frames[0]["t_ms"], 0, settings, {**machine(), "scene_size": size},
               {"name": "yugodo", "version": "0.1.0", "configuration": "release" if facts.get("release") else "debug"},
               sites, before, after)
    return {"launch_arguments": command[1:], "environment": {k: v for k, v in env.items() if k.startswith("BENCH_") or k == "WGPU_BACKEND"}}


# MARK: Window route (our own viewer window)

class Window:
    """A viewer window of the benchmark build, started here and closed here."""

    def __init__(self, exe, folder, allow_user_port):
        self.log_path = os.path.join(folder, "console.log")
        self.log = open(self.log_path, "w")
        # --width/--height are in the screen's scaled units and include the top bar; ask for
        # the size that makes the 3D picture SPEC.SIZE physical pixels (checked after the run).
        scale = screen_scale()
        width, height = round(SPEC.SIZE[0] / scale), round(SPEC.SIZE[1] / scale + SPEC.WINDOW_BAR)
        self.arguments = ["window", "--width", str(width), "--height", str(height), "--vsync", "off", "--focus", "off"]
        self.process = subprocess.Popen([exe, *self.arguments], cwd=PROJECT, stdout=self.log, stderr=subprocess.STDOUT)
        self.port, self.agent = None, None
        deadline = time.monotonic() + 90
        while time.monotonic() < deadline and self.port is None:
            if self.process.poll() is not None:
                break
            for line in open(self.log_path, errors="replace"):
                if "listening on http://127.0.0.1:" in line:
                    self.port = int(line.split("127.0.0.1:")[1].split("/")[0])
            time.sleep(0.3)
        if self.port is None:
            self.close()
            sys.exit("視窗沒有開起來：\n" + open(self.log_path, errors="replace").read()[-1200:])
        if self.port == USER_PORT and not allow_user_port:
            self.close()
            sys.exit(f"量測用的視窗拿到了 {USER_PORT} 埠（使用者自己的視窗沒開）。確定要用這個埠就加 --allow-4191。")
        self.base = f"http://127.0.0.1:{self.port}"

    def request(self, method, path, body=None, timeout=120):
        data = None if body is None else json.dumps(body, ensure_ascii=False, separators=(",", ":")).encode()
        request = urllib.request.Request(self.base + path, data=data, method=method)
        if data is not None:
            request.add_header("Content-Type", "application/json")
        if self.agent:
            request.add_header("X-Agent", self.agent)
        try:
            return 200, urllib.request.urlopen(request, timeout=timeout).read()
        except urllib.error.HTTPError as e:
            return e.code, e.read()[:300]

    def get(self, path):
        code, body = self.request("GET", path)
        return json.loads(body) if code == 200 else {}

    def post(self, path, body=None):
        return self.request("POST", path, body)[0]

    def close(self):
        if self.process.poll() is None and self.port:
            try:
                self.post("/api/window/close")
                self.process.wait(timeout=8)
            except (OSError, subprocess.TimeoutExpired):
                pass
        if self.process.poll() is None:
            self.process.kill()
            self.process.wait(timeout=10)
        self.log.close()


def screen_scale():
    """The main screen's scale (1.75 at 175%)."""
    try:
        return ctypes.windll.shcore.GetScaleFactorForDevice(0) / 100
    except (AttributeError, OSError):
        return 1.0


def query(values):
    return "&".join(f"{k}={v}" for k, v in values.items())


def restore_room(window, scenario, dump_path):
    """The room of the settings dump, the crowd, traffic and pet, the sun, the fixed view and
    the scenario's picture settings. Returns what did not work (an empty list when all did)."""
    problems = []
    dump = json.load(open(dump_path, encoding="utf-8"))
    code, body = window.request("POST", "/api/agents/join", {"name": "Bench", "session": "bench", "title": "效能基準量測"})
    if code == 200:
        window.agent = json.loads(body).get("id")
    rest = {k: v for k, v in dump.items() if k not in ("features", "ai_cards")}
    rest["display"] = dict(rest.get("display") or {}, vsync=False)
    rest["fx"] = dict(rest.get("fx") or {}, **scenario["fx"])
    if window.post("/api/window/settings", rest) != 200:
        problems.append("設定沒有套用")
    failed = sum(window.post("/api/window/feature", feature) != 200 for feature in dump.get("features", []))
    failed_cards = sum(window.post("/api/window/card", card) != 200 for card in dump.get("ai_cards", []))
    if failed or failed_cards:
        problems.append(f"{failed} 個功能包、{failed_cards} 張卡片沒有加進去")
    time.sleep(4)
    if scenario.get("crowd"):
        code = window.post("/api/window/crowd?" + query({"count": scenario["crowd"], "springs": 1, "layout": "city", "models": SPEC.CROWD_MODELS}))
        if code != 200:
            problems.append(f"路人沒有加進去（{code}）")
    if scenario.get("traffic"):
        code = window.post("/api/window/traffic?on=1&density=1")
        if code != 200:
            problems.append(f"車流沒有加進去（{code}）")
    if scenario.get("pet"):
        for _ in range(3):
            code = window.post("/api/window/pet?on=1&seed=1")
            if code == 200:
                break
            time.sleep(3)
        if code != 200:
            problems.append(f"貓沒有加進去（{code}）")
    window.post("/api/window/light?" + query(SPEC.SUN))
    window.post("/api/window/view?" + query(SPEC.WINDOW_VIEW))
    window.post("/api/window/vsync?on=0")
    window.post("/api/window/overlay?mode=off")
    # Wait until the room is there: the crowd counted, the GI volume baked (when the scenario uses it), frames coming.
    deadline = time.monotonic() + 240
    status = {}
    while time.monotonic() < deadline:
        status = window.get("/api/window")
        bake = (status.get("features") or {}).get("gi_bake") or {}
        crowd_ok = not scenario.get("crowd") or (status.get("crowd") or {}).get("count") == scenario["crowd"]
        traffic_ok = not scenario.get("traffic") or (status.get("traffic") or {}).get("vehicles")
        baked = not bake.get("wanted") or (bake.get("ready") and not bake.get("baking"))
        if status.get("fps", 0) > 0 and crowd_ok and traffic_ok and baked:
            break
        time.sleep(2)
    if scenario.get("crowd") and (status.get("crowd") or {}).get("count") != scenario["crowd"]:
        problems.append(f"路人數是 {(status.get('crowd') or {}).get('count')}，不是 {scenario['crowd']}")
    if scenario.get("traffic") and not (status.get("traffic") or {}).get("vehicles"):
        problems.append("車流沒有出現")
    if len((status.get("features") or {}).get("features") or []) != len(dump.get("features", [])):
        problems.append("功能包的數量和設定檔不一樣")
    if status.get("vsync") is not False:
        problems.append("垂直同步沒有關掉")
    bake = (status.get("features") or {}).get("gi_bake") or {}
    if bake.get("wanted") and not bake.get("ready"):
        problems.append("烘焙的反彈光還沒算好")
    return problems, status


def process_cpu_ms(handle):
    """CPU time (user + kernel, all threads) the process has used so far, in ms."""
    times = [ctypes.c_ulonglong() for _ in range(4)]
    if not ctypes.windll.kernel32.GetProcessTimes(handle, *[ctypes.byref(t) for t in times]):
        return None
    return (times[2].value + times[3].value) / 10000


def read_window_trace(trace):
    """The window's trace.json (parsed) -> frames."""
    columns = [c.partition(":")[::2] for c in trace["columns"]]
    frames = []
    for row in trace["rows"]:
        frame = {"t_ms": row[0] / 1000, "frame_us": row[1] or None, "acquire_us": row[2], "cpu_us": row[3], "ui_us": row[4],
                 "present_us": row[5], "draw_calls": row[6], "triangles": row[7], "gpu": {}, "cpu": {}, "note": {}, "split": {}}
        for (kind, label), value in zip(columns, row[8:]):
            if value is None:
                continue
            if kind == "note" and label.startswith("gpu| "):
                frame["split"][label[len("gpu| "):]] = value
            else:
                frame[kind][label] = value
        frames.append(frame)
    return frames


def run_window(name, scenario, programs, args, folder):
    before = conditions()
    preferences = os.path.join(PROJECT, "preferences.json")
    kept = open(preferences, "rb").read() if os.path.exists(preferences) else None
    window = Window(programs["window"], folder, args.allow_4191)
    try:
        say(f"  視窗開在 {window.port} 埠，還原房間…")
        problems, status = restore_room(window, scenario, args.dump)
        warmup, seconds = args.warmup, args.seconds
        handle = ctypes.windll.kernel32.OpenProcess(0x1000, False, window.process.pid) if os.name == "nt" else None
        window.get("/api/window/perf/trace?start=200000")
        armed = time.monotonic()
        samples, turn = [], scenario.get("turn")
        next_sample = next_turn = 0.0
        while True:
            t = time.monotonic() - armed
            if t >= warmup + seconds + 0.5:
                break
            if turn and t >= next_turn:   # the camera swings left and right about the fixed view
                yaw = SPEC.WINDOW_VIEW["yaw"] + turn["degrees"] * math.sin(2 * math.pi * t / turn["period_s"])
                window.post(f"/api/window/view?yaw={yaw:.2f}")
                next_turn = t + 1 / turn["hz"]
            if t >= next_sample:
                perf = window.get("/api/window/perf")
                cpu = process_cpu_ms(handle) if handle else None
                samples.append((t * 1000, cpu, perf.get("process_bytes"), perf.get("process_private_bytes"), perf.get("fps")))
                next_sample += 1.0
            time.sleep(0.01)
        code, body = window.request("GET", "/api/window/perf/trace")
        perf = window.get("/api/window/perf")
        final = window.get("/api/window")
        # What the window showed at the end (after the trace was taken, so it costs the
        # numbers nothing): to check by eye, or with `picture`, that a change kept the picture.
        png_code, png = window.request("GET", "/api/window/frame.png")
        if png_code == 200:
            with open(os.path.join(folder, "frame.png"), "wb") as f:
                f.write(png)
    finally:
        window.close()
        if kept is not None and open(preferences, "rb").read() != kept:   # the user's preferences stay as they were
            open(preferences, "wb").write(kept)
    after = conditions()
    if code != 200:
        sys.exit(f"視窗沒有交出記錄（{code}）：這個程式不是 benchmark 版？")
    with open(os.path.join(folder, "trace.json"), "wb") as f:
        f.write(body)
    with open(os.path.join(folder, "window_status.json"), "w") as f:   # what the window said it was showing, at the end
        json.dump({"status": final, "perf": perf}, f, ensure_ascii=False, indent=1)
    trace = json.loads(body)
    frames = read_window_trace(trace)
    if not frames:
        sys.exit("視窗沒有畫出任何一格。")
    write_tables(folder, frames)
    write_quiet(folder)
    with open(os.path.join(folder, "system.csv"), "w", newline="") as f:
        f.write("t_ms,cpu_ms,working_set_bytes,private_bytes,fps_shown\n")
        for sample in samples:
            f.write(",".join("" if v is None else f"{v:.1f}" if isinstance(v, float) else str(v) for v in sample) + "\n")
    first = frames[0]["t_ms"]
    start = first + warmup * 1000
    settings = {"fx": scenario["fx"], "crowd": scenario["crowd"], "traffic": scenario["traffic"], "pet": scenario.get("pet", 0),
                "view": SPEC.WINDOW_VIEW, "sun": SPEC.SUN, "turn": scenario.get("turn"), "vsync": final.get("vsync"),
                "window": [final.get("width"), final.get("height")], "scale_factor": final.get("scale_factor"),
                "msaa": perf.get("msaa_samples"), **dump_facts(args.dump)}
    device = {**machine(), "adapter": perf.get("adapter"), "backend": perf.get("backend"),
              "scene_size": [perf.get("scene_width"), perf.get("scene_height")]}
    write_meta(folder, name, "window", start, start + seconds * 1000, first, warmup, settings, device,
               {"name": "yugodo", "version": trace.get("version"), "configuration": trace.get("configuration")},
               trace.get("sites", []), before, after, restore_problems=problems)
    return {"launch_arguments": window.arguments, "port": window.port}


# MARK: Judging a run again without the GPU

def rejudge(folder):
    """frames.csv, passes.csv and quiet.csv again from the run's raw trace (offscreen.jsonl or
    trace.json) by today's spec, then summary.json and the report. Nothing is measured."""
    folder = os.path.abspath(folder)
    if os.path.exists(os.path.join(folder, "offscreen.jsonl")):
        frames = read_offscreen(os.path.join(folder, "offscreen.jsonl"))[0]
    elif os.path.exists(os.path.join(folder, "trace.json")):
        frames = read_window_trace(json.load(open(os.path.join(folder, "trace.json"), encoding="utf-8")))
    else:
        sys.exit(f"{folder} 沒有原始記錄（offscreen.jsonl 或 trace.json），只能用 report 重算。")
    if not frames:
        sys.exit(f"{folder} 的原始記錄裡沒有任何一格。")
    write_tables(folder, frames)
    write_quiet(folder)
    say(f"已從原始記錄重算 {os.path.basename(folder)} 的表格（沒有用到顯示卡）。")
    cli.print_summary(*benchkit.write_run(folder, SPEC, REPO), SPEC)


def mark_baseline(folders, force=False):
    """Like cli.mark_baseline, judged by today's spec; a run only failing the contention check
    (another program over SPEC.CONTENTION_PCT on the GPU) is taken with --force."""
    good, contended, bad = [], [], []
    for folder in folders:
        checks = benchkit.summarize(benchkit.load_run(folder), SPEC)["checks"]
        fails = [c for c in checks if not c["ok"] and c["severity"] == "fail"]
        if not fails:
            good.append(folder)
        elif all(c["what"] == SPEC.CONTENTION_CHECK for c in fails):
            contended.append((folder, fails[0]["detail"]))
        else:
            bad.append((folder, "；".join(c["what"] for c in fails)))
    for folder, why in contended:
        say(f"{os.path.basename(folder)}：{why}" + ("（照 --force 還是設成基準）" if force else "，不設成基準；確定要用就加 --force。"))
    for folder, why in bad:
        say(f"{os.path.basename(folder)} 不算數（{why}），不能當基準。")
    chosen = good + ([f for f, _ in contended] if force else [])
    if not chosen or (contended and not force):
        sys.exit("沒有設定基準。")
    scenario = benchkit.set_baseline(chosen)
    say(f"已把「{cli.title_of(SPEC, scenario)}」的基準設成：{'、'.join(os.path.basename(f) for f in chosen)}")


# MARK: One run

def run_once(name, programs, args, batch):
    scenario = SPEC.SCENARIOS[name]
    git, patch = built_source()
    folder, started = benchkit.new_run_folder(RUNS, name)
    batch["first"] = batch["first"] or os.path.basename(folder)  # what ties a --repeat's runs together
    try:
        with GpuLock():
            if scenario["route"] == "window":
                say(f"量測「{scenario['title']}」：開視窗、還原房間，暖機 {args.warmup:g} 秒＋量測 {args.seconds:g} 秒…")
                extra = run_window(name, scenario, programs, args, folder)
            else:
                say(f"量測「{scenario['title']}」：離屏，暖機 {SPEC.OFFSCREEN_WARM_FRAMES} 格＋量測 {args.frames} 格…")
                extra = run_offscreen(name, scenario, programs, args, folder)
    except BaseException:
        if not os.path.exists(os.path.join(folder, "meta.json")):   # nothing was measured: leave no half run behind
            shutil.rmtree(folder, ignore_errors=True)
        raise
    if batch["of"] > 1:
        extra["batch"] = dict(batch)
    extra["built"] = "no (--no-build)" if args.no_build else "yes"
    benchkit.write_host(folder, SPEC, name, started, git, patch, **extra)
    cli.print_summary(*benchkit.write_run(folder, SPEC, REPO), SPEC)
    return folder


def main():
    parser = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    sub = parser.add_subparsers(dest="command", required=True)
    r = sub.add_parser("run")
    r.add_argument("scenario", choices=sorted(SPEC.SCENARIOS))
    r.add_argument("--repeat", type=int, default=1, help="跑幾次（要下結論的比較，前後各 3 次）")
    r.add_argument("--baseline", action="store_true", help="把這次（這幾次）設成之後比較的基準")
    r.add_argument("--force", action="store_true", help=f"別的程式佔用顯示卡超過 {SPEC.CONTENTION_PCT}%%（不可信）時，還是設成基準")
    r.add_argument("--no-build", action="store_true", help="不重新建置，用上次建好的 benchmark 版")
    r.add_argument("--dump", default=os.environ.get("BENCH_SETTINGS", DEFAULT_DUMP), help="房間的設定檔（GET /api/window/settings 存下來的 JSON）")
    r.add_argument("--allow-4191", action="store_true", help="使用者的視窗沒開時，讓量測用的視窗用 4191 埠")
    r.add_argument("--warmup", type=float, default=SPEC.WARMUP_S, help=argparse.SUPPRESS)
    r.add_argument("--seconds", type=float, default=SPEC.MEASURE_S, help=argparse.SUPPRESS)
    r.add_argument("--frames", type=int, default=SPEC.OFFSCREEN_FRAMES, help=argparse.SUPPRESS)
    cli.add_commands(sub)
    sub.choices["baseline"].add_argument("--force", action="store_true",
                                         help=f"別的程式佔用顯示卡超過 {SPEC.CONTENTION_PCT}%%（不可信）時，還是設成基準")
    j = sub.add_parser("rejudge", help="不用顯示卡：從一次執行的原始記錄重算表格、數字和報表（照現在的 bench_spec.py）")
    j.add_argument("runs", nargs="+", help="同一批 --repeat 的其他幾次會自動算進來")
    args = parser.parse_args()

    if args.command == "run":
        if not os.path.exists(args.dump):
            sys.exit(f"找不到房間的設定檔：{args.dump}（用 --dump 指定，或設 BENCH_SETTINGS）")
        programs = build(args.no_build)
        folders, batch = [], {"first": None, "n": 0, "of": args.repeat}
        for i in range(args.repeat):
            batch.update(n=i + 1)
            folders.append(run_once(args.scenario, programs, args, batch))
        # The normal build (target/release) was never touched: nothing to put back.
        if args.baseline:
            mark_baseline(folders, args.force)
        elif benchkit.baseline_for(RUNS, args.scenario):  # there is a baseline: say right away what changed
            cli.compare(benchkit.baseline_for(RUNS, args.scenario), folders, SPEC, REPO, COMPARE)
    elif args.command == "baseline" and args.run:
        mark_baseline(benchkit.repeats(args.run), args.force)
    elif args.command == "rejudge":
        for folder in benchkit.core.unique(f for run in args.runs for f in benchkit.repeats(run)):
            rejudge(folder)
    else:
        sys.exit(cli.run_command(args, SPEC, REPO, RUNS, COMPARE))


if __name__ == "__main__":
    main()
