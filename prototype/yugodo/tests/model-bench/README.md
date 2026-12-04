# 模型品質基準（model-bench）

回答一個問題：**這個物件是不是一個好模型？** 用固定的做法量、留下原始資料、產出一份使用者看得懂的報表，重做之後可以和之前比。用的是 report-benchmark skill 的報表引擎（`benchkit/`，原樣複製進來），標準寫在 `bench_spec.py`。

它不畫圖、不開視窗、不碰使用者的視窗，只讀模型檔（功能包的 JSON）。量一個物件大約 1 秒。

## 怎麼跑

從 `prototype/yugodo`：

```powershell
python tests/model-bench/bench.py run headphones                 # 量這個情境自己的模型
python tests/model-bench/bench.py run sofa --model tests/model-bench/subjects/sofa/sticks.json   # 量同一種東西的另一個版本
python tests/model-bench/bench.py run headphones --repeat 3 --baseline   # 設成之後比較的基準
python tests/model-bench/bench.py compare                        # 最新的一次和基準比
python tests/model-bench/bench.py compare <之前的 run> <之後的 run>
python tests/model-bench/bench.py explain <run> <數字的名字>      # 一個數字怎麼算、用了哪幾列
python tests/model-bench/bench.py list
```

- 預設會先編四支驗證工具（`cargo build --release --bin normal-audit --bin rough-check --bin texel-audit --example contact_check`）。工作區暫時編不過時加 `--no-build`，沿用 `target/release` 裡編好的；報表會提醒這一點。
- 每次執行是 `Benchmarks/model/runs/<日期>_<時間>_<情境>/`，裡面有原始表格、四支工具的完整輸出、量的那份模型檔、`report.html`（給人看）和 `report.md`（給 AI 看，約 3 KB）。
- 同一個模型每次量都一樣（2026-12-02 三次的差距全部是 0），所以 `--repeat 3` 只是為了證明這一點。
- 兩次要能比，必須是同一個情境、同一版驗證工具、同一版真品對照表。工具改過之後，把舊模型重量一次再比（模型檔都留在 `subjects/`）。

## 報表怎麼讀

照建模師做東西的順序分四步，再加代價。除了特別說明的，數字都是「問題有幾個」，越低越好，上限是 0。

| 步驟 | 數字 | 誰量的 |
|---|---|---|
| 形狀是怎麼做出來的 | 用直塊硬湊的曲線、湊曲線用掉的零件、邊角是刀切直角的零件、基本形狀佔全部零件（只描述） | `model_probes.py`、normal-audit |
| 零件有沒有真的接在一起 | 沒接到本體的零件群、沒接到本體的零件、互相插進去的零件、插得最深、下面沒東西撐的零件 | `model_probes.py`、contact_check |
| 表面像不像真的材質 | 凹凸不像真實材質的材質、最誇張的是真實上限的幾倍、寫了粗糙度卻沒作用的零件、貼圖最粗每公尺幾格（越高越好） | normal-audit、rough-check、texel-audit |
| 有沒有照真的東西做 | 說不出是什麼的零件、真品該有而找不到的部位、尺寸不在真品範圍的 | 模型檔的 `what`、真品對照表 |
| 做這個模型的代價 | 零件數 | 模型檔 |

`model_probes.py` 自己量的三件事：

- **用直塊硬湊的曲線**：同一種直的零件（方塊、圓角方塊、圓柱、膠囊，材質顏色一樣、兩個小邊差不到 25%）3 個以上一個接一個，中心連起來總共轉彎 25 度以上。真的東西彎的地方是一整條連續的面。
- **接在一起**：照每個零件真正的形狀算距離（不是外框），表面相距 1 毫米以內才算接著。接在一起的零件是一群，體積最大的一群是本體。
- **真品對照表**：見下面。

## 情境和受測的模型

| 情境 | 模型檔 | 說明 |
|---|---|---|
| `headphones` 書桌上的耳罩耳機 | `subjects/headphones/blocks.json`（積木版，基準） | 2026-12-02 使用者說「一看就是真實世界不存在的產品」的那一副 |
| `sofa` 客廳的 L 型沙發 | `subjects/sofa/sticks.json`（方塊加細棍版，基準）、`subjects/sofa/soft-box.json`（軟包版） | 用來校正這把尺：使用者說舊版是假的，另一個對話照建模師的做法重做成新版 |

每個模型檔旁邊有一份 `<名字>.bench.json`：報表上叫它什麼（`label`）、是功能包裡的哪個物件（`prop`）、從哪裡來（`note`）、contact_check 要怎麼跑（`contact_args`，例如哪些零件是釘在一起的骨架）。

