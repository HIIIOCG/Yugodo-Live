"""The model quality standard of Yugodo (report-benchmark skill; field reference:
references/spec-reference.md there).

What is measured is one object of a feature pack (a prop: the headphones on the desk),
read from its JSON. Nothing is timed. A run's tables have one row for each part, each
group of parts, each finding of a checking tool; `t_ms` is only the row's number, and the
"measuring window" is the whole table. The numbers are counts and shares of problems,
so lower is better everywhere except where said.

The story has four steps, in the order a modeller builds: the shape, how the parts hold
together, the surface, and whether it follows the real thing. Then what it costs.

Thresholds and real-world ranges are first proposals (AI estimates, 2026-12-02), each
marked so in its explanation; the checks of a run say so too.
"""
SPEC_VERSION = "yugodo.model-quality/1"   # raise the number when a number's meaning changes
TITLE = "Yugodo 模型品質報表"
REPORT_COMMAND = "python tests/model-bench/bench.py report {run}"
STORY_INTRO = "照建模師做東西的順序，把這個模型看一遍："
THEME = "auto"

WARMUP_S = 0
MEASURE_S = 1          # not time: the tables' rows are numbered 0…, all inside this window

TOUCH_MM = 1.0         # model_probes.TOUCH_MM, said here because it is part of the standard

SCENARIOS = {
    "headphones": {
        "title": "書桌上的耳罩耳機",
        "about": "一副掛在支架上的耳罩耳機，放在書桌上。鏡頭會拉到 30 公分近看，所以它要像一件真的產品。",
        "settings": {"model": "subjects/headphones/blocks.json", "reference": "subjects/headphones/reference.json"},
        "one_piece": True,   # the stand, the headphones and the cable are one connected thing
        "hangs": True,       # parts hang (ear cups): "nothing underneath" is not a fault here
    },
    "sofa": {
        "title": "客廳的 L 型沙發",
        "about": "客廳裡坐三個人的布沙發，上面有抱枕和毯子。使用者近看舊版時說「看起來是假的」，之後另一個對話照建模師的做法重做。",
        "settings": {"model": "subjects/sofa/soft-box.json"},   # no reference sheet of a real sofa yet
        "one_piece": False,  # cushions, pillows and a throw lie on the frame: several things
        "hangs": False,
    },
}

# Observers: what looks at the model, each in one sentence.
PROBES = {
    "F0.file": "直接讀模型檔：每個零件是什麼形狀、多大、有沒有標示它是真實世界的什麼東西",
    "F1.joins": "照每個零件真正的形狀算距離：兩個零件的表面相距 1 毫米以內才算接在一起",
    "F2.curves": "同一種直的小零件一個接一個、排成一串會轉彎的線，就是用直塊湊出來的曲線",
    "N0.normal": "法線驗證工具 normal-audit：邊角有沒有圓角、表面凹凸的深淺和粗細在不在真實材質的範圍",
    "R0.rough": "粗糙度驗證工具 rough-check：寫了粗糙度卻沒有作用的零件",
    "T0.texel": "貼圖密度驗證工具 texel-audit：每公尺表面有幾格貼圖",
    "C0.contact": "物理接觸檢查 contact_check：用引擎真正畫出來的網格，算零件互相插進去多深、下面有沒有東西撐",
    "S0.sheet": "真品對照表：這種東西在真實世界該有哪些部位、各部位多大，拿模型一項一項對",
}

