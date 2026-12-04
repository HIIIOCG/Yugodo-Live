# bake：場景的烘焙光照

把靜態場景的光「烘」進貼圖與探針，讓場景不用每格算陰影與間接光：

1. **第二組 UV（光照貼圖座標）**：檔案的 TEXCOORD_1 可用就直接用，不能用就自動展開，全部打包進一張圖集；
2. **烘焙**：直接光（主光＝太陽、檔案的點光與聚光，軟陰影）＋程序天空＋自發光表面＋多次反彈的間接光＋遮蔽，GPU 有 ray query 時用 GPU（做法同 `prototype/rt`），沒有時用 CPU；輸出 HDR 光照貼圖（RGBA16F），經過降噪與接縫擴張；
3. **光照探針**：場景上方鋪一層球諧（SH）網格，角色依位置取樣，走進暗處就變暗；角色自己的動態陰影仍由即時陰影負責；
4. **快取**：結果依「場景檔雜湊＋光的設定」存檔，設定沒變直接讀，變了才重烘；可在背景執行並回報百分比；
5. **驗證工具**：光照貼圖預覽 PNG，以及一個套上烘焙光的小型離屏繪製器（同時量 GPU 成本）。

獨立 crate（`Cargo.toml` 有空的 `[workspace]`）。依賴：wgpu 30.0.2（`dx12`、`vulkan`、`metal`、`wgsl`，和 yugodo 同版本）、glam、bytemuck、pollster、image（png、jpeg）；以 path **唯讀**依賴 `../scene`（讀場景）、`../pbr`（天空與 SH，確保烘焙用的天空和 pbr 畫的是同一個）、`../rt`（開啟有 ray query 的裝置、DX12 的 DXC 搜尋）。沒有修改 yugodo、scene、pbr、rt、fx。**沒有下載任何程式庫、原始碼或資料**（UV 展開是自己寫的，見「為什麼不用 xatlas」）。

```powershell
cd prototype\bake
cargo test
```

```powershell
cargo test --release --test scenes
```

```powershell
cargo run --release --example bake -- ..\yugodo\scenes\shapespark-example-room\shapespark-example-room.glb --sun 0.75,0.45,0.45 --exposure 6 --cam -4,1.6,-5,3,1.0,4
```

`examples/bake.rs` 的參數：`--cpu`（強制 CPU）、`--draft`（快速預覽品質）、`--no-cache`、`--density 每公尺texel數`、`--samples 光線數`、`--sun x,y,z`（朝向太陽的方向）、`--exposure 倍數`、`--cam 眼x,y,z,目標x,y,z`（可重複，輸出套上烘焙光的畫面）、`--out 資料夾`。

---

## 這台電腦的結果（RTX 5080，Vulkan，2026-11-23）

`cargo test --release --test scenes`，預設設定（40 texel/m、每 texel 512 條收集光線、3 次收集＝直接光＋2 次反彈、探針間距 0.5 m、每個探針 1024 條光線）。數字也寫在 `target/verify/bake_timings.txt`。

| | 客廳（Shapespark） | 舞台（iPoly3D） |
|---|---|---|
| 三角形（擋光的） | 1,164,921（1,122,041） | 77,396（77,356） |
| 圖集 | 2744 × 2804，40 texel/m | 4052 × 4088，22.7 texel/m（舞台很大，降解析度塞進 4096） |
| 圖表（chart） | 43,827；檔案的 TEXCOORD_1 用了 3 組、退回 14 組（重疊） | 28,519；檔案沒有 TEXCOORD_1 |
| 有效 texel（埋在幾何裡） | 2,361,581（265,556） | 5,965,685（536,255） |
| 探針 | 26 × 11 × 31＝8,866，0.5 m | 120 × 11 × 24＝31,680，1.56 m（上限 32,768，間距自動放大） |
| 光線總數 | 21 億 | 54 億 |
| **烘焙時間（讀檔＋烘焙）** | **4.3 秒**（目標一分鐘內） | **8.8 秒** |
| 　UV 展開＋打包 | 0.37 s | 0.29 s |
| 　光柵化圖集 | 0.28 s | 0.32 s |
| 　建加速結構 | 0.01–0.27 s | 0.005 s |
| 　直接光 | 0.13 s | 0.33 s |
| 　收集 1／2／3 | 1.38／0.84／0.96 s | 3.27／2.07／2.05 s |
| 　探針 | 0.14 s | 0.33 s |
| 快取檔 | 89.3 MB，讀回 0.11 s（含雜湊 62.8 MB 的場景檔） | 139 MB，0.08 s |
| **套用烘焙光的 GPU 成本**（1920×1080，整個場景一個 pass，63 次平均，兩次執行） | 有光照貼圖 0.072–0.098 ms，沒有 0.066–0.088 ms：**差異在量測誤差內（≤ 0.03 ms）** | 0.017–0.020 ms 對 0.016 ms：**≤ 0.004 ms** |
| 角色取樣探針（CPU） | 每次 0.03–0.05 µs | 0.03 µs |

