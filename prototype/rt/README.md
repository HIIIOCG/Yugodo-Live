# rt：混合式光線追蹤原型

用 wgpu 30 的 ray query 做**光追陰影（柔和面光源）＋光追 AO＋自寫時空降噪**，沒有光追時**自動退回陰影貼圖＋螢幕空間 AO**。離屏繪製 `prototype/yugodo/scenes/` 的客廳與一個 CC0 角色，輸出 PNG 與每個 pass 的 GPU 時間。研究與建議見 [`prototype/research/raytracing.md`](../research/raytracing.md)。

獨立 crate（`Cargo.toml` 有空的 `[workspace]`）。依賴：wgpu 30.0.2（`dx12`、`vulkan`、`metal`、`wgsl`，和 yugodo 同版本）、glam、bytemuck、pollster、image（png、jpeg），以及以 path 唯讀依賴的 `../scene`（讀場景與角色）。沒有修改 yugodo、pbr、scene、fx。**沒有下載任何資料、SDK 或原生程式庫**：DX12 用的 DXC 是這台電腦已安裝的 Windows SDK 附的（見下文）。

```powershell
cd prototype\rt
cargo run --release -- probe                 # 每個後端能不能用 ray query（含實際發射光線的測試）
cargo run --release -- render                # 全部：Vulkan、DX12 × 光追、退路 × 1080p、4K
cargo run --release -- render --backend vulkan --size 1080
cargo run --release -- render --force-fallback   # 假裝沒有 ray query，驗證自動退路
cargo run --release -- info                  # 場景統計
cargo test
```

## 這台電腦的結果（2026-11-23）

`probe`：

| 後端 | 顯卡／驅動 | ray query | 測試光線 |
|---|---|---|---|
| Vulkan | RTX 5080，NVIDIA 610.88 | 有 | 命中 t = 2、旁邊沒命中，正確 |
| DX12 | RTX 5080，32.0.16.1088；DXC 1.8.2502.11（Windows SDK 10.0.26100） | 有 | 正確 |

`render`：場景 1,191,989 個三角形（客廳約 119 萬＋角色）、264 次繪製、56 張貼圖。每格 GPU 時間（毫秒，熱身 16 格後量 32 格的平均；`target/verify/timings.txt`）：

| 後端 | 做法 | 解析度 | G-buffer | 陰影貼圖 | 光追／陰影＋AO | 時間累積 | à-trous ×4 | 著色 | **合計** |
|---|---|---|---:|---:|---:|---:|---:|---:|---:|
| Vulkan | ray query | 1080p | 0.31 | – | 0.19 | 0.12 | 0.72 | 0.06 | **1.40** |
| Vulkan | ray query | 4K | 0.54 | – | 0.74 | 0.37 | 2.84 | 0.26 | **4.75** |
| Vulkan | 退路 | 1080p | 0.17 | 0.11 | 0.36 | 0.07 | 0.71 | 0.05 | **1.47** |
| Vulkan | 退路 | 4K | 0.54 | 0.11 | 1.36 | 0.41 | 2.85 | 0.25 | **5.52** |
| DX12 | ray query | 1080p | 0.21 | – | 0.20 | 0.07 | 0.78 | 0.05 | **1.30** |
| DX12 | ray query | 4K | 0.57 | – | 0.74 | 0.43 | 2.99 | 0.26 | **4.99** |
| DX12 | 退路 | 1080p | 0.18 | 0.11 | 0.43 | 0.07 | 0.79 | 0.05 | **1.64** |
| DX12 | 退路 | 4K | 0.54 | 0.16 | 1.62 | 0.45 | 2.99 | 0.25 | **5.99** |

- 建加速結構（場景＋角色兩個 BLAS、一個 TLAS）：Vulkan 約 55–62 ms，DX12 約 110–630 ms（第一次最慢），CPU＋GPU 牆鐘時間。
- 兩次完整執行的數字差距在 ±5% 以內。
- 在這張卡上光追（每像素 2 條光線）比退路（12 次 PCF＋8 次 SSAO 取樣）還便宜；最貴的是降噪的 4 次 à-trous。

### 輸出的圖（`target/verify/`）

檔名 `<後端>_<rt|fallback>_<1080p|2160p>_<種類>.png`：

| 種類 | 內容 |
|---|---|
| `final` | 最終畫面（降噪後） |
| `final_raw` | 不降噪、每像素 1 條光線的最終畫面 |
| `shadow_raw`／`shadow_denoised` | 光源可見度：降噪前／後 |
| `ao_raw`／`ao_denoised` | AO：降噪前／後 |
| `orbit_final` | 相機每格繞角色轉 1°、共 24 格後的畫面（驗證降噪的重投影） |

4K 只存 `final`。角色腳下與家具底下的柔和陰影、牆角的 AO 在光追版與退路版都有；光追版的接觸陰影比較貼、角色身上的陰影（頭髮、手臂）比較完整。

## 流程

每一格（`src/render.rs`）：