FILES = {
    "parts.csv": "每個零件一列：形狀、是不是基本形狀、有沒有標示、屬於哪一串假曲線、和哪一群接在一起、大小",
    "curves.csv": "每一條用直塊湊的曲線一列：用了幾個零件、多長、總共轉了幾度",
    "groups.csv": "每一群接在一起的零件一列：幾個零件、是不是本體",
    "normal.csv": "法線驗證每一筆發現一列：哪一種檢查、算不算不通過、哪個零件",
    "surface.csv": "用到的每種材質一列：凹凸的傾斜度和粗細、真實範圍、通不通過、超出上限幾倍",
    "rough.csv": "粗糙度驗證每一筆發現一列",
    "texel.csv": "用到的每種材質一列：每公尺幾格貼圖",
    "contact.csv": "物理接觸每一筆發現一列：互相插進去（多深）或下面沒東西撐（差多遠）",
    "reference.csv": "真品對照表每一項一列：該有的部位找不找得到、尺寸在不在真品範圍",
    "codes.json": "表格裡的代號對照（形狀、材質、檢查種類）",
    "model.json": "這次量的模型檔原樣",
    "reference.json": "這次用的真品對照表原樣",
    "normal-audit.json": "normal-audit 的完整輸出", "normal-audit.md": "normal-audit 的報告",
    "texel-audit.json": "texel-audit 的完整輸出", "texel-audit.md": "texel-audit 的報告",
    "rough-check.txt": "rough-check 的完整輸出", "contact-check.txt": "contact_check 的完整輸出",
}

# Codes used in the tables (also written to each run's codes.json).
NORMAL_CHECKS = ["normals", "facets", "sharp_edges", "fold_strips", "relief_slope", "relief_size", "flat"]
ROUGH_KINDS = ["unlabelled", "ignored_roughness", "unknown_object", "other"]
CONTACT_KINDS = {"CLIPS": 1, "FLOATS": 2, "SINKS": 3}

ESTIMATE = "這個標準是第一版提案（AI 估計，還沒有對過出處）。"


def _metric(key, name, unit, digits, probe, calc, source, formula, explain, better="lower", tol_rel=0.0, tol_abs=0.5, **more):
    return dict(key=key, name=name, unit=unit, digits=digits, probe=probe, calc=calc, source=source, formula=formula,
                explain=explain, better=better, tol_rel=tol_rel, tol_abs=tol_abs, **more)


def _count(table, where=None, distinct=None):
    """A custom calc: how many rows match (or how many different values of `distinct` among them)."""
    def fn(ctx):
        rows = ctx.window(table, where)
        value = len({tuple(r[c] for c in distinct) for r in rows}) if distinct else len(rows)
        return float(value), rows, f"{table}.csv"
    return dict(kind="custom", fn=fn)


def _one_piece(ctx):
    return bool(ctx.scenario.get("one_piece"))


def _rests(ctx):
    return not ctx.scenario.get("hangs")


def _has_sheet(ctx):
    return bool(ctx.table("reference"))