- 收集階段的時間有相當部分是 CPU 的降噪與擴張（每次收集後讀回、濾波、擴張、再上傳；舞台的 1,650 萬 texel 圖集最明顯）。
- 套用的成本就是每個像素多一次雙線性取樣；量測誤差和差值同量級，結論是「幾乎不花時間」。
- **CPU 退路**（強制不用 GPU，24 執行緒）：客廳同樣設定 **36.6 秒**（直接光 1.6 s、收集 6.6／6.0／21.3 s，每秒約 6,000 萬條光線），也在一分鐘內。

### 輸出的圖（`target/verify/`）

| 檔名 | 內容 |
|---|---|
| `bake_room_lightmap.png`、`bake_stage_lightmap.png` | 光照貼圖圖集（色調映射後；深藍是沒用到的空間） |
| `bake_<場景>_view<N>.png` | 套上烘焙光的場景：材質顏色 × 光照貼圖＋自發光，加上幾顆**用探針照亮的球**（代替角色） |
| `bake_<場景>_view<N>_light.png` | 只看光：白色表面 × 光照貼圖（舞台的材質幾乎全黑，要看這張才看得出光） |

客廳用的太陽從窗戶那一側照進來（朝向太陽 (0.75, 0.45, 0.45)，曝光 6×）：地板上有窗格的光斑與柔和邊緣、窗邊牆面與天花板有反彈光、檯燈（自發光球）照亮周圍。探針球：陽台上的那顆受光，室內的依朝窗的一側較亮；室內探針的太陽可見度是 0。

客廳的畫作貼圖疑似不是 CC0（見 `scenes/SOURCES.md`），這些截圖只給使用者本人看，不要公開。

---

## 1. 第二組 UV

`layout.rs`。單位是「unit」＝一個頂點 stream 掛在一個 palette 矩陣（一個網格節點實例）上：同一個網格掛在兩個節點，會得到兩份光照貼圖空間（光不同）。

- **檔案的 TEXCOORD_1**：先檢查能不能當光照貼圖用：數值有限、退化（UV 面積為 0）的三角形 ≤ 1%、在 256 格上光柵化不重疊。通過就把整組 UV1 當成一個 chart，依「實際表面積 ÷ UV 面積」縮放到正確的 texel 密度。客廳 17 組 UV1 只有 3 組通過（其餘是重複貼圖用的 UV，會重疊）。
- **自動展開**：
  1. 依位置焊接頂點（UV 接縫不會切斷 chart）；
  2. 從面積最大的三角形開始，沿共用邊長成 chart，法線與種子的夾角 ≤ 45°；
  3. 投影到 chart 平均法線的平面，旋轉到主軸方向（包圍盒較小）；
  4. 投影若自己重疊（光柵化檢查），用 15° 重新長；再重疊就拆成單一三角形；
  5. 所有 chart 依高度排序、分層（shelf）打包，chart 之間留 `padding`（預設 2）texel 的邊；要求的密度放不進 `max_atlas_size`（預設 4096）就用二分法找放得進的最大密度。
- 輸出：每個 unit 一份**新的、切開的頂點表**（`source` 指回原 stream 的頂點）與每個 draw 新的索引、圖集座標 0..1。測試確認不同 chart 不會蓋到同一個 texel 中心。

### 為什麼不用 xatlas

xatlas（MIT 授權，C++）是最常用的展 UV 程式庫，Rust 有綁定（例如 `xatlas-rs`），但要下載 C++ 原始碼編譯；而且它對 120 萬三角形的客廳單執行緒要跑很久，會吃掉一分鐘目標的大半。這裡的需求（光照貼圖、可重疊判斷、平行處理）用上面的做法就夠，客廳全部展開＋打包 0.37 秒。品質上的差距：xatlas 的 chart 邊界與拉伸較好、打包較緊；這裡的 chart 較碎（客廳 4.4 萬個），留白較多。若之後要換，介面只有 `layout::build` 一個進入點。

