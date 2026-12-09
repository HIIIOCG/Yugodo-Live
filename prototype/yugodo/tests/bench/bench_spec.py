"""The benchmark standard of yugodo (the live room's render performance).

Field reference: references/spec-reference.md in the report-benchmark skill.
How to run and compare: the "效能基準" section of prototype/yugodo/docs/window.md.

Two routes measure the same frame path (`Gpu::encode_scene`):

* "offscreen": `tests/bench.rs` draws the room without a window through
  `Gpu::bench_frame`, one frame at a time, waiting for the GPU after each. The
  per-pass GPU times are the cleanest numbers here; there is no UI, no window
  animation and no display.
* "window": a real viewer window of the benchmark build, the room restored into
  it over the control API, vsync off. This is where the CPU side shows: UI,
  animation, encoding the draw calls, submit, present, frames per second.

A run's frames.csv has one row per frame with the same columns on both routes;
columns a route cannot measure are left empty.
"""
SPEC_VERSION = "yugodo.bench/1"   # raise the number when a number's meaning changes
TITLE = "yugodo 渲染效能報表"
REPORT_COMMAND = "python prototype/yugodo/tests/bench/bench.py report {run}"
STORY_INTRO = "每畫一格，都走過下面這幾步（先是程式這一側，再是顯示卡）："

# Offscreen route: frames, not seconds (each frame waits for the GPU).
OFFSCREEN_WARM_FRAMES = 60
OFFSCREEN_FRAMES = 600
# Window route: seconds, counted from the first frame after the room is restored.
WARMUP_S = 10
MEASURE_S = 30
BUDGET_MS = 1000 / 60                # one frame at 60 fps

SIZE = (1920, 1080)                  # the 3D picture in physical pixels, on both routes
WINDOW_BAR = 34.3                    # the window's top bar, in the screen's scaled units (60 px at 175%)
OFFSCREEN_VIEW = "352,14,0.75"       # yaw, pitch, distance on the whole room (tests/bench.rs BENCH_VIEW)
WINDOW_VIEW = {"reset": 1, "preset": "body", "yaw": -10, "pitch": 12, "dist": 0.6}
SUN = {"az": 197, "el": 38}          # window route; the offscreen route takes the sun from the settings dump
CROWD = 350
# The eight bundled VRoid models of the street crowd (same list as tests/bench.rs).
CROWD_MODELS = ("vroid-hairsample-female/HairSample_Female.vrm,vroid-hairsample-male/HairSample_Male.vrm,"
                "shapell-vrm1/shapell.vrm,vroid-fumiriya/Sakurada_Fumiriya.vrm,vroid-sample-shibu/AvatarSample_D.vrm,"
                "vroid-sample-vivi/AvatarSample_E.vrm,vroid-sample-vita/AvatarSample_F.vrm,vroid-sample-victoria/AvatarSample_G.vrm")

# Picture settings by their node parameter names (fx/src/settings.rs): renderer 0 forward,
# 1 deferred; gi_mode 0 real time, 1 baked, 2 baked + ray-traced reflections.
_ROOM = {"renderer": 1, "gi_mode": 2, "render_scale": 0.75, "upscale": 1}

SCENARIOS = {
    "room": {"title": "直播房間，延遲渲染＋烘焙 GI",
             "about": "現在直播用的設定：延遲渲染、烘焙的反彈光加光追反射、畫面先用 75% 解析度畫再升頻。房間外有 350 個路人和車流。"
                      "不開視窗，只量顯示卡畫一格的每一段。這是主要比較對象。",
             "route": "offscreen", "fx": _ROOM, "crowd": CROWD, "traffic": 1},
    "forward-live": {"title": "前向＋即時 GI（舊的畫法）",
                     "about": "改用延遲渲染之前的畫法：前向渲染、4 倍 MSAA、反彈光每一格用光追重算。用來看新畫法省了多少。",
                     "route": "offscreen", "fx": {"renderer": 0, "gi_mode": 0}, "crowd": CROWD, "traffic": 1},
    "deferred-live": {"title": "延遲＋即時 GI",
                      "about": "延遲渲染，但反彈光不用烘焙的、每一格用光追重算。和主要情境相減，就是烘焙省下的時間。",
                      "route": "offscreen", "fx": {**_ROOM, "gi_mode": 0}, "crowd": CROWD, "traffic": 1},
    "deferred-full": {"title": "延遲 100% 解析度",
                      "about": "和主要情境一樣，但不降解析度（100% 直接畫）。和主要情境相減，就是 75% 升頻省下的時間。",
                      "route": "offscreen", "fx": {**_ROOM, "render_scale": 1.0}, "crowd": CROWD, "traffic": 1},
    "empty": {"title": "空房間（沒有人群和車）",
              "about": "和主要情境一樣的設定，但房間外沒有路人也沒有車。和主要情境相減，就是人群和車流的成本。",
              "route": "offscreen", "fx": _ROOM, "crowd": 0, "traffic": 0},
    "window": {"title": "真的視窗：直播房間（程式這一側）",
               "about": "開一個真的視窗，把房間、路人、車流、貓都還原進去，設定和主要情境相同，鏡頭固定，垂直同步關掉。"
                        "看程式自己（介面、動畫、排繪圖指令、送出）花多少時間，以及每秒幾格。",
               "route": "window", "fx": _ROOM, "crowd": CROWD, "traffic": 1, "pet": 1},
    "window-turn": {"title": "真的視窗：鏡頭轉動",
                    "about": "和「真的視窗」一樣，但量測時鏡頭左右來回轉（每 10 秒一個來回，左右各 60 度），看畫面在動的時候會不會變慢。",
                    "route": "window", "fx": _ROOM, "crowd": CROWD, "traffic": 1, "pet": 1,
                    "turn": {"period_s": 10, "degrees": 60, "hz": 20}},
}