METRICS = [
    # 1. The shape
    _metric("fake_curves", "用直塊硬湊的曲線", "條", 0, "F2.curves", _count("curves"),
            "curves.csv: 列數", "curves.csv 的列數（同一種直零件 3 個以上相連、總共轉彎 25 度以上算一條）",
            "真的東西彎的地方是一整條連續的面。拿一節一節的小方塊排成弧，近看就是履帶。"),
    _metric("fake_curve_parts_pct", "湊曲線用掉的零件", "%", 0, "F2.curves", dict(kind="share", table="parts", where=("in_chain", "==", 1)),
            "parts.csv: in_chain", "in_chain = 1 的零件 ÷ 全部零件",
            "零件花在湊曲線上，表示工具裡沒有「沿著一條線長出來」的做法。", tol_abs=1.0),
    _metric("sharp_edges", "邊角是刀切直角的零件", "個", 0, "N0.normal",
            _count("normal", ("check", "==", NORMAL_CHECKS.index("sharp_edges")), distinct=("part",)),
            "normal.csv: check, part", "normal-audit 的 sharp_edges 發現（不通過和警告都算），照零件數",
            "真實物件的邊都有一點圓角，會拉出一條細細的高光。0 半徑的邊只有 CG 才有。"),
    _metric("blocks_pct", "基本形狀佔全部零件", "%", 0, "F0.file", dict(kind="share", table="parts", where=("primitive", "==", 1)),
            "parts.csv: primitive", "primitive = 1 的零件 ÷ 全部零件（方塊、圓柱、球、圓環這一類）",
            "只是描述，不判斷好壞：一本書本來就是方塊。但整件東西 100% 是基本形狀，表示沒有任何一個零件是照它的做法長出來的。",
            better=None, tol_abs=1.0),
    # 2. How the parts hold together
    _metric("loose_groups", "沒接到本體的零件群", "群", 0, "F1.joins", _count("groups", ("main", "==", 0)),
            "groups.csv: main", "groups.csv 裡 main = 0 的列數（表面相距超過 1 毫米就不算接著）",
            "一件產品的每個零件都要接在別的零件上。看起來貼著、其實隔著一條縫，光一照就是一圈黑線。", when=_one_piece),
    _metric("loose_parts_pct", "沒接到本體的零件", "%", 0, "F1.joins", dict(kind="share", table="parts", where=("main_group", "==", 0)),
            "parts.csv: main_group", "main_group = 0 的零件 ÷ 全部零件", "沒接上的部分佔整件東西多少。", tol_abs=1.0, when=_one_piece),
    _metric("clips", "互相插進去的零件", "對", 0, "C0.contact", _count("contact", ("kind", "==", CONTACT_KINDS["CLIPS"]), distinct=("pair",)),
            "contact.csv: kind, pair", "contact_check 報 CLIPS 的零件對（A 插進 B、B 插進 A 算同一對）",
            "硬的東西不會互相穿過去。引擎真正畫出來的網格互相插進去超過 3 毫米（軟對軟 12 毫米）就算。"),
    _metric("clip_max_mm", "插得最深的地方", "mm", 1, "C0.contact", dict(kind="max", table="contact", column="mm", where=("kind", "==", CONTACT_KINDS["CLIPS"])),
            "contact.csv: mm", "CLIPS 各筆 mm 的最大值", "最嚴重的那一處插進去多深。", tol_abs=0.5),
    _metric("floats", "下面沒有東西撐的零件", "個", 0, "C0.contact", _count("contact", ("kind", "==", CONTACT_KINDS["FLOATS"])),
            "contact.csv: kind", "contact_check 報 FLOATS 的零件（最低點往下 4 毫米內沒有東西）",
            "放在地上、桌上的東西要有東西撐著。", when=_rests),
    # 3. The surface
    _metric("relief_bad_materials", "凹凸不像真實材質的材質", "種", 0, "N0.normal", _count("surface", ("ok", "==", 0)),
            "surface.csv: ok", "用到的材質裡 ok = 0 的種數（傾斜度或凹凸粗細不在真實範圍）",
            "每種材質表面凹凸的深淺和粗細，和真實材質的範圍比。算種數不算零件數，零件變少時這個數字才不會自己跑掉。" + ESTIMATE),
    _metric("relief_over_x", "最誇張的材質是真實上限的幾倍", "倍", 2, "N0.normal", dict(kind="max", table="surface", column="over_x"),
            "surface.csv: over_x", "各材質「傾斜度 ÷ 真實上限」和「凹凸粗細 ÷ 真實上限」取大的，再取最大",
            "1 倍以內就是在真實範圍裡。" + ESTIMATE, tol_rel=0.02, tol_abs=0.02),
    _metric("rough_ignored", "寫了粗糙度卻沒有作用的零件", "個", 0, "R0.rough",
            _count("rough", ("kind", "==", ROUGH_KINDS.index("ignored_roughness"))),
            "rough.csv: kind", "rough-check 報 ignored_roughness 的筆數",
            "做的 AI 想要霧面，寫了數字，但有材質的零件不吃這個數字，畫面上沒有變。"),
    _metric("texel_min", "貼圖最粗的材質，每公尺幾格", "格", 0, "T0.texel", dict(kind="min", table="texel", column="texels_per_m"),
            "texel.csv: texels_per_m", "用到的材質裡 texels_per_m 的最小值",
            "格數越多近看越清楚。工具的下限是每公尺 768 格。", better="higher", tol_rel=0.05, tol_abs=1.0),
    # 4. Does it follow the real thing
    _metric("unlabelled_pct", "說不出是真實世界什麼東西的零件", "%", 0, "F0.file", dict(kind="share", table="parts", where=("labelled", "==", 0)),
            "parts.csv: labelled", "沒有寫 what 的零件 ÷ 全部零件",
            "每個零件都要說得出它是真品的哪個部位（頭帶、耳墊、叉架）。說不出來，就沒辦法拿真品來對。", tol_abs=1.0),
    _metric("sheet_missing", "真品該有、模型裡找不到的部位", "個", 0, "S0.sheet",
            dict(kind="custom", fn=lambda ctx: (
                float(sum(1 for r in ctx.window("reference") if r["kind"] == 1 and r["found"] == 0)),
                [r for r in ctx.window("reference") if r["kind"] == 1], "reference.csv")),
            "reference.csv: kind, found", "對照表列的部位（kind = 1）裡 found = 0 的個數",
            "對照表是先研究真品整理出來的：這種東西一定有哪些部位。" + ESTIMATE, when=_has_sheet),
    _metric("sheet_dims_bad", "尺寸不在真品範圍、或量不到的", "項", 0, "S0.sheet",
            dict(kind="custom", fn=lambda ctx: (
                float(sum(1 for r in ctx.window("reference") if r["kind"] == 2 and r["ok"] == 0)),
                [r for r in ctx.window("reference") if r["kind"] == 2], "reference.csv")),
            "reference.csv: kind, ok", "對照表列的尺寸（kind = 2）裡 ok = 0 的個數（部位沒標示就量不到，也算）",
            "耳罩多大、耳墊多厚、線多粗，真品都有範圍。" + ESTIMATE, when=_has_sheet),
    # What it costs
    _metric("parts", "零件數", "個", 0, "F0.file", _count("parts"),
            "parts.csv: 列數", "parts.csv 的列數",
            "做的 AI 要寫幾個零件，引擎要處理幾個零件。同樣真實的話越少越好。三角形數目前沒有工具輸出，沒有量。", tol_abs=0.5),
]

