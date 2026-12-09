# pbr：場景的物理式著色

獨立的 Rust crate（wgpu 30，和 yugodo、fx 同一組後端），把 `prototype/scene` 讀進來的 glTF 場景用 **glTF 金屬度／粗糙度 PBR** 畫到 HDR 緩衝（`Rgba16Float`），環境光來自程式產生的天空。卡通角色維持 yugodo 原本的 MToon，只有場景走這裡。

- 以 path 唯讀依賴 `../scene`（場景讀取器的輸出就是這裡的輸入）；測試與驗證工具另外唯讀依賴 `../fx`（裝置、計時、色調映射、PNG）。
- 不改 yugodo、scene、fx 的任何檔案。yugodo 用它畫場景（`yugodo/src/scene_pbr.rs`），做法見「在別人的 pass 裡畫」與「整合進 yugodo」。

---

## 做了什麼

### 材質（glTF 2.0 金屬度／粗糙度）

| 項目 | 處理 |
|---|---|
| 基底色 | 係數 × 貼圖（sRGB）× 頂點色（COLOR_0） |
| 金屬度、粗糙度 | 係數 × 貼圖的 B、G 通道；粗糙度下限 0.03 |
| 法線貼圖 | 有 TANGENT（或 scene 產生的切線）就用；沒有就用畫面導數算切線框（Schüler 2013）。強度用 `normal_scale` |
| 遮蔽 | 貼圖 R 通道 × 強度，乘在環境光的漫射上；鏡面用 Lagarde & de Rousiers 2014 的鏡面遮蔽近似 |
| 自發光 | 係數（已含 `KHR_materials_emissive_strength`）× 貼圖（sRGB） |
| 第二組 UV | 每張貼圖依 `texCoord` 選 TEXCOORD_0 或 TEXCOORD_1 |
| `KHR_texture_transform` | 每張貼圖一個 2×3 矩陣（T·R·S，照規格） |
| alpha | OPAQUE、MASK（門檻 discard）、BLEND（由遠到近排序，不寫深度） |
| 雙面 | 背面時法線反轉 |
| `KHR_materials_unlit` | 直接輸出基底色 |
| 貼圖 | PNG、JPEG 解碼後在 CPU 產生 mip，超過 4096 縮小；KTX2、WebP 先跳過（記警告，用白色代替） |

BRDF 照 glTF 規格附錄 B：GGX 法線分布、高度相關的 Smith 可見度、Schlick 菲涅耳，漫射為 Lambert × (1 − F)。

### 燈光（`KHR_lights_punctual`）