# MARK: What the frame is made of

# GPU passes (names given to fx::GpuTimer::begin) grouped into the stages of a frame, in the
# order they run. A name ending in * is a prefix. The runner adds each group up into one
# column of frames.csv; every pass by itself is in passes.csv.
PASS_GROUPS = [
    ("g_shadow_us", "G1.shadow", "陰影貼圖（太陽、角色、燈）", ["shadow scene", "shadow city", "shadow characters", "lamp shadows"]),
    ("g_gbuffer_us", "G2.gbuffer", "幾何資料（G-buffer）", ["gbuffer"]),
    ("g_rt_us", "G3.rt", "光追陰影與反射＋降噪", ["rt trace*", "rt temporal", "rt denoise*"]),
    ("g_gi_us", "G4.gi", "環境光遮蔽與反彈光", ["ao depth", "ao gi", "rt gi", "ao resolve", "gi denoise"]),
    ("g_scene_us", "G5.scene", "場景上色（主要的一趟）", ["scene", "ssr colour", "distance"]),
    ("g_sky_us", "G6.sky", "燈的光暈與空氣感", ["lamp glow", "atmosphere"]),
    ("g_taa_us", "G7.taa", "升頻與抗鋸齒（TAA）", ["taa upscale", "taa sharpen"]),
    ("g_post_us", "G8.post", "風格後製（Yugo、泛光、調色）", ["yugo *", "bloom *", "composite", "fxaa"]),
    ("g_present_us", "G9.present", "貼到視窗並畫介面", ["present"]),
]
PASS_OTHER = ("g_other_us", "G0.gpu", "還沒歸類的")   # a pass no group names lands here, so nothing is lost
# quiet.csv: the frames whose GPU total is within this factor of the run's 10th percentile,
# i.e. the frames no other program cut into. The "where does the GPU time go" bars use it.
QUIET_FACTOR = 1.3
# Spans and sums of the others, not parts: the frame span and the checkpoint segments ("seg: ",
# render.rs SEGMENT_PREFIX) overlap the passes; "CPU ..." are tests/bench.rs's CPU times in ms.
PASS_IGNORED = ["frame span*", "seg: *", "GPU total*", "CPU+wait*", "CPU *"]

# GPU timestamps are wall time: when another program's GPU work runs between two of our
# passes, it lands inside the frame span but outside every pass. frames.csv keeps that as
# g_interrupt_us = frame span − the stages inside it (render.rs FRAME_SPAN: from the first
# command to the end of TAA, so post and present are outside). Shown, never judged.
FRAME_SPAN = ["frame span*"]
INTERRUPT = ("g_interrupt_us", "G0.gpu", "被別的程式打斷的時間")
SPAN_GROUPS = [g[0] for g in PASS_GROUPS if g[0] not in ("g_post_us", "g_present_us")]
# A run is not trusted when another program used more than this share of the GPU (nvidia-smi
# pmon SM %, at the start or the end). Our own programs do not count; the user's window does.
CONTENTION_PCT = 30
OWN_PROCESSES = ("bench-", "yugodo-bench")   # bench-test.exe (offscreen), yugodo-bench.exe (window route)
CONTENTION_CHECK = f"沒有別的程式佔用顯示卡超過 {CONTENTION_PCT}%（超過就不可信）"

# The scene pass split by what is drawn (perf::split, timestamps between draws).
SPLITS = [
    ("s_props_us", "S1.props", "房間道具（PBR）", "pbr models (props)"),
    ("s_crowd_us", "S2.crowd", "路人與車（instanced）", "instanced (crowd, traffic)"),
    ("s_blended_us", "S3.blended", "半透明的東西", "blended"),
    ("s_mtoon_us", "S4.mtoon", "角色（MToon）", "mtoon models"),
]