## 2. 烘焙

`bake.rs`（流程）、`gpu.rs`＋`shaders/bake.wgsl`（GPU）、`cpu.rs`＋`bvh.rs`（CPU）。兩條路的估計式相同，測試比對結果。

1. **光柵化圖集**（`raster.rs`，CPU、多執行緒）：每個 texel 取「離 texel 中心最近、且在 0.75 texel 內」的三角形上的最近點（保守式光柵化，細三角形也有 texel），記下位置、內插法線、幾何法線（依頂點法線決定正反）、漫射反照率（基底色 × 貼圖 × 頂點色 × (1 − 金屬度)，貼圖縮到 256 px 取樣）、自發光。
2. **哪些東西擋光**：看 baseColor 的 alpha（≥ 0.5 擋光），不看 alphaMode。客廳的窗玻璃是 OPAQUE 但 alpha 0.1，木頭與畫框反而是 BLEND 但 alpha 1；照 alphaMode 判斷，房間裡會沒有陽光。
3. **直接光**（每 texel 128 條陰影光線）：太陽是有角半徑（預設 0.01 rad）的圓錐，點光與聚光是半徑 5 cm 的球；強度單位與衰減照 KHR_lights_punctual（和 `scene::Light`、pbr 相同）。檔案的平行光不用，由主光取代（和 yugodo 一樣由光卡片決定太陽）。
4. **收集**（每 texel `samples` 條餘弦分布光線）：射出場景看到天空（`pbr::env::EnvironmentData` 的立方體，含地平線下的地面，重新取樣成 256×128 經緯表）；打到正面看到「該點反照率 × 目前光照貼圖 ＋ 自發光」；打到背面算黑並記錄。每做一次收集就多一次反彈（`bounces` 次，前幾次用 1/4 光線數）。
5. **埋在幾何裡的 texel**：第一次收集時超過一半光線打到背面的 texel（牆壓住的地板、沙發內部）丟掉，由鄰居擴張補上，避免漏光。
6. **降噪**（`denoise.rs`）：邊緣保留的 à-trous（5×5，間距 1、2、4、8），權重看同一 chart、法線、平面距離、亮度差與世界距離（間接光 15 cm、直接光 3 cm，只做 1 次，保住陰影邊緣）。間接光與直接光分開濾。
7. **接縫**：每次收集後把有效 texel 往外擴張 `padding + 2` 圈（8 鄰域加權平均），雙線性取樣與 mip 不會在 chart 邊緣拉進黑色。
8. **輸出**：RGBA16F，值是「照度 ÷ π」，所以 **漫射輻射度 ＝ 反照率 × 光照貼圖**；單位與燈光相同（yugodo 主光 1.0），和 pbr 的其他東西一樣乘 `pre_exposure`。alpha 1 表示有表面、0 表示空白。

GPU 端：所有擋光三角形放進一個 BLAS（不帶索引、world 座標）、一個 TLAS 實例；`primitive_index` 直接對應三角形，查它三個角的圖集座標與定向法線。工作分批送出（每批約 1.2 億條光線），不會觸發驅動的逾時；每批之後更新進度。

### CPU 退路

沒有 ray query（或 `Backend::Cpu`）時，同樣的估計式在 CPU 上跑：分箱 SAH 的 BVH、所有核心平行。客廳以預設設定 36.6 秒（24 執行緒，上表）。`BakeSettings::draft()`（10 texel/m、64 條光線、2 次收集）適合 CPU 的快速預覽。

## 3. 光照探針（角色用）

`probes.rs`。在擋光幾何的外框上鋪規則網格（預設 0.5 m，總數上限 32,768，超過就放大間距），每個探針射 `probe_rays` 條 Fibonacci 球面光線（每個探針隨機旋轉），把看到的光投影到 9 個 SH 係數（RGB），再做餘弦卷積：