1. **G-buffer**（光柵化）：顏色（基底色×貼圖，alpha 遮罩丟棄）、朝向鏡頭的法線＋到鏡頭的距離、世界座標。
2. **陰影＋AO**，二選一：
   - **ray query**（`shaders/raytrace.wgsl`）：每像素 1 條光線射向球形光源上的隨機點（柔和陰影）、1 條餘弦分布的 AO 光線（半徑 0.6 m）；`TERMINATE_ON_FIRST_HIT | FORCE_OPAQUE`。
   - **退路**（`shaders/fallback.wgsl`）：主光源的 4096² 透視陰影貼圖（另一個 pass）、12 次旋轉 Poisson 盤 PCF；8 點的螢幕空間 AO。
3. **時間累積**（`shaders/temporal.wgsl`）：用上一格的相機重投影，深度與法線吻合才沿用歷史，累積平均與二階動差（最多 32 格）。
4. **à-trous**（`shaders/atrous.wgsl`）×4：間距 1、2、4、8 的 5×5 邊緣保留濾波，權重看法線、深度、數值（依變異數）。
5. **著色**（`shaders/composite.wgsl`）：基底色×（主光×可見度＋環境光×AO），ACES 色調映射、sRGB。

場景與角色是兩個 BLAS（角色之後要每格 refit），放在同一個 TLAS。每個 pass 用 GPU timestamp 計時。

### 偵測與退路

- `Gpu::open` 看 adapter 有沒有 `Features::EXPERIMENTAL_RAY_QUERY`；有才在 `DeviceDescriptor` 要求它，並給 `ExperimentalFeatures::enabled()`。
- 沒有時 `render` 只跑退路，產生的圖與數字格式相同。`--force-fallback` 可以在有光追的電腦上模擬。
- DX12：wgpu 要用 DXC 才會提供 ray query（FXC 的 shader model 最多 5.1）。程式依序找 `WGPU_DXC_PATH`、執行檔旁的 `dxcompiler.dll`、Windows SDK 的 `bin\<版本>\x64\dxcompiler.dll`；都沒有就用 FXC（DX12 只剩退路），不會下載。這台電腦用的是 Windows SDK 10.0.26100 附的 DXC 1.8.2502.11（`dxcompiler.dll` 簽章 Microsoft Corporation，`dxil.dll` 簽章 Microsoft Windows，皆有效）。產品散布要帶 `dxcompiler.dll` 與 `dxil.dll`，授權條款待確認（見研究文件 §1.2）；或在 Windows 只用 Vulkan。

## 測試

```powershell
cargo test
```

- 單元測試（3 項）：全部 shader 用 naga 解析並驗證（不需要 GPU；ray query 的 shader 加上 `enable wgpu_ray_query;`）、uniform 結構大小與 WGSL 相符、貼圖 mip 鏈。
- GPU 測試（`tests/gpu.rs`，沒有可用顯卡時印出原因直接通過）：每個後端有 ray query 時發射測試光線必須正確；在 320×180 用每個可用的做法各繪製一次，輸出不是全黑；`--force-fallback` 時只跑退路。

`cargo test`、`cargo clippy --all-targets` 都沒有警告。

## Mac 上要驗證的項目

沒有 Mac 可以測。程式只用 wgpu 的跨平台 API 與 WGSL，沒有 Windows 專用的程式碼（DXC 搜尋只在 Windows 生效），`metal` 後端已開；但**沒有在 macOS 上編譯過**（這台電腦沒有安裝 `aarch64-apple-darwin` 目標，安裝要下載，所以沒做）。在 Mac 上依序確認：

1. `cargo build --release` 能編譯，`cargo test` 通過。
2. `rt probe`：Metal 是否提供 ray query（需要 macOS 15 以上、`supportsRaytracing`）；測試光線結果是否正確（有開發者回報 Metal 上 ray query 結果錯誤，見研究文件 §1.2）。分別在 M1／M2（軟體光追）與 M3 以上（硬體光追）測。
3. `rt render --backend metal`：`target/verify/metal_*` 的圖與 Windows 版比對（陰影位置、AO、沒有破圖）；退路版也要看。
4. 每個 pass 的時間：Metal 是否支援 timestamp query（不支援時表格是空的，要改用 CPU 計時）；與研究文件 §5 的估計比對，決定 Mac 的預設解析度（是否要半解析度光追、1440p＋MetalFX 升頻）。
5. 4K 的記憶體：G-buffer 用了 RGBA32F 位置圖，4K 約 130 MB；統一記憶體的 Mac 要看總用量。
6. Rgba16Float／R32Float 的 storage texture 在 Metal 上可用（wgpu 的 Metal 後端應支援，要確認）。
7. 建加速結構的時間。

## 還沒做的

- 角色蒙皮後的 BLAS refit（目前角色是 T-pose 靜止）。
- 透明貼圖（葉子）在光線測試裡當成不透明；貼圖的 alpha 測試要在 ray query 的候選交點處理。
- 降噪優化：共享記憶體、3 次 à-trous、半解析度、G-buffer 打包（估計 4K 可從約 3.3 ms 降到 1.5 ms 以下）。
- 反射、GI（DDGI）、多光源；目前只有一個點（球形）主光源與固定的環境光。
- 材質只有基底色（沒有法線貼圖、金屬／粗糙度、自發光、卡通著色）。
- 真正的畫面輸出（視窗、交換鏈）：目前只畫到離屏的圖。
- MetalFX、NRD、OIDN 都沒有接。