# CPU steps of a window frame (names given to perf::mark), in the order they run.
CPU_GROUPS = [
    ("c_ui_us", "C1.ui", "介面", ["ui"]),
    ("c_commit_us", "C2.commit", "套用設定變更", ["commit"]),
    ("c_animate_us", "C3.animate", "動畫（角色、路人、車、貓）", ["animate", "animate: *"]),   # window.rs times its parts as `animate: …`
    ("c_acquire_us", "C4.acquire", "等下一張畫布", ["acquire (wait)"]),
    ("c_models_us", "C5.models", "列出要畫的東西", ["models"]),
    ("c_screen_us", "C6.screen", "房間裡螢幕上的畫面", ["screen"]),
    ("c_encode_us", "C7.encode", "排出每一趟的繪圖指令", ["scene: *", "draw: start", "draw: probe", "draw: overlay"]),
    ("c_finish_us", "C8.finish", "指令收尾（wgpu 檢查並轉成 DX12）", ["draw: finish"]),
    ("c_submit_us", "C9.submit", "送給顯示卡", ["draw: submit", "submit"]),
    ("c_present_us", "C10.present", "交給螢幕", ["present"]),
]

PROBES = {
    "P0.frame": "一格的全部時間：離屏量測是 Gpu::bench_frame 從開始到顯示卡畫完；真的視窗是這一格和上一格之間隔多久（Viewer::frame）",
    "G0.gpu": "顯示卡畫一格的時間：有名字的每一趟（pass）開始和結束的時間戳相減，照階段加起來；整格範圍（frame span）裡不屬於任何一趟的時間另外列成「被別的程式打斷的時間」，不判定",
    "S0.system": "每秒從外面看一次這個視窗的程式：用了多少 CPU 時間、多少記憶體",
}
PROBES.update({probe: f"顯示卡花在「{label}」的時間（{'、'.join(names)}）" for _, probe, label, names in PASS_GROUPS})
PROBES.update({probe: f"場景上色那一趟裡，畫「{label}」的時間（{name}）" for _, probe, label, name in SPLITS})
PROBES.update({probe: f"程式（主執行緒）花在「{label}」的時間（{'、'.join(names)}）" for _, probe, label, names in CPU_GROUPS})

FILES = {"frames.csv": "每一格一列：整格時間、顯示卡各階段、程式各步驟（已照上面的分組加總）",
         "quiet.csv": "frames.csv 裡顯示卡沒被別的程式打斷的那些格（整格時間在第 10 百分位的 1.3 倍以內）",
         "passes.csv": "每一格一列：顯示卡每一趟、程式每一步的原始時間（沒有加總）",
         "system.csv": "每秒一列：程式用掉的 CPU 時間、記憶體（只有真的視窗）",
         "trace.json": "視窗交出來的原始記錄（只有真的視窗）",
         "offscreen.jsonl": "tests/bench.rs 寫出的原始記錄，每一格一行（只有離屏量測）"}


def _is_window(ctx):
    return ctx.scenario.get("route") == "window"


def _not_window_run(ctx):
    return not _is_window(ctx)


def _has(column):
    """The run measured this column at all (a pass that never ran has no numbers)."""
    return lambda ctx: any(r.get(column) for r in ctx.window("frames"))


def _low_fps(ctx):
    from benchkit.core import percentile
    rows = ctx.window("frames")
    slow = percentile([r["frame_us"] for r in rows if r.get("frame_us")], 99)
    return (1e6 / slow if slow else None), rows, "frames.csv"


def _metric(key, name, unit, digits, probe, calc, source, formula, explain, better=None, tol_rel=0.0, tol_abs=0.0, **more):
    return dict(key=key, name=name, unit=unit, digits=digits, probe=probe, calc=calc, source=source, formula=formula,
                explain=explain, better=better, tol_rel=tol_rel, tol_abs=tol_abs, **more)


NOISY = "別的程式（使用者開著的視窗、Warudo）和量測共用顯示卡時，這個數字會忽大忽小，所以只列出來，不拿來判定變好變差。"


def _pair(prefix, column, label, probe, explain, tol=(0.06, 0.10), tol_abs=0.05, digits=2, when=None, judge=(True, True)):
    """The usual and the slowest-5% of one column, in ms. `judge`: whether each of the two
    counts in a comparison (a number other programs on the GPU push around does not)."""
    out = []
    for p, words, rel, judged in ((50, "一般", tol[0], judge[0]), (95, "最慢的 5%", tol[1], judge[1])):
        out.append(_metric(f"{prefix}_p{p}_ms", f"{label}（{words}）", "ms", digits, probe,
                           dict(kind="percentile", table="frames", column=column, p=p, scale=0.001),
                           f"frames.csv: {column}", f"{column} 的第 {p} 百分位 ÷ 1000", explain if judged else f"{explain}{NOISY}",
                           "lower" if judged else None, rel, tol_abs, **({"when": when} if when else {})))
    return out