- 內容：天空、場景表面反射的光（含太陽照亮處的反光）、自發光、檔案點光與聚光的直接光。**不含主光的直射**，主光由角色的即時光負責。
- `sun_visibility`：64 條光線看太陽可見的比例。
- 與 pbr 的環境 SH **同一個慣例**：`pbr::env::sh_irradiance(&sample.sh, n)` 就是法線 `n` 的照度。
- 超過 25% 光線打到背面的探針在牆或家具裡面，標成無效：值由有效鄰居補上，取樣時權重只有 1/50。
- `ProbeGrid::sample(位置)`：8 個鄰居的三線性內插，每次 0.03 µs。

客廳：陽台上 ambient 0.39、太陽可見 0.99；室內角落 0.017、太陽 0（測試要求亮處 > 暗處 × 2）。

## 4. 快取與背景執行

`cache.rs`、`job.rs`。

- 鍵：場景檔位元組（FNV-1a 64，跨版本、跨機器穩定）＋所有影響結果的設定（太陽、天空參數與照度、點光開關、自發光開關、解析度、光線數、反彈數、降噪、探針）＋格式版本。`backend` 不算在內（GPU 與 CPU 結果共用）。
- 檔案：`<快取資料夾>/<鍵 16 位十六進位>.lmbake`，先寫暫存檔再改名；壞掉或版本不同的檔當作沒有，重烘覆蓋。快取資料夾由呼叫端決定（工作資料夾裡，不進 git；測試用 `target/`）。
- `load_or_bake(場景路徑, 設定, 快取資料夾, 裝置, 進度)`：有就讀，沒有就烘並存。
- `BakeJob::start(場景路徑, 設定, 快取資料夾, Device::Own | Shared{..} | None)`：在 `bake` 執行緒跑；`progress().percent()`、`progress().stage()`（uv、raster、accel、direct、bounce、probes）、`try_take()`、`wait()`、`cancel()`（在下一個階段邊界停）。進度不會倒退（測試）。

## 5. 程式介面

```rust
use bake::{BakeSettings, SunLight, BakeJob, Device};

let sun = SunLight { direction: main_light_dir, color, illuminance: 1.0, angular_radius: 0.01 };
let settings = BakeSettings::default().with_sun(sun, 0.3); // 天空照度 = 0.3 × 太陽，和 pbr 的環境一致
let mut job = BakeJob::start(scene_path, settings, cache_dir, Device::Own);
// 每格
if let Some(result) = job.try_take() { let baked = result?; /* 上傳 */ }
let percent = job.progress().percent();

// 套用
let (scene_with_lm_uv, _) = bake::apply::with_lightmap_uv(scene, &baked.layout); // TEXCOORD_1 = 光照貼圖座標
let texture_bytes = baked.lightmap.bytes();      // Rgba16Float，width × height
let probe = baked.probes.sample(character_hips); // ProbeSample { sh, sun_visibility }
```

| 型別／函式 | 用途 |
|---|---|
| `BakeSettings`、`SunLight`、`Backend` | 設定；`with_sun(太陽, 天空比例)`、`draft()` |
| `BakeSettings::scene_light_scale` | 檔案點光與聚光的倍數（預設 1；yugodo 用 1/300，和它即時畫的燈一樣亮）。只有不等於 1 時才算進快取鍵，所以舊的快取照用 |
| `bake(&Scene, &設定, Option<GpuContext>, &Progress) -> Baked` | 同步烘焙 |
| `load_or_bake`、`BakeJob`、`Device` | 快取、背景 |
| `Baked { layout, lightmap, probes, stats }` | 結果；`light_at(場景, 點, 法線)` 查某點的光（測試、工具用） |
| `LightmapLayout { width, height, texels_per_meter, units }`、`UnitLayout { stream, palette, draws, indices, source, uv, .. }` | UV |
| `Lightmap { width, height, texels: Vec<[u16; 4]> }` | RGBA16F 位元；`get`、`sample`、`bytes` |
| `ProbeGrid`、`ProbeSample { sh: [Vec3; 9], sun_visibility }` | 探針；`irradiance(n)`、`ambient()` |
| `apply::with_lightmap_uv(Scene, &layout) -> (Scene, Rewritten)` | 把光照貼圖座標放進 TEXCOORD_1 |
| `view::SceneView` | 驗證用繪製器（不是給 yugodo 用的） |
| `open_ray_query_device()` | 開一個有 ray query 的裝置（rt 的做法） |

---

## 整合進 yugodo（由場景渲染 session 接上）

### 畫質卡片

「陰影／光照」從現在的即時陰影，改成三選一，外加一個組合：