- 平行光：強度是照度（lux）；點光、聚光：強度是光度（candela），距離平方衰減，`range` 用規格的視窗函數 `clamp(1 − (d/range)⁴)² / d²`；聚光用規格的內外錐角平滑過渡。
- 數量不限（逐像素迴圈，所有燈都算）；**沒有陰影**（下一步）。
- Hubs 場景的平行光元件：Hubs 把光的目標放在節點的 **+Z**（[`directional-light.js` L13–15](https://github.com/Hubs-Foundation/hubs/blob/master/src/components/directional-light.js#L13-L15)），不是 glTF 的 −Z。`scene` 讀取器目前兩者都回傳 −Z，所以 `mesh.rs` 的 `PbrScene::from_scene` 對 Hubs 來源的燈改用 +Z（照原本的 −Z，湖景的夕陽會往天上照）。

### 主光的陰影（`shadow.rs`）

- **兩張正交陰影貼圖**：
  - **靜態圖**（4096²）：只畫場景的實體與鏤空物件，範圍是角色附近（預設半徑 20 m，場景較小時取場景大小）。光轉動超過 0.1°、場景或它的擺放改變、角色移動超過半徑的 1/4 時才重畫（`needs_redraw`），平常不花時間。
  - **動態圖**（2048²）：每幀由呼叫端畫角色（只有角色），範圍貼著角色；深度往後多 50 m，所以後方的地板和牆都收得到角色的影子。
- **接收**：`SHADING_WGSL` 的 `shadow_visibility` 取兩張圖較暗的一張。每張圖用 12 點旋轉 Poisson 盤做 PCF（每像素依交錯梯度雜訊旋轉），柔化半徑以動態圖的 texel 計，靜態圖換算成同樣的世界大小。場景的 shader 只讓 0 號燈（主光，平行光）受陰影影響。
- **偏移**：產生陰影的 pipeline 用 slope-scaled depth bias（constant 2、slope 2），接收端沿法線推約一個 texel（斜照時最多三倍），剩下的比較偏移只有 0.0002，所以沒有 acne，也不會 peter-panning。光的方向空間以 texel 為單位對齊，所以鏡頭移動時陰影邊緣不會閃爍。
- **場景的外殼不擋主光**（預設）：寬度超過場景 60% 的 draw，只要在兩個軸上都超過，就當成外殼（牆、天花板、地板、地形；`is_shell`），不畫進靜態圖。否則室內場景的天花板和牆會把整間房間連同角色都遮住。家具、道具、角色照常投影。`ShadowSettings::shell_casts` 可以打開。
- **API**：
  - `renderer.prepare_static_shadow(..)` 在靜態圖過期時才畫；
  - `encode_static_shadow(..)`、`clear_static_shadow`、`clear_dynamic_shadow`；
  - `shadows()` / `shadows_mut()`：取得貼圖、comparison sampler、uniform；
  - `shadow::light_view_proj`、`box_depth`、`shadow_uniform`。
- GPU 測試 `an_occluder_casts_a_shadow_only_when_shadows_are_on`：
  - 遮擋物正後方的牆變黑（< 0.05），旁邊不變；
  - 關掉陰影時都亮；
  - key 沒變時不重畫。

### 光追陰影（ray query）

- 裝置有 `EXPERIMENTAL_RAY_QUERY` 時，`upload` 也建場景的加速結構：不透明與鏤空的 draw 進 BLAS（每個實例帶自己節點的矩陣），道具與外殼各一個 TLAS 實例（遮罩 1、2）；`set_placement` 更新實例矩陣，`encode_accel_update` 在下一個 encoder 重建 TLAS。
- shader 的 `sun_visibility`：`SUN_RAY_WGSL`（有 ray query）或 `SUN_MAP_WGSL`（只有陰影貼圖）。`shadow::with_rays(uniform, 光線數, 太陽半徑°, 外殼擋光)` 打開光追；`rays.x = 0` 時同一個 shader 走陰影貼圖。
- **深度預先繪製**：光追開著時（`ShadowMaps::traced`），`draw_solid` 先用只寫深度的 pipeline（`fs_depth`：只做剖面與鏤空的 discard）畫一遍，再用不寫深度的著色 pipeline 畫，所以被擋住的像素不打光線（`fs_main` 有 discard，否則只能在 shader 之後做深度測試）。位置輸出加了 `@invariant`，兩遍深度一致。只在有 ray query 的裝置上建這組 pipeline。
- GPU 測試 `ray_traced_shadows_match_the_occluder`（Vulkan，沒有 ray query 時略過）。

### 烘焙的光照貼圖

- `renderer.set_lightmap(device, queue, &mut scene, Some((寬, 高, RGBA16F 位元組)))`：場景的第 3 組 bind group（沒有時用 1×1 的替身）。值是「照度 ÷ π」，在 TEXCOORD_1 取樣（場景要用 `bake::apply::with_lightmap_uv` 上傳）。
- `FrameSettings::lightmap`（預設開）且場景有光照貼圖時：漫射 ＝ 反照率 ×（1 − 金屬度）× 光照貼圖，取代主光直射與 SH 環境漫射；燈的鏡面照舊即時算，但主光的鏡面乘上「光照貼圖亮度 ÷ 空曠時（太陽 cos ＋ 天空）的亮度」，環境鏡面乘上「光照貼圖亮度 ÷ 天空亮度」（各自夾在 0–1）。即時的 `sun`（角色陰影圖）小於 1 的地方，從光照貼圖扣掉那部分的太陽直射，所以角色的影子會投在烘焙的場景上。
- GPU 測試 `baked_lightmap_lights_the_diffuse`：常數光照貼圖 0.25 → 白色表面 0.25·π；關掉 `lightmap` 時是 0。

### 天空與環境光

- **天空**（`sky.rs`）：移植 three.js 的 `Sky`（Preetham 1999 的改版，Hubs 的 `skybox` 元件用的就是它；three.js 為 MIT，聲明在 `LICENSE-THREEJS.txt`）。參數：濁度、Rayleigh、Mie 係數與方向性、地面反照率；`SkyParams::from_hubs` 直接吃 Hubs 的 `skybox` 參數。**太陽方向跟著主光**（`with_sun_from_light`）。
- **環境資料**（`env.rs`）：
  1. 在 CPU 把天空取樣成 128 px 的立方體貼圖，地平線以下換成地面（反照率 × (太陽照度·sin(太陽高度角) ＋ 天空照度) / π，地平線下 0.03 的範圍內漸變）；
  2. 依「朝上的面受到的天空照度」= `sky_illuminance` 重新縮放（天空模型本身的絕對亮度沒有意義，這樣才能和燈光同單位）；
  3. 投影到 9 個球諧係數並做餘弦卷積 → **漫射用的輻照度**；
  4. GPU 上用 GGX 重要性取樣（128 個樣本、依 pdf 取來源 mip）預過濾成 64 px、6 層 mip 的立方體 → **鏡面反射**（粗糙度 0、0.2、…、1）；
  5. 環境 BRDF 用 Karis 2014 的解析近似（不需要查表貼圖）。
- 背景：沿視線取樣 128 px 立方體，加上太陽圓盤（角半徑 0.27°，亮度上限為參考白的 40 倍，會觸發 fx 的 bloom）。
- 換環境（天空或主光改變）約 14 ms（CPU 天空＋球諧，加 GPU 預過濾），只在改變時做。
- **限制**：環境光沒有遮擋。室內場景會從牆內被「天空」照到（`scene_example_room.png` 的天花板偏灰就是只收到地面的反射光）。之後要靠遮蔽貼圖、光照貼圖或螢幕空間 AO。

### 輸出

`Rgba16Float` 的線性 HDR（每個值都乘上 `pre_exposure`），可以直接當 `fx::Inputs::color`，交給 fx 的色調映射、bloom、FXAA。深度 `Depth32Float`，可用 MSAA（1 或 4）。

---

## 亮度：場景與 MToon 角色在同一張畫面

PBR 場景用的是物理單位（lux、candela），MToon 不是：yugodo 的 MToon 輸出「基底色 × 光的顏色（1.0）」，也就是**已經是顯示用的 0–1 值**。兩者對齊的方法：

1. **場景曝光以主光為基準**：`pre_exposure = pbr::pre_exposure(主光照度) = π / E`。這讓「被主光正面照到的白色 Lambert 面」在 HDR 緩衝裡剛好是 **1.0**，和 MToon 白色亮部一樣亮（`tests/gpu.rs` 驗證：誤差 < 6%，差的是介電質正面 4% 的菲涅耳）。主光強度改變時曝光跟著改，畫面亮度不會整體跳動，只有場景與角色的相對關係改變。
2. **角色的光跟著主光**：yugodo `Lighting` 的方向設成主光方向，`light_color` 設成主光顏色除以最大通道（例如湖景的夕陽 `#ffb22e`）。這樣角色和場景的色溫一致。
3. **沒有主光的場景**（室內）：以天空照度當基準：`pre_exposure(sky_illuminance)`；MToon 的 `light_color` 乘上 `E_主光 × pre_exposure / π`（沒有主光時就是環境光的比例）。
4. **天空照度**建議主光的 0.2–0.3（晴天的實際比例）。MToon 沒有環境光項，它的暗部顏色就是「環境光」；若場景很暗（夕陽、室內），角色的暗部會顯得太亮，這時可以把 MToon 的暗部色調暗，或之後用這裡的球諧係數做 MToon 1.0 規格的 GI 平均化（`giEqualizationFactor`）。
5. **fx 的曝光（EV）與色調映射**對場景與角色一起作用（它們在同一張 HDR 緩衝），不會破壞上面的對齊。fx 的中性曲線（PBR Neutral）在 0.76 以下幾乎不改顏色，MToon 的原色保得住；場景的高光與太陽則被壓縮。

---

## 程式介面

```rust
use pbr::*;

let env = EnvironmentSettings {
    sky: SkyParams::default().with_sun_from_light(main_light.direction),
    sky_illuminance: 0.3 * main_light.intensity,
    sun_illuminance: main_light.intensity,
};
let mut renderer = PbrRenderer::new(&device, &queue, 4, env);          // 4× MSAA
let scene = PbrScene::from_scene(scene::load_file(path)?);              // scene crate 的輸出
let gpu_scene = renderer.upload(&device, &queue, &scene);              // 緩衝、貼圖（含 mip）、材質

// 每幀
renderer.encode(&queue, &mut encoder,
    &Targets { color: &msaa_hdr, resolve: Some(&hdr), depth: &depth },
    &gpu_scene, &View::look_at(eye, target, fov, aspect, near, far),
    &FrameSettings { pre_exposure: pre_exposure(main_light.intensity), ..Default::default() },
    None /* 或 timestamp writes */);
```

- `encode` 是一個 render pass：不透明＋MASK → 天空 → BLEND（由遠到近）。它用 `queue.write_buffer` 寫每幀的 uniform，所以**同一個 `PbrRenderer` 每次 submit 只 encode 一次**。
- `resolve: Some(..)` 時多重取樣的顏色不保留（`StoreOp::Discard`）。
- `set_environment` 在天空或主光改變時呼叫；`FrameSettings::debug` 1 = 法線、2 = 只有環境光。
- 最後一個材質是預設材質（和 scene、yugodo 一樣）。

### 在別人的 pass 裡畫（yugodo 的用法）

```rust
// 管線配合呼叫端的 pass：取樣數、reverse-Z、後面還有哪些顏色目標（場景不寫，write mask 為空）
let mut renderer = PbrRenderer::with_config(&device, &queue,
    PassConfig { sample_count: 4, reverse_z: true, extra_targets: vec![PART_FORMAT, DISTANCE_FORMAT] }, env);
renderer.use_sample_count(&device, samples);            // MSAA 改了就換（每種只建一次）

// 背景執行緒：讀檔、解碼（平行）、建 GPU 資源都在那裡，繪圖執行緒只拿到結果
let uploader = renderer.uploader();                     // Clone + Send
let gpu_scene = std::thread::spawn(move || uploader.upload(&device, &queue, &scene)).join()?;

gpu_scene.set_placement(&queue, placement);             // 場景卡片的位置／轉向／縮放
gpu_scene.set_lights(&queue, &lights);                  // 主光（太陽）＋檔案的點光、聚光

// 每幀：pass 之前
renderer.prepare(&queue, &gpu_scene, &View::look_at_reverse_z(eye, target, fov, aspect, near),
    &FrameSettings { cutaway: Some((角色外框 min, max)), ..Default::default() });
// pass 之內，和自己的繪製交錯
let frustum = Frustum::from_view_proj(view_proj);
renderer.draw_solid(&mut pass, &gpu_scene, Some(&frustum));   // 回傳 draw call 數
renderer.draw_sky(&mut pass);                                  // 只畫在什麼都沒有的地方
for (i, depth) in renderer.blended(&gpu_scene, eye, forward, Some(&frustum)) { /* 和自己的半透明一起排序 */ }
renderer.draw_blended(&mut pass, &gpu_scene, i);               // 自己綁好所有東西，可以穿插
```

- **reverse-Z**（`PassConfig::reverse_z`）：深度清成 0、比較用 `GreaterEqual`、天空畫在深度 0（背景 pipeline 的 WGSL override 常數 `FAR_DEPTH`）；配 `View::look_at_reverse_z`（無限遠平面）。大場景不會被遠平面切掉，`Depth32Float` 的精度隨距離均勻。
- **視錐剔除**：每個 draw 在上傳時算好世界外框（`set_placement` 後重算），`Frustum` 用 view-projection 的列組出平面，兩種深度慣例、有限或無限遠平面都適用（單元測試）。
- **實例化**：同一個 stream、材質、索引內容的 draw（同一個網格掛在多個節點）合併成一個 instanced draw，外框是各實例的聯集。
- **上傳**：貼圖依 CPU 核心數分批平行解碼與產生 mip（批次限制記憶體），再依序建立貼圖；同一張圖在同一個色彩空間只上傳一次。
- **共用著色（給角色用）**：`pbr::SHADING_WGSL` 是燈光與環境的結構（`Light`、`Env`）和 glTF BRDF 的函式（`sample_light`、`direct_light`、`sh_eval`、`env_brdf`），場景的 shader 也是用它組成的。`renderer.environment_bindings()` 給出同一份環境（預過濾的鏡面立方體、sampler、`Env` uniform），`environment_version()` 在環境重建時改變；`pbr::light_bytes(&燈光)` 把燈光寫成 `Light` 的 GPU 格式。yugodo 的「PBR 寫實」角色用這三樣和場景共用光照，不另外算環境。
- **剖切（cutaway）**：`FrameSettings::cutaway = Some((min, max))` 時，場景的片段若「從相機看過去，視線在它後面還會碰到這個盒子」就丟掉。用來讓牆、家具不擋角色：任何角度都只挖掉擋住盒子的部分，盒子內（腳下的地板）和旁邊、後面都保留（GPU 測試 `cutaway_removes_only_what_hides_the_box`）。每個片段多一次射線與盒子的測試。

---

## 驗證

```powershell
cargo build --release
```

```powershell
cargo test
```

```powershell
cargo run --release --example pbr-verify
```

- `cargo build --release`（含測試與範例）、`cargo test`：無警告、全部通過（單元測試 18 項、GPU 測試 8 項）。
- GPU 測試（`tests/gpu.rs`，裝置共用、輪流執行）：
  - 白色 Lambert 面在 2 lux 平行光下、`pre_exposure(2)` → 1.0（±6%）；
  - 點光 8 cd：1 m 時 1.0、2 m 時剛好 1/4（平方反比）；
  - 聚光：錐內亮、錐外完全為 0；
  - 只有天空 0.5 時，朝上的白面在 `pre_exposure(0.5)` 下亮度 1.0（±10%，球諧近似）；
  - 背景沿 4 個方向取樣，和 CPU 天空函數一致（±5%）：確認立方體貼圖的面方向與上傳一致；
  - 剖切：盒子在牆後時牆的中央不畫，盒子在牆前、穿過牆、在旁邊時照常畫；
  - 法線貼圖：+Y（綠）與 +X（紅）分別讓法線偏向貼圖的上方與右方，**有切線與沒有切線（畫面導數）兩條路徑都對**。這個測試抓到並修正了導數路徑的符號錯誤（wgpu 的 `dpdy` 向下，和 Schüler 原式的 OpenGL 慣例相反）。
- `pbr-verify` 不開視窗，PNG 寫到 `target/verify/`（經 fx 的中性色調映射＋bloom，1920×1080、4× MSAA）：
  - `grid_sun_sky.png`：7×7 球陣列，由下到上金屬度 0→1、由左到右粗糙度 0→1，主光 1＋天空 0.3；另有 `_normals`、`_ambient_only` 除錯圖；
  - `grid_sky_only.png`：只有天空環境光；
  - `grid_point_spot.png`：暖色點光 8 cd＋冷色聚光 40 cd，天空 0.05；
  - `scene_wide_open_space.png`、`scene_surrounded_lake.png`：Hubs 場景，用檔案裡的平行光與 skybox 參數（湖景是夕陽）；
  - `scene_concert_stage.png`：沒有燈光，加一盞預設太陽；
  - `scene_example_room.png`：室內，只有天空環境光；
  - `report.md`：設定、載入時間與計時。
  - 室內場景的畫作貼圖疑似不是 CC0（見 `yugodo/scenes/SOURCES.md`），它的渲染圖只留在本機的 `target/`，不要公開。

### 實測（RTX 5080，DX12，2026-11-23）

場景 pass（不透明、天空、半透明，4× MSAA 解析到 HDR；不含色調映射）的 GPU 時間，100 幀中位數：

| 畫面 | 三角形 | 1920×1080 | 3840×2160 |
|---|---:|---:|---:|
| 球陣列＋主光＋天空 | 約 11 萬 | 0.078 ms | 0.262 ms |
| 球陣列＋只有天空 | 約 11 萬 | 0.076 ms | 0.264 ms |
| 球陣列＋點光＋聚光 | 約 11 萬 | 0.095 ms | 0.309 ms |
| hubs-wide-open-space | 2 | 0.063 ms | 0.250 ms |
| hubs-surrounded-lake | 30,654 | 0.091 ms | 0.347 ms |
| ipoly3d-concert-stage | 77,396 | 0.082 ms | 0.255 ms |
| shapespark-example-room | 1,164,921 | 0.280 ms | 0.601 ms |

- 一百多萬個三角形的室內場景在 4K 也只要 0.6 ms；瓶頸會先出現在陰影（還沒做）。
- 載入：室內場景讀檔 94 ms、上傳 345 ms（31 張貼圖平行解碼＋CPU mip；原本依序解碼是 0.92 s）。yugodo 在背景執行緒做這兩步，視窗不會停。
- 初始化（管線＋第一個環境）約 180 ms；換環境約 14 ms。

---

## 整合進 yugodo

已接上，程式在 `yugodo/src/scene_pbr.rs`（render 的子模組），說明見 yugodo 的 `docs/running.md`「場景」一節。重點：

- 場景和 MToon 角色在**同一個** render pass（共用 4× MSAA 的 HDR、部件 ID、距離三個顏色目標與深度），多重取樣的目標不必在兩個 pass 之間存回再讀入（4K 時那會多搬約 600 MB）。順序：角色實體 → 場景實體 → 天空 → 全部半透明（角色與場景一起由遠到近）。角色先畫，被角色擋住的場景像素由深度測試直接略過。
- 主光是「光」卡片的方向，照度 1、`pre_exposure = π`：被主光正面照到的白色 Lambert 面是 1.0，和 MToon 亮部一致。天空的太陽跟著主光，環境光是主光的倍數（卡片「環境光」，預設 0.3）。檔案裡的平行光由主光取代，點光、聚光（candela）以室內 300 lux 為基準換算。
- 環境（天空立方體＋球諧＋鏡面預過濾，約 14 ms）在光或環境光改變時重建，移動中最多每 150 ms 一次。

之後可以做：主光陰影（一張陰影貼圖，或角色用的接觸陰影）、室內的環境遮擋、KTX2 貼圖、`KHR_materials_*` 其他擴充（clearcoat、transmission 等目前忽略，列在 scene 的報告裡）、Hubs 場景的 `skybox` 參數（scene 讀取器還沒輸出）。

## 檔案

| 檔案 | 內容 |
|---|---|
| `src/sky.rs` | 天空模型（three.js Sky 移植）、Hubs 參數換算 |
| `src/env.rs` | 天空立方體、地面、照度縮放、球諧、GPU 預過濾 |
| `src/mesh.rs` | 輸入格式、`from_scene` 轉換（含 Hubs 光方向修正）、球陣列 |
| `src/renderer.rs` | 管線（`PassConfig`、各取樣數）、上傳（`SceneUploader`：平行解碼、mip、實例化、外框）、視錐剔除、剖切、每幀的 pass 或在別人 pass 裡的 `draw_*`、`pre_exposure` |
| `src/shaders/pbr.wgsl` | 材質與燈光著色 |
| `src/shaders/prefilter.wgsl`、`background.wgsl`、`common.wgsl` | 鏡面預過濾、天空背景、共用 |
| `examples/pbr-verify.rs` | 離屏驗證與計時 |
| `tests/gpu.rs` | GPU 測試 |
| `LICENSE-THREEJS.txt` | three.js 的 MIT 授權（天空模型） |

## 參考

- [glTF 2.0 規格](https://registry.khronos.org/glTF/specs/2.0/glTF-2.0.html)（附錄 B：BRDF）、[`KHR_lights_punctual`](https://github.com/KhronosGroup/glTF/tree/main/extensions/2.0/Khronos/KHR_lights_punctual)、[`KHR_texture_transform`](https://github.com/KhronosGroup/glTF/tree/main/extensions/2.0/Khronos/KHR_texture_transform)
- three.js [`Sky.js`](https://github.com/mrdoob/three.js/blob/dev/examples/jsm/objects/Sky.js)（MIT）；Preetham, Shirley, Smits, *A Practical Analytic Model for Daylight*（SIGGRAPH 1999）
- Brian Karis, *Real Shading in Unreal Engine 4*（SIGGRAPH 2013，GGX 重要性取樣與 split-sum）、*Physically Based Shading on Mobile*（2014，環境 BRDF 近似）
- Ramamoorthi & Hanrahan, *An Efficient Representation for Irradiance Environment Maps*（SIGGRAPH 2001，球諧輻照度）
- Christian Schüler, *Followup: Normal Mapping Without Precomputed Tangents*（2013）
- Lagarde & de Rousiers, *Moving Frostbite to Physically Based Rendering*（2014，鏡面遮蔽）
- Hubs [`directional-light.js`](https://github.com/Hubs-Foundation/hubs/blob/master/src/components/directional-light.js)