def _gpu_stages(ctx):
    """Each named stage's usual time, added up. A stage's median stays put when another
    program takes the GPU for a moment (that hits one stage of one frame), where the median
    of the frame totals does not. Passes no stage names (g_other_us) and the time between
    passes (g_interrupt_us) are left out."""
    from benchkit.core import percentile
    rows = ctx.window("frames")
    total = 0.0
    for column in [g[0] for g in PASS_GROUPS]:
        values = [r[column] for r in rows if r.get(column) is not None]
        total += percentile(values, 50) or 0.0
    return (total / 1000 if rows else None), rows, "frames.csv"


def _named_per_frame(rows):
    """Each frame's named stages added up (µs); frames without any are skipped."""
    out = []
    for r in rows:
        values = [r.get(g[0]) for g in PASS_GROUPS if r.get(g[0]) is not None]
        if values:
            out.append(sum(values))
    return out


def _gpu_named(p):
    def calc(ctx):
        from benchkit.core import percentile
        rows = ctx.window("frames")
        v = percentile(_named_per_frame(rows), p)
        return (v / 1000 if v is not None else None), rows, "frames.csv"
    return calc


def _gpu_interrupt(p):
    """frames.csv's g_interrupt_us (a run made before it existed: `bench.py rejudge` adds it)."""
    def calc(ctx):
        from benchkit.core import percentile
        rows = ctx.window("frames")
        v = percentile([r[INTERRUPT[0]] for r in rows if r.get(INTERRUPT[0]) is not None], p)
        return (v / 1000 if v is not None else None), rows, "frames.csv"
    return calc


NAMED = "frames.csv: g_shadow_us … g_present_us（不含 g_other_us、g_interrupt_us）"
NOT_JUDGED = "這是別的程式插隊佔掉的時間，不是我們的渲染，所以只列出來，永遠不拿來判定變好變差。"