| 選項 | 場景 | 角色 | 成本 |
|---|---|---|---|
| 即時陰影貼圖 | pbr 的燈＋陰影貼圖 | 同 | 每格畫陰影貼圖 |
| 光追 | `prototype/rt` 的 ray query 陰影＋AO | 同 | 每格約 1.3 ms（1080p） |
| 烘焙 | 光照貼圖（太陽、天空、反彈、場景燈、自發光全在裡面） | 探針 SH＋主光 × 探針的太陽可見度 | 幾乎 0（多一次取樣） |
| **烘焙＋即時角色陰影**（建議預設） | 光照貼圖；角色的陰影另外用只含角色的陰影貼圖投到場景上 | 探針 SH＋主光，主光用陰影貼圖（只畫角色）與探針的太陽可見度相乘 | 一張只有角色的小陰影貼圖 |

### 接法

1. **觸發烘焙**：選了烘焙，或在烘焙模式下改了光卡片（太陽方向、強度、顏色、天空比例）或換場景，就 `BakeJob::start(場景檔, 設定, 工作資料夾的快取, Device::Own)`。設定沒變會直接從快取讀（客廳 0.1 秒）。
   - `Device::Own` 另開一個裝置，烘焙不佔繪圖的 queue；yugodo 的裝置若有開 `EXPERIMENTAL_RAY_QUERY` 也可用 `Device::Shared`。沒有 ray query 就自動走 CPU。
   - 烘焙中畫面維持原本的即時模式，卡片顯示「烘焙中 37%」（`progress().percent()`、`stage()`）；再改設定就 `cancel()` 舊的、開新的。
   - 快取放工作資料夾（例如 `cache/bake/`），不進 git。每筆 90–140 MB，要有清理策略（例如保留最近 N 筆）。
2. **座標**：烘焙在場景檔自己的座標裡。場景卡片的位置／轉向／縮放：
   - 主光方向要轉進場景座標：`settings.sun.direction = 轉向⁻¹ × 世界的主光方向`（天空跟著）。轉向一改，光照就不同，要重烘（鍵會變）；只平移或等比縮放不用重烘。
   - 角色取樣探針前，把角色位置轉回場景座標（placement 的反矩陣）；SH 的方向也要轉（SH 旋轉，或簡單做法：把要查的法線轉進場景座標再 `irradiance(n)`）。
3. **場景幾何**：`apply::with_lightmap_uv(scene, &baked.layout)` 得到 TEXCOORD_1 ＝ 光照貼圖座標的場景，照原本的路徑交給 `pbr::PbrScene::from_scene` 上傳（pbr 已支援 TEXCOORD_1）。這會把頂點依 chart 切開（客廳頂點數約增加 1.5–2 倍）；用到 TEXCOORD_1 的材質貼圖（測試場景沒有）會改讀光照貼圖座標，`Rewritten::materials_using_uv1` 會列出。
4. **pbr shader**（pbr 的維護者改）：多一個 `lightmap: texture_2d<f32>`（Rgba16Float、線性過濾、clamp）。烘焙模式時：
   - 漫射 ＝ 反照率 × (1 − 金屬度) × `textureSample(lightmap, uv1).rgb`，取代「主光直射 ＋ SH 環境漫射」（兩者都已在光照貼圖裡），再乘 `pre_exposure`；
   - 主光與檔案燈的**鏡面**照舊即時算（光照貼圖只有漫射），但乘上光照貼圖算出的遮蔽（例如 `min(1, 光照貼圖亮度 / 未遮擋時的亮度)`），否則陰影裡的物體仍有太陽高光；環境鏡面（預過濾立方體）同理；
   - 自發光照舊加。
5. **角色**：每格對每個角色在臀部（或頭與臀部平均）取樣一次 `probes.sample(位置)`（0.03 µs）：
   - MToon：把 SH 的照度當環境光（MToon 1.0 規格的 GI，或 `giEqualizationFactor` 那種平均化），主光乘 `sun_visibility`；
   - 「烘焙＋即時角色陰影」時，主光的陰影用只含角色的陰影貼圖；場景擋住角色的陰影用 `sun_visibility`（探針 0.5 m 一格，邊緣較軟）。要更準就把場景也畫進陰影貼圖（即時陰影模式的成本）。
6. **角色投在場景上的陰影**：光照貼圖沒有角色。組合模式下場景 shader 對主光做一次只含角色的陰影貼圖查詢，查到被擋就把光照貼圖的直射部分扣掉（需要把直射分開存，見「還沒做的」；簡化做法是乘一個固定比例，例如 0.4）。