**這把尺準不準（2026-12-02）**：舊沙發對新沙發，新的較好 6 項、較差 0 項：湊的曲線 1 → 0 條、直角邊 54 → 17 個、互相插進去 14 → 0 對、懸空 5 → 1 個、零件 74 → 32 個。和使用者的眼睛、和重做沙發那個對話自己量到的「0 穿模」一致。

## 真品對照表（先研究真的，再做）

`subjects/<種類>/reference.json` 是做這種東西之前先研究真品整理出來的：

- `components`：真品一定有的部位，每個有 `what`（代號）、名字、真品是怎麼做出來的。
- `dimensions`：部位的真實尺寸範圍（公釐），`measure` 是量哪一邊：`largest`／`middle`／`smallest`（標成這個部位的所有零件合起來的外框），或 `thinnest`（其中最細的一個零件，量線的粗細用）。
- `verified`：數字對過出處才寫 `true`。現在的耳機對照表是 AI 依常識整理的，還是 `false`，報表每次都會提醒。

模型的每個零件用 `what` 寫出它是哪個部位（功能包零件本來就有 `what` 這個欄位，rough-check 也用它），量測就能對「部位齊不齊、尺寸對不對」。沒有標，第四步就全部算找不到。

## 加一種東西、加一個版本

1. 先研究真品，寫 `subjects/<種類>/reference.json`。
2. 把模型存成功能包 JSON 放進 `subjects/<種類>/`，旁邊寫 `.bench.json`。
3. `bench_spec.py` 的 `SCENARIOS` 加這個情境（題目用使用者的話；`one_piece`：整件東西該不該全部接在一起；`hangs`：有沒有本來就懸掛的零件）。情境的設定變了要把 `SPEC_VERSION` 加一。
4. 跑 `run <情境> --repeat 3 --baseline`，看報表的數字合不合理。

## 表格欄位

每張表第一欄 `t_ms` 只是列號（報表引擎要求每張表都有）。代號對照在每次執行的 `codes.json`。

| 表 | 一列是 | 欄位 |
|---|---|---|
| `parts.csv` | 一個零件 | `part` 編號、`shape`、`primitive` 是不是基本形狀、`material`、`labelled` 有沒有 `what`、`in_chain`／`chain` 屬於哪條湊的曲線、`group` 哪一群、`main_group` 是不是本體、`grounded` 有沒有著地、`joined_to` 接著幾個零件、`short_mm`／`mid_mm`／`long_mm` 三邊、`vol_cm3`、`section_mm2` 最細的截面、`thick_mm` 等效直徑、`carried_cm3` 拿掉它會懸空的體積、`strain` |
| `curves.csv` | 一條湊的曲線 | `parts` 幾個零件、`length_mm`、`turn_deg` 總共轉幾度、`first_part`／`last_part` |
| `groups.csv` | 一群接在一起的零件 | `parts`、`main`、`grounded`、`vol_cm3`、`first_part` |
| `normal.csv` | normal-audit 一筆發現 | `check` 哪種檢查、`fail` 不通過還是警告、`part`（材質的發現是 -1） |
| `surface.csv` | 用到的一種材質 | `parts`、`ok`、`slope_deg` 與真實範圍、`wave_mm` 與真實範圍、`over_x` 超出上限幾倍 |
| `rough.csv` | rough-check 一筆發現 | `kind`、`error`、`part` |
| `texel.csv` | 用到的一種材質 | `parts`、`texels_per_m` |
| `contact.csv` | contact_check 一筆發現 | `kind`（1 插進去、2 懸空、3 陷進地板）、`a`、`b`、`pair`、`mm` |
| `reference.csv` | 對照表的一項 | `kind`（1 部位、2 尺寸）、`found`、`ok`、`value_mm`、`lo_mm`、`hi_mm` |

## 還量不到的（不要假裝量到了）

- **花紋一格多大**：耳機皮紋看起來一格將近一公分，但 normal-audit 量的是摺痕的粗細（2 mm，通過）。要另外量花紋的格子大小。
- **有沒有設計內容**：商標、接縫、網孔、左右標示有沒有。現在只能靠 `what` 標示和對照表間接看。
- **承重合不合理**：`parts.csv` 已經有 `carried_cm3`／`strain`，但零件沒接在一起時這個數字沒有意義，所以還沒放進報表。
- **三角形數**：四支工具都沒有輸出。
- **畫面上看起來怎樣**：這份基準不畫圖。近拍對照（和真品照片並排）還是要人看。
- **真實範圍的出處**：normal-audit、rough-check 的真實範圍和這裡的上限，都還是 AI 的第一版估計。

## 拿掉

刪掉 `tests/model-bench/` 和 `Benchmarks/model/`。它沒有在引擎的程式裡加任何東西。