METRICS = [
    _metric("gpu_ms", "顯示卡畫一格（各階段的一般值加起來）", "ms", 2, "G0.gpu", dict(kind="custom", fn=_gpu_stages),
            NAMED, "有名字的每個階段那一欄的第 50 百分位，全部加起來 ÷ 1000",
            "顯示卡畫完一格要多久。每個階段先各取一般值再加起來，所以別的程式偶爾插隊不會影響它；"
            "兩趟之間被別的程式插隊的時間不算進來（另外列成「被別的程式打斷的時間」）。判斷渲染有沒有變快，看這個數字。",
            "lower", 0.04, 0.10, when=_not_window_run),
    _metric("gpu_win_ms", "顯示卡畫一格（各階段的一般值加起來）", "ms", 2, "G0.gpu", dict(kind="custom", fn=_gpu_stages),
            NAMED, "有名字的每個階段那一欄的第 50 百分位，全部加起來 ÷ 1000",
            "真的視窗一格接一格不停地畫，和使用者開著的視窗一直在搶顯示卡，場景上色那一趟會被拖長。" + NOISY, when=_is_window),
    _metric("gpu_p10_ms", "顯示卡畫一格（沒被打斷的時候）", "ms", 2, "G0.gpu", dict(kind="custom", fn=_gpu_named(10)),
            NAMED, "每一格把有名字的階段加起來，取第 10 百分位 ÷ 1000",
            "最順的那十分之一畫格：顯示卡沒被別的程式打斷時畫一格要多久（只加有名字的階段）。", "lower", 0.04, 0.10),
    *[_metric(f"gpu_p{p}_ms", f"顯示卡畫一格・每格各段加起來（{words}）", "ms", 2, "G0.gpu", dict(kind="custom", fn=_gpu_named(p)),
              NAMED, f"每一格把有名字的階段加起來，取第 {p} 百分位 ÷ 1000",
              "每一格各段（有名字的 pass）加起來的時間。不含兩趟之間被別的程式插隊的時間，但一段裡面被插隊還是會算進來。" + NOISY)
      for p, words in ((50, "一般"), (95, "最慢的 5%"))],
    _metric("gpu_interrupt_ms", f"{INTERRUPT[2]}（一般，不判定）", "ms", 2, "G0.gpu", dict(kind="custom", fn=_gpu_interrupt(50)),
            "frames.csv: g_interrupt_us", "g_interrupt_us（frame span − 裡面的各段）的第 50 百分位 ÷ 1000",
            "整格範圍（frame span，從第一個指令到 TAA 結束）裡不屬於任何一趟的時間。顯示卡的時間戳是牆上時間，"
            "別的程式在我們兩趟之間用顯示卡，就會落在這裡。" + NOT_JUDGED),
    _metric("gpu_interrupt_p95_ms", f"{INTERRUPT[2]}（最慢的 5%，不判定）", "ms", 2, "G0.gpu", dict(kind="custom", fn=_gpu_interrupt(95)),
            "frames.csv: g_interrupt_us", "g_interrupt_us 的第 95 百分位 ÷ 1000", "同上，最常被打斷的那 5% 畫格。" + NOT_JUDGED),
    *_pair("frame", "frame_us", "一格從頭到尾", "P0.frame",
           "離屏量測：程式排指令加上等顯示卡畫完，一格一格做，所以比真的視窗慢。真的視窗：兩格之間隔多久（垂直同步關掉）。",
           tol=(0.15, 0.30), tol_abs=1.0),
    _metric("fps", "每秒幾格", "格", 1, "P0.frame", dict(kind="rate", table="frames"),
            "frames.csv: 列數", "量測區間內的列數 ÷ 量測秒數", "垂直同步關掉時視窗每秒畫幾格。直播要 60 格。使用者自己的視窗開著時，兩個視窗分同一張顯示卡，這個數字會低很多。", "higher", 0.20, 7.0,
            when=_is_window),
    _metric("low_fps", "最慢的 1% 換算每秒幾格", "格", 1, "P0.frame", dict(kind="custom", fn=_low_fps),
            "frames.csv: frame_us", "1 000 000 ÷ frame_us 的第 99 百分位", "最慢的那 1% 畫格如果一直持續，等於每秒幾格。比平均更能看出卡頓。",
            "higher", 0.30, 8.0, when=_is_window),
    _metric("over_budget_pct", "超過 16.7 ms 的畫格", "%", 1, "P0.frame",
            dict(kind="share", table="frames", where=("frame_us", ">", BUDGET_MS * 1000)),
            "frames.csv: frame_us", "frame_us 超過 16 667 的列 ÷ 全部列", "超過 60 格一格可用的時間，直播就會掉格。", "lower", tol_abs=6.0,
            when=_is_window),
    *_pair("cpu", "cpu_us", "程式做一格（不含等待）", "P0.frame",
           "程式自己準備並送出一格的時間：介面、列出要畫的東西、排指令、送出。不含動畫、等畫布和交給螢幕。",
           tol=(0.22, 0.30), tol_abs=0.2, when=_is_window),
    _metric("cpu_pct", "CPU 使用量（全部執行緒）", "%", 0, "S0.system", dict(kind="counter_rate", table="system", column="cpu_ms", scale=0.1),
            "system.csv: cpu_ms, t_ms", "Δcpu_ms ÷ Δt_ms × 100（100% = 一個核心）", "整個程式用掉多少 CPU（路人的動畫分給多個執行緒算，所以會超過 100%）。",
            "lower", 0.10, 15.0, when=_is_window),
    _metric("memory_peak_mb", "記憶體最多用到", "MB", 0, "S0.system",
            dict(kind="sample_max", table="system", column="private_bytes", scale=1 / 2**20),
            "system.csv: private_bytes", "private_bytes 的最大值 ÷ 2²⁰", "程式自己佔用的記憶體（private bytes）。", "lower", 0.05, 50.0,
            when=_is_window),
    _metric("draw_calls", "一格幾次繪圖呼叫", "次", 0, "P0.frame", dict(kind="mean", table="frames", column="draw_calls"),
            "frames.csv: draw_calls", "draw_calls 的平均", "場景、貼到視窗、介面加起來的繪圖呼叫次數。場景內容變了這個數字才會變。", when=_is_window),
    _metric("triangles_m", "一格幾個三角形", "百萬個", 2, "P0.frame", dict(kind="mean", table="frames", column="triangles", scale=1e-6),
            "frames.csv: triangles", "triangles 的平均 ÷ 10⁶", "送給顯示卡的三角形數量。", when=_is_window),
]
# In a real window these two swing with whatever else is on the GPU (measured: 13.1 ms ± 1.3
# over three runs, against 1.37 ms ± 0.01 offscreen): judged offscreen, only shown for a window.
WINDOW_UNSTEADY = ("g_scene_us", "s_props_us")
for _column, _probe, _label, *_ in PASS_GROUPS + SPLITS:
    _steady = _column not in WINDOW_UNSTEADY
    METRICS += _pair(_column[:-3], _column, _label, _probe, PROBES[_probe] + "。", tol=(0.06, 0.15), tol_abs=0.03, digits=3,
                     when=_has(_column) if _steady else _not_window_run, judge=(True, False))
    if not _steady:
        METRICS += _pair(_column[:-3] + "_win", _column, _label, _probe, PROBES[_probe] + "。", digits=3, when=_is_window, judge=(False, False))