---

## 測試

```powershell
cargo test
```

- 單元測試（14）：立方體貼圖反查與 pbr 的 `face_direction` 互逆、經緯表、天空照度符合設定、SH 常數輻射度得到 π、探針內插與略過埋住的探針、探針數上限、BVH 與暴力法一致、重疊判斷、分層打包不重疊、最近點、半精度往返、貼圖包覆模式、擴張。
- 合成場景（`tests/synthetic.rs`，10；場景用程式產生的 glTF：20 m 地面＋2 m 高的 4 m 屋頂＋1 m 方塊）：
  - 屋頂下的地面比空地暗、空地的值符合「太陽 cos ＋ 天空」的理論值（±15%）；
  - 探針在屋頂下看不到太陽、環境光較暗；
  - 方塊壓住的地面被判為埋住；
  - 可用的 TEXCOORD_1 被採用、重疊的被退回並自動展開成 6 個 chart；chart 之間不重疊；
  - **GPU 與 CPU 結果一致**（±10%，沒有 ray query 時略過 GPU 部分）；
  - 快取編碼往返、鍵會隨場景與每個光設定改變、不隨 backend 改變、截斷的檔案不接受；
  - 背景工作的進度單調到 100%、第二次從快取讀、改光之後重烘；
  - 自發光面板照亮下方地面（符合 form factor 理論值的範圍）、關掉自發光就沒有；
  - `apply::with_lightmap_uv` 後 TEXCOORD_1 查到的光與原本相同。
- 客廳與舞台（`tests/scenes.rs`，需要場景檔與有 ray query 的 GPU，否則印出 SKIP）：烘焙時間（客廳必須 < 60 秒）、快取寫入與讀回相同、輸出上述圖片、GPU 成本、探針亮處 > 暗處 × 2、沒有 wgpu 驗證錯誤。

測試只在離屏繪製，不開視窗、不碰滑鼠鍵盤與焦點。`cargo test`、`cargo clippy --all-targets` 都沒有警告。

## 限制

- **只有漫射**：光照貼圖不含鏡面；法線貼圖不影響烘焙（用的是頂點法線）。
- 半透明（alpha < 0.5）的表面完全透光，不會染色或減光；alpha 遮罩貼圖的鏤空（葉子）當成實心。
- 自發光表面只靠收集光線打到，小而亮的燈會有雜訊（降噪後是柔和的光暈）；需要時可改成對自發光三角形做顯式取樣。
- 雙面的薄片（窗簾、紙）只有一面的光。
- 展開的 chart 較碎、打包留白較多（見「為什麼不用 xatlas」）；舞台因為場景很大（185 m），降到 22.7 texel/m。
- 快取鍵只雜湊主檔案；`.gltf` 引用的外部 `.bin`、圖片改了不會察覺（兩個測試場景都是單一檔案）。
- 圖集最大 4096：CPU 端每 texel 約 70 位元組的暫存（4096² 時約 1.2 GB），烘焙完就釋放。
- 降噪與擴張在 CPU，大圖集時佔收集階段一半以上的時間。

## 還沒做的

- 直射與間接分開輸出（組合模式扣掉角色陰影處的直射用）；方向性光照貼圖（給法線貼圖用）。
- 降噪與擴張移到 GPU；自發光顯式取樣。
- 只重烘改變的部分（例如只改太陽時保留 UV 與光柵化結果）。
- DX12 與 Metal 上沒有實際跑過烘焙（Vulkan 有）；`rt` 的 DX12 ray query 在這台可用，應該同樣可行。

## Mac 上要驗證的項目

沒有 Mac 可測。程式只用 wgpu 的跨平台 API 與 WGSL：

1. `cargo test` 通過；`open_ray_query_device()` 在 Metal 上有沒有 ray query（macOS 15、`supportsRaytracing`），沒有時 CPU 退路的時間（M 系列多核心）。
2. `gpu_matches_cpu` 在 Metal 上要通過（ray query 的 `primitive_index`、`barycentrics` 語意與 Vulkan 相同）。
3. 儲存緩衝的大小限制：圖集 4096² 時單一緩衝約 134 MB，要確認 `max_storage_buffer_binding_size`。
4. Rgba16Float 光照貼圖的線性過濾。
