# 法線驗證的數值從哪裡來

`normal-audit` 裡每個門檻的出處和推導都寫在這裡。分三種：

- **已查證**：有量測或標準當出處，連結在表格裡。
- **推導**：從已查證的數字用公式算出來，公式一起寫。
- **暫定**：還沒有出處。只會出警告，不會讓驗證不通過，也不能拿來判「優秀」。

改數字時連這份一起改。沒有出處的數字一律標「暫定」。

## 怎麼判斷「優秀圖資」（材質法線貼圖）

一個表面看起來像真的，是因為**每個看得到的尺寸都有對的凹凸**：0.3 mm 的顆粒、2 mm 的滾筒紋、20 mm 的起伏。只看平均傾斜度，分不出「細緻的滾筒漆」和「一樣深的粗疙瘩」，也分不出「夠精細」和「只有一層模糊雜訊」。

所以驗證把法線圖按尺寸拆成一個個頻帶（每帶波長是上一帶的兩倍：0.125、0.25、0.5 … 256 mm），每一帶算均方根斜率，再跟**真實表面同一帶**的數字比（程式在 `src/normal_ref.rs`）：

| 判定 | 條件 |
|---|---|
| 優秀 | 從最近的鏡頭看得到的每一帶（波長 ≥ 2 像素），都在真實範圍內 |
| 合格 | 有帶超出真實範圍，但都不超過再一個「樣本差異」（×1.78） |
| 不合格 | 有帶超出更多；**某一帶完全沒有細節（比貼圖的 texel 還細）也算不合格**，這就是「不夠精細」 |

真實範圍：取參考的最小值到最大值，而且至少要有它們的幾何平均 ÷1.78 到 ×1.78 這麼寬。這樣只有一個參考，或兩個參考幾乎一樣（例如兩片胡桃木皮）時，範圍不會窄到不合理。

只判兩種尺寸之間的帶：
- 下限是看得到的最小尺寸：從最近的鏡頭看，波長要 ≥ 2 個像素。
- 上限是貼圖一次重複的一半：比這更長的起伏，重複貼圖畫不出來，真實物體上是靠形狀做出來的。

## 看一眼的對照圖

```
cargo run --release --bin normal-compare -- <settings.json> --scans <掃描圖資料夾> --tag after
python tools/normal-sheet.py target/out/normal-compare before,after <輸出.png>
```

每種材質都用同一盞斜光照（從左上、離表面 40°），範圍是從最近的鏡頭看過去 320 個像素那麼大。左邊是我們的，右邊是真實掃描。數字會漏掉的東西，人一看就知道：太規則的格子、一顆一顆的黑點、裂紋網。

2026-12-02 用這套把 `texgen.rs` 的 `bump` 和花紋層對齊掃描，主要用到的那幾種縮放大多從不合格變成優秀。