# CPU steps: waiting for the surface is not work (not judged); encoding swings more than the rest.
CPU_TOLERANCES = {"c_encode_us": (0.32, 0.35)}
for _column, _probe, _label, _names in CPU_GROUPS:
    METRICS += _pair(_column[:-3], _column, _label, _probe, PROBES[_probe] + "。", tol=CPU_TOLERANCES.get(_column, (0.22, 0.30)), tol_abs=0.05,
                     digits=3, when=_is_window, judge=(_column != "c_acquire_us",) * 2)

HEADLINE = ["gpu_ms", "gpu_win_ms", "gpu_p10_ms", "gpu_p50_ms", "gpu_p95_ms", "gpu_interrupt_ms", "frame_p50_ms", "fps", "low_fps", "cpu_p50_ms", "c_finish_p50_ms", "c_animate_p50_ms", "g_scene_p50_ms", "g_scene_win_p50_ms"]


def _not_window(key, scenario):
    return scenario.get("route") != "window"


def _facts(groups, budget=True):
    scale = ("budget", BUDGET_MS, "一格時間") if budget else None
    facts = []
    for column, _, label, *_ in groups:
        facts.append((label, f"{column[:-3]}_p50_ms", scale))
        if column in WINDOW_UNSTEADY:
            facts.append((label, f"{column[:-3]}_win_p50_ms", scale))
    return facts


def _by(*columns):
    return [g for g in PASS_GROUPS if g[0] in columns]


STEPS = [
    {"title": "準備這一格：介面、設定、動畫",
     "about": {"*": "視窗每一格先做這些（Viewer::frame，src/window.rs）：build_ui 畫介面、commit 套用設定、animate 更新角色、路人、車和貓的姿勢。"
                    "離屏量測沒有視窗，這一步不量。"},
     "facts": _facts(CPU_GROUPS[:3]), "skip": _not_window},
    {"title": "排出繪圖指令並送給顯示卡",
     "about": {"*": "Gpu::draw_window → Gpu::encode_scene（src/render.rs）把陰影、G-buffer、光追、場景、後製每一趟的指令排好，"
                    "encoder.finish 收尾，queue.submit 送出，presenter.present 交給螢幕。離屏量測只量顯示卡，這一步不量。"},
     "facts": [("程式做一格（不含等待）", "cpu_p50_ms", ("budget", BUDGET_MS, "一格時間")),
               ("程式做一格（最慢的 5%）", "cpu_p95_ms", ("budget", BUDGET_MS, "一格時間"))] + _facts(CPU_GROUPS[4:9]),
     "skip": _not_window,
     "breakdown": {"table": "frames", "total_column": "frame_us", "total_probe": "P0.frame", "scale": 0.001, "unit": "ms",
                   "title": "一格的 {total}，程式這一側花在哪裡", "about": "照執行的順序。「其他」是兩格之間沒被標記的時間（處理指令、視窗事件）。只有真的視窗有這些數字。",
                   "parts": [{"column": c, "probe": p, "label": l, "metrics": [f"{c[:-3]}_p50_ms", f"{c[:-3]}_p95_ms"]} for c, p, l, _ in CPU_GROUPS]}},
    {"title": "顯示卡：陰影和幾何資料",
     "about": "先從太陽和燈的方向畫陰影貼圖（ScenePbr::encode_shadow_passes、LampFx 的 lamp shadows），延遲渲染再把每個像素的位置、法線、材質畫進 G-buffer（Deferred::encode_gbuffer）。",
     "facts": _facts(_by("g_shadow_us", "g_gbuffer_us"))},
    {"title": "顯示卡：光線追蹤、反彈光與降噪",
     "about": "半解析度打光線算陰影和反射，再用前幾格的結果和三次濾波把雜點抹掉（Deferred::encode_rt）；環境光遮蔽和反彈光在 ScreenGi::encode。烘焙 GI 時反彈光直接查表，這裡就少做。",
     "facts": _facts(_by("g_rt_us", "g_gi_us"))},
    {"title": "顯示卡：場景上色",
     "about": "把房間道具、角色、路人、車和半透明的東西真正畫出顏色（encode_scene 的 scene 這一趟），然後加上燈的光暈和空氣感（atmosphere）。",
     "facts": _facts(_by("g_scene_us", "g_sky_us")) + _facts(SPLITS, budget=False)},
    {"title": "顯示卡：升頻、風格後製、貼上視窗",
     "about": "TAA 把低解析度的畫面升回原尺寸並抗鋸齒（Deferred::encode_resolve），Yugo 風格後製和調色（fx::YugoStylePost、fx::PostFx），最後貼到視窗並畫上介面（draw_window_inner 的 present）。",
     "facts": _facts(_by("g_taa_us", "g_post_us", "g_present_us"))},
    {"title": "整格加起來", "cost": True, "heading": "一格的代價",
     "about": "以上全部加起來。顯示卡的時間不受垂直同步影響，是比較渲染改動最穩的數字；每秒幾格只有真的視窗才有。"
              "顯示卡的時間只加有名字的各段；兩趟之間「被別的程式打斷的時間」列在最上面的數字裡，標明不判定，比較時也不算。",
     "facts": [("顯示卡畫一格（各階段的一般值加起來）", "gpu_ms", ("budget", BUDGET_MS, "一格時間")),
               ("顯示卡畫一格（各階段的一般值加起來）", "gpu_win_ms", ("budget", BUDGET_MS, "一格時間")),
               ("顯示卡畫一格（沒被打斷的時候）", "gpu_p10_ms", ("budget", BUDGET_MS, "一格時間")),
               ("每格各段加起來（一般）", "gpu_p50_ms", ("budget", BUDGET_MS, "一格時間")),
               ("每格各段加起來（最慢的 5%）", "gpu_p95_ms", ("budget", BUDGET_MS, "一格時間")),
               ("一格從頭到尾（一般）", "frame_p50_ms", ("budget", BUDGET_MS, "一格時間")),
               ("一格從頭到尾（最慢的 5%）", "frame_p95_ms", ("budget", BUDGET_MS, "一格時間")),
               ("每秒幾格", "fps", ("times", 60, "倍的 60 格")),
               ("最慢的 1% 換算每秒幾格", "low_fps", None),
               ("超過 16.7 ms 的畫格", "over_budget_pct", None),
               ("CPU 使用量（全部執行緒）", "cpu_pct", ("max", 100, "一個核心 = 100%")),
               ("記憶體最多用到", "memory_peak_mb", None),
               ("一格幾次繪圖呼叫", "draw_calls", None), ("一格幾個三角形", "triangles_m", None)],
     "breakdown": {"table": "quiet", "total_column": "gpu_us", "total_probe": "G0.gpu", "scale": 0.001, "unit": "ms",
                   "title": "顯示卡這 {total} 花在哪裡",
                   "about": "照一格裡執行的順序。長條是每格平均花在這一段的時間，只算顯示卡沒被別的程式打斷的那些格（quiet.csv）。",
                   "other_label": PASS_OTHER[2],
                   "parts": [{"column": c, "probe": p, "label": l, "metrics": [f"{c[:-3]}_p50_ms", f"{c[:-3]}_p95_ms"]} for c, p, l, _ in PASS_GROUPS]}},
]
# `about` given per scenario: one text for all of them.
for _step in STEPS:
    if isinstance(_step["about"], dict):
        _step["about"] = _step["about"]["*"]