HEADLINE = ["fake_curves", "loose_groups", "clips", "relief_bad_materials", "unlabelled_pct", "sheet_missing", "parts"]

NONE = ("budget", 0.5, "上限 0")          # any at all is over
STEPS = [
    {"title": "形狀是怎麼做出來的",
     "about": "先看大形：彎的地方是不是一整條連續的面，邊角有沒有圓角。",
     "facts": [("用直塊硬湊的曲線", "fake_curves", NONE), ("湊曲線用掉的零件", "fake_curve_parts_pct", NONE),
               ("邊角是刀切直角的零件", "sharp_edges", NONE), ("基本形狀佔全部零件", "blocks_pct", ("max", 100, "全部零件"))]},
    {"title": "零件有沒有真的接在一起",
     "about": "再看構造：每個零件要接在撐住它的零件上，不能隔空，也不能互相穿過去。",
     "facts": [("沒接到本體的零件群", "loose_groups", NONE), ("沒接到本體的零件", "loose_parts_pct", NONE),
               ("互相插進去的零件", "clips", NONE), ("插得最深的地方", "clip_max_mm", None),
               ("下面沒有東西撐的零件", "floats", NONE)]},
    {"title": "表面像不像真的材質",
     "about": "再看表面：凹凸的深淺粗細要在真實材質的範圍裡，貼圖近看要夠細。",
     "facts": [("凹凸不像真實材質的材質", "relief_bad_materials", NONE),
               ("最誇張的材質是真實上限的幾倍", "relief_over_x", ("budget", 1.0, "真實範圍的上限")),
               ("寫了粗糙度卻沒有作用的零件", "rough_ignored", NONE), ("貼圖最粗的材質，每公尺幾格", "texel_min", None)]},
    {"title": "有沒有照真的東西做",
     "about": "最後拿真品來對：每個零件說得出是真品的哪個部位，該有的部位都有，尺寸在真品的範圍裡。",
     "facts": [("說不出是真實世界什麼東西的零件", "unlabelled_pct", NONE),
               ("真品該有、模型裡找不到的部位", "sheet_missing", NONE),
               ("尺寸不在真品範圍、或量不到的", "sheet_dims_bad", NONE)]},
    {"title": "做這個模型的代價", "cost": True, "heading": "付出的代價",
     "about": "零件越多，做的 AI 要寫的越多，引擎要處理的也越多。",
     "facts": [("零件數", "parts", None)]},
]