為什麼是 ×1.78（**已查證**）：Nanovea 用 ST500 光學 3D 輪廓儀量了兩片塗裝石膏板牆（ISO 25178），Sq 分別是 0.087 mm 和 0.155 mm，相差 1.78 倍。這是「同一種真實表面，兩個樣本之間會差多少」的實測值。超出真實範圍再多一個樣本差異，就不像任何一個真實樣本了。
出處：[Nanovea – Drywall texture & pitting 3D profilometry](https://nanovea.com/drywall-texture-pitting-3d-profilometry/)

### 參考的來源（`references/normal.json`）

1. **真實掃描（最主要）**：[Poly Haven](https://polyhaven.com/textures) 的 CC0 掃描材質。它的 API 會給每張貼圖的實際寬度（mm），例如 `beige_wall_001` 是 3000 mm，也附掃描出來的法線圖。法線圖記錄的是真實的傾斜角，換成斜率不需要猜縮放；再除以實際寬度，就知道每一帶是幾 mm。量法：
   ```
   cargo run --release --bin normal-audit -- --measure-scan <法線圖> --size-mm <實寬> --material <id> --name <資產名> --url <頁面>
   ```
   repo 只存量出來的數字，不存圖檔。最細的一層（2–4 像素，有 JPEG 雜訊）不算。
2. **文獻**：有量測但沒有掃描的表面（例如烤漆），從論文、雜誌的量測值用公式推出每一帶的數字，推導寫在那一筆的 `derivation` 欄位。

### 目前有的參考

| 材質 | 參考 | 種類 | 數字怎麼來 | 狀態 |
|---|---|---|---|---|
| `metal_painted` | 汽車烤漆橘皮 | 文獻 | [PCI Magazine](https://www.pcimag.com/articles/83827-controlling-orange-peel-s-impact-on-today-s-brilliant-auto-finishes)：汽車塗層的起伏振幅一般約 1 µm。波長範圍用 BYK wave-scan 的頻帶（Wa 0.1–0.3、Wb 0.3–1、Wc 1–3、Wd 3–10、We 10–30 mm）和 [JCTR 2023](https://link.springer.com/article/10.1007/s11998-023-00775-6) 的 0.3–12 mm。正弦的均方根斜率是 2πA/(λ√2)，所以 1 mm 帶是 0.25°、8 mm 帶是 0.03° | 推導。這是最平的汽車面漆；家具的粉體烤漆會比較粗，要用掃描補上限 |
| `metal_painted` | `blue_metal_plate` | 掃描 | Poly Haven，實寬 2500 mm，4K | 已量 |
| `plaster` | `beige_wall_001`、`beige_wall_002`、`grey_plaster` | 掃描 | Poly Haven，實寬 3000／3000／1000 mm，4K | 已量 |
| `wood` | `laminate_floor`、`plank_flooring_04`、`rectangular_parquet` | 掃描 | 2000／2000／2250 mm，4K | 已量 |
| `wood_dark` | `american_walnut_veneer`、`black_walnut_veneer_01` | 掃描 | 1000 mm，4K | 已量 |
| `fabric` | `fabric_pattern_05`、`poly_wool_herringbone`、`velour_velvet` | 掃描 | 500／270／284 mm，2K | 已量 |
| `leather` | `fabric_leather_01`、`brown_leather` | 掃描 | 400 mm，2K | 已量 |
| `concrete` | `concrete_floor_01`、`concrete_wall_004` | 掃描 | 2000 mm，4K | 已量 |
| `carpet`、`rubber`、`marble` | `dirty_carpet`、`rubber_tiles`、`marble_01` | 掃描 | 600／2000／1500 mm | 已量（每種只有一個，用 ×1.78 估範圍） |
| 亮面材質 | — | — | 沒有掃描 | 只有暫定範圍 |

掃描的限制：4K 圖蓋 3000 mm，一個像素是 0.73 mm，加上最細一層不算，大面積的牆只量得到 8 mm 以上。更細的尺寸要靠近拍、實寬小的掃描（例如 `grey_plaster` 1000 mm 量到 2 mm）。我們的花紋比一個貼圖還大的尺寸是 0（會重複），所以最大那幾帶不合格，表示「看得出貼圖在重複」。

### 已量的掃描（2026-12-02 經使用者同意下載，圖放在暫存區、沒進 repo）

每個材質至少兩個掃描，這樣真實範圍才是實測的，不用靠 ×1.78 去估。

| 材質 | Poly Haven 資產（實寬） |
|---|---|
| `plaster`（室內塗裝牆） | `beige_wall_001`（3000 mm）、`beige_wall_002`（3000）、`grey_plaster`（1000） |
| `wood`（地板） | `laminate_floor`（2000）、`plank_flooring_04`（2000）、`rectangular_parquet`（2250） |
| `wood_dark` | `american_walnut_veneer`（1000）、`black_walnut_veneer_01`（1000） |
| `fabric` | `fabric_pattern_05`（500）、`poly_wool_herringbone`（270）、`velour_velvet`（284） |
| `leather` | `fabric_leather_01`（400）、`brown_leather`（400） |
| `concrete` | `concrete_floor_01`（2000）、`concrete_wall_004`（2000） |
| `carpet` | `dirty_carpet`（600） |
| `metal_painted` | `blue_metal_plate`（2500） |
| `rubber` | `rubber_tiles`（2000） |
| `marble` | `marble_01`（1500） |

亮面材質（`plastic_glossy`、`metal_polished`、`chrome`、`mirror`、`glass_clear`、`ceramic_glossy`）沒有掃描可用，要找射出成型、拋光面的表面粗糙度文獻（Ra／Sdq）。還沒找到之前維持暫定。

## 零件網格的門檻

| 門檻 | 值 | 出處／推導 | 狀態 |
|---|---|---|---|
| 一個像素多大 `pixel(d)` | d × 0.000496 m | 1080p、垂直視角 30°：2·tan(15°)／1080 | 推導 |
| 多邊形 `facets` | 弦高超過 2 像素（2 m 內至少 2 mm）不通過，超過 1 像素警告 | Unreal Nanite 選 LOD 的目標是螢幕上誤差小於 1 像素（[社群還原](https://jglrxavpok.github.io/2024/04/02/recreating-nanite-runtime-lod-selection.html)、[meshoptimizer 討論](https://github.com/zeux/meshoptimizer/discussions/984)）。1 像素以內算優秀 | 已查證（二手，不是 Epic 官方公式） |
| 直角邊 `sharp_edges` | 法線在邊上跳 ≥45°、沒有圓角 | EN 527-2（辦公桌）：桌面的邊角要圓角 ≥2 mm，或倒角 ≥1×1 mm（[2002 版樣本](https://cdn.standards.iteh.ai/samples/9538/7820c36edef547baa3fed03d871a90fd/SIST-EN-527-2-2003.pdf)）。也就是說，市面上的家具沒有 0 半徑的邊 | 已查證（家具）。其他東西暫定 |
| 直角邊只查 ≥1 cm 厚、8 m 內 | 1 cm、8 m | 8 m 外一個像素約 4 mm，比 2 mm 的圓角大 | 暫定 |
| 假布褶 `fold_strips` | 3 條以上互相斜靠的薄板 | 從誤報（書封、耳機只有 1–2 條）調出來的 | 暫定 |
| 法線壞掉、朝背面 `normals` | 0 個 | 幾何上的錯，沒有容許值 | — |

## 其他查到、但目前沒用上的

- 塗裝石膏板牆的高度：Sa 0.068–0.126 mm、Sz 約 1.0 mm，凹坑最深 494 µm（Nanovea）。沒有給橫向尺寸，所以算不出斜率，只拿來算樣本差異。
- 汽車漆的短波／長波（JCTR 2023）：0.3–1.2 mm 和 1.2–12 mm，業界沒有統一的波長切點。