CHARTS = [
    {"title": "顯示卡畫一格", "sub": "那一秒裡各格的一般值，和最慢的 5%", "unit": "ms", "ref": BUDGET_MS, "ref_label": "60 格的一格只有 16.7 ms",
     "series": [{"name": "一般", "table": "frames", "column": "gpu_us", "agg": "p50", "scale": 0.001},
                {"name": "最慢的 5%", "table": "frames", "column": "gpu_us", "agg": "p95", "scale": 0.001}]},
    {"title": "一格從頭到尾", "sub": "那一秒裡各格的一般值，和最慢的 5%", "unit": "ms", "ref": BUDGET_MS, "ref_label": "16.7 ms",
     "series": [{"name": "一般", "table": "frames", "column": "frame_us", "agg": "p50", "scale": 0.001},
                {"name": "最慢的 5%", "table": "frames", "column": "frame_us", "agg": "p95", "scale": 0.001}]},
    {"title": "場景上色那一趟", "sub": "那一秒裡各格的一般值", "unit": "ms",
     "series": [{"name": "場景上色", "table": "frames", "column": "g_scene_us", "agg": "p50", "scale": 0.001}]},
]


# MARK: Is the run trustworthy, and what may be compared

def _others(meta, when):
    """Share of the GPU other programs were using (nvidia-smi pmon, % of time), summed."""
    users = (meta.get(when) or {}).get("gpu_others") or []
    return sum(u.get("sm_pct", 0) for u in users), "、".join(f"{u['name']} {u.get('sm_pct', 0)}%" for u in users) or "沒有"


def _check_others(ctx, values):
    start, words = _others(ctx.run["meta"], "conditions_start")
    end, words_end = _others(ctx.run["meta"], "conditions_end")
    return max(start, end) <= 25, f"開始時：{words}；結束時：{words_end}"


def contenders(meta):
    """Other programs above CONTENTION_PCT at the start or the end of the run: [(when, name, sm_pct)].
    Our own programs (OWN_PROCESSES) do not count; the user's window (yugodo*) does."""
    out = []
    for when, words in (("conditions_start", "開始時"), ("conditions_end", "結束時")):
        for u in (meta.get(when) or {}).get("gpu_others") or []:
            name = u.get("name", "?")
            if not name.lower().startswith(OWN_PROCESSES) and (u.get("sm_pct") or 0) > CONTENTION_PCT:
                out.append((words, name, u.get("sm_pct")))
    return out