WORDS = {
    "report_title": "模型品質報表",
    "check_window": "每一項量測都跑完，沒有中途出錯",
    "measured_for": "整個模型都量了",
    "measured_line": "整個模型的每個零件都量，不抽樣",
    "story_title": "把這個模型從頭到尾看一遍",
    "dg_seconds": "整個模型都量",
    "window": "量測範圍",
    "window_value": "每張表的全部列",
    "of_budget": "{words}",
    "dg_over": "「{label}」超過{words}：{value}",
    "good_text": "所有必要的檢查都通過，可以和同一種東西、用同一套工具量的其他模型比較。",
    "version": "工具的程式版本：「{subject}」",
}


def _value(values, key):
    return values.get(key) if values.get(key) is not None else 0


def _tools(ctx):
    return ctx.run["meta"].get("tools", {})


CHECKS = [
    {"what": "四支驗證工具都跑完，輸出都讀得懂",
     "fn": lambda ctx, v: (bool(_tools(ctx)) and all(t.get("ok") for t in _tools(ctx).values()),
                           "、".join(f"{name} {'✓' if t.get('ok') else '✕ ' + str(t.get('error', ''))}" for name, t in _tools(ctx).items()) or "沒有記錄")},
    {"what": "工具讀到了整個模型",
     "fn": lambda ctx, v: ((ctx.run["meta"].get("model", {}).get("parts_seen_by_tools") or 0) >= (ctx.run["meta"].get("model", {}).get("parts") or 1),
                           f"模型檔 {ctx.run['meta'].get('model', {}).get('parts', '?')} 個零件・工具看到 {ctx.run['meta'].get('model', {}).get('parts_seen_by_tools', '?')} 個"
                           "（程式做好的成品，每個材質槽算一個）")},
    {"what": "記下了量的是哪個模型（名稱和檔案指紋）",
     "fn": lambda ctx, v: (bool(ctx.run["meta"].get("app", {}).get("name") and ctx.run["meta"].get("model", {}).get("sha256")),
                           describe_subject(ctx.run))},
    {"what": "這種東西有真品對照表", "severity": "warn",
     "fn": lambda ctx, v: (bool(ctx.table("reference")), f"{len(ctx.table('reference'))} 項" if ctx.table("reference") else "沒有：第四步量不了")},
    {"what": "真品對照表的數字對過出處", "severity": "warn",
     "fn": lambda ctx, v: (bool(ctx.run["meta"].get("reference", {}).get("verified")),
                           ctx.run["meta"].get("reference", {}).get("source", "沒有對照表"))},
    {"what": "驗證工具裡的真實範圍對過出處", "severity": "warn",
     "fn": lambda ctx, v: (not ctx.run["meta"].get("ranges_unverified", True),
                           "normal-audit 和 rough-check 的真實範圍都還是 AI 的第一版估計")},
    {"what": "驗證工具是這次重新編的", "severity": "warn",
     "fn": lambda ctx, v: (bool(ctx.run["meta"].get("built")), "有重新編" if ctx.run["meta"].get("built") else
                           "沿用之前編好的工具（編於 " + str(ctx.run["meta"].get("tools_built_at", "?")) + "）")},
]

# Two models can be set against each other only when measured with the same rulers.
COMPARABLE = [{"what": "驗證工具的版本", "fn": lambda run: run["meta"].get("tools_fingerprint")},
              {"what": "真品對照表的版本", "fn": lambda run: run["meta"].get("reference", {}).get("sha256")}]


def describe_subject(run):
    """What was measured, as the user would name it."""
    app, model = run["meta"].get("app", {}), run["meta"].get("model", {})
    return f"{app.get('name', '?')}（{model.get('parts', '?')} 個零件）"


def describe_device(run):
    return "結果只跟模型檔和工具有關，換一台電腦量也一樣"


def conditions(run):
    meta = run["meta"]
    model, ref = meta.get("model", {}), meta.get("reference", {})
    lines = [f"量的是 {describe_subject(run)}：{model.get('file', '?')}",
             f"模型的來源：{model.get('note', '沒有記錄')}",
             f"兩個零件的表面相距 {TOUCH_MM:g} 毫米以內算接在一起（這個標準訂的）",
             f"物理接觸檢查的設定：{' '.join(meta.get('contact_args', [])) or '（預設）'}",
             f"真品對照表：{ref.get('file', '沒有')}（{ref.get('source', '')}）"]
    return lines