def _check_contention(ctx, values):
    found = contenders(ctx.run["meta"])
    if not found:
        return True, f"沒有別的程式超過 {CONTENTION_PCT}%"
    return False, "不可信：" + "；".join(f"{words} {name} {pct}%" for words, name, pct in found)


def _check_steady(limit):
    """The slowest 5% of frames against the usual one: other programs taking the GPU in
    turns show up as a few frames many times slower."""
    def check(ctx, values):
        quiet, usual = values.get("gpu_p10_ms"), values.get("gpu_p50_ms")
        if not quiet or usual is None:
            return True, "沒有量到"
        return usual <= quiet * limit, f"一般的一格是沒被打斷時的 {usual / quiet:.1f} 倍（上限 {limit:g} 倍）"
    return check


def _check_size(ctx, values):
    size = ctx.run["meta"].get("device", {}).get("scene_size") or [0, 0]
    ok = all(abs((a or 0) - b) <= b * 0.02 for a, b in zip(size, SIZE))
    return ok, f"{size[0]}×{size[1]}（標準是 {SIZE[0]}×{SIZE[1]}）"


def _check_frames(ctx, values):
    n = len(ctx.window("frames"))
    return n >= 300, f"{n} 格"


def _check_vsync(ctx, values):
    if not _is_window(ctx):
        return True, "離屏量測沒有垂直同步"
    return ctx.run["meta"].get("settings", {}).get("vsync") is False, f"vsync = {ctx.run['meta'].get('settings', {}).get('vsync')}"


def _check_room(ctx, values):
    problems = ctx.run["meta"].get("restore_problems") or []
    return not problems, "；".join(problems) or "房間、路人、車流都還原了"


CHECKS = [
    {"what": "用正式（release）版量", "fn": lambda ctx, v: (ctx.run["meta"].get("app", {}).get("configuration") == "release",
                                                       ctx.run["meta"].get("app", {}).get("configuration", "?"))},
    {"what": "量到足夠的畫格", "fn": _check_frames},
    {"what": "量得到顯示卡每一趟的時間", "fn": lambda ctx, v: (v.get("gpu_p10_ms") is not None, "有" if v.get("gpu_p10_ms") is not None else "這台顯示卡不支援時間戳")},
    {"what": "垂直同步關掉（不然每秒幾格被螢幕限制）", "fn": _check_vsync},
    {"what": "房間照設定還原了", "fn": _check_room},
    {"what": "畫面大小和標準一樣", "fn": _check_size},
    {"what": "顯示卡沒有一直被別的程式打斷", "fn": _check_steady(5)},
    {"what": CONTENTION_CHECK, "fn": _check_contention},
    {"what": "顯示卡沒有被別的程式打斷", "severity": "warn", "fn": _check_steady(1.3)},
    {"what": "沒有別的程式在搶顯示卡", "severity": "warn", "fn": _check_others},
    {"what": "使用者自己的視窗沒開（它和量測共用顯示卡）", "severity": "warn", "fn": lambda ctx, v: (
        all((ctx.run["meta"].get(w) or {}).get("user_window_fps") is None for w in ("conditions_start", "conditions_end")),
        "、".join(f"{words}每秒 {(ctx.run['meta'].get(w) or {}).get('user_window_fps', '沒開')} 格"
                 for w, words in (("conditions_start", "開始時"), ("conditions_end", "結束時"))))},
]

COMPARABLE = [{"what": "顯示卡", "fn": lambda run: run["meta"].get("device", {}).get("gpu")},
              {"what": "畫面大小", "fn": lambda run: str(run["meta"].get("device", {}).get("scene_size"))},
              {"what": "房間的設定檔", "fn": lambda run: run["meta"].get("settings", {}).get("dump_sha256")}]


def describe_device(run):
    device = run["meta"].get("device", {})
    size = device.get("scene_size") or ["?", "?"]
    return f"{device.get('gpu', '?')}（驅動程式 {device.get('driver', '?')}，{device.get('os', '?')}），畫面 {size[0]}×{size[1]}"


def conditions(run):
    meta = run["meta"]
    settings = meta.get("settings", {})
    lines = [f"量法：{'真的視窗（垂直同步關）' if meta.get('route') == 'window' else '離屏（tests/bench.rs，一格一格等顯示卡畫完）'}",
             f"畫面設定：{settings.get('fx')}；路人 {settings.get('crowd')}、車流 {settings.get('traffic')}",
             f"房間設定檔：{settings.get('dump')}"]
    for when, words in (("conditions_start", "開始時"), ("conditions_end", "結束時")):
        total, users = _others(meta, when)
        c = meta.get(when) or {}
        lines.append(f"{words}別的程式佔用顯示卡：{users}；使用者自己的視窗每秒 {c.get('user_window_fps', '沒開')} 格")
    return lines
