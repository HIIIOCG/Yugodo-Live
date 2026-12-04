# 介面圖示（Lucide）

來源、授權、版本與雜湊見 [SOURCES.md](SOURCES.md)。這份文件說明檔案怎麼組成，以及 egui 要用哪種方式顯示。

## 檔案

| 檔案 | 用途 |
| --- | --- |
| `lucide/*.svg`、`lucide/LICENSE` | Lucide 1.77.0 的原始圖示（33 個）與授權全文，內容和官方完全相同。 |
| `custom/*.svg` | 照 Lucide 規格自己畫的圖示（目前是「手指按鍵帽」的三個版本）。授權與來源見 SOURCES.md。 |
| `ui-icons.json` | 介面項目 → Lucide 名稱的對照表（例如 `"card.scene": "house"`）。要換圖示或加項目就改這裡。 |
| `lucide-24@1x.png`、`lucide-24@2x.png` | 圖集：白色線條、透明背景（straight alpha），每格 24 px 和 48 px，四周留 1 px 和 2 px 空白。 |
| `lucide-atlas.json` | 每張圖集裡各圖示的位置 `[x, y, 寬, 高]`（像素），以及 `roles` 對照表。 |

新增或更換圖示的步驟：

1. 從同一個 Lucide 版本下載 SVG 到 `lucide/`；Lucide 沒有的，照同樣的規格畫好放到 `custom/`（名稱不要和 Lucide 的重複）。
2. 在 `ui-icons.json` 加上角色名稱。
3. 執行 `python tools/build-icon-atlas.py`。
4. 更新 SOURCES.md 的清單與雜湊。

腳本只用 Python 標準函式庫，不需要安裝任何東西。輸出是固定的，`--check` 可以確認圖集和 SVG 一致。

## egui 怎麼顯示：兩種做法比較

目前 yugodo 用 egui 0.37（`egui`、`egui-wgpu`、`egui-winit`，`default-features = false`），已經有 `image` 套件（開了 `png`、`jpeg`）。

### A. 加 SVG 光柵化套件（`egui_extras` 的 `svg` 功能，底層是 resvg）

- **做法**：`egui_extras = { version = "0.37", features = ["svg"] }`，啟動時 `egui_extras::install_image_loaders(ctx)`，之後用 `egui::Image::new(egui::include_image!("../assets/icons/lucide/x.svg"))` 或 `ImageSource::Bytes` 載入，egui 依目前的 DPI 光柵化並快取。
- **會多出的套件**：egui_extras 0.37.0 的 `svg` 功能拉進 `resvg ^0.45.1`，再帶進 `usvg`、`tiny-skia`、`tiny-skia-path`、`svgtypes`、`roxmltree`、`kurbo`、`simplecss`、`strict-num`、`data-url`、`imagesize`、`xmlwriter`、`base64`、`flate2`、`siphasher`、`rgb`、`pico-args`、`log`、`arrayref`、`arrayvec`、`bytemuck`、`cfg-if` 等約 20 個。`svg_text`／`svg_images` 功能（字型、內嵌圖片）不需要，不要開。
- **授權**（2026-11-23 在 crates.io 與 GitHub 核對）：

  | 套件 | 版本 | 授權 |
  | --- | --- | --- |
  | egui_extras | 0.37.0 | MIT OR Apache-2.0 |
  | resvg、usvg | 0.45.1 | Apache-2.0 OR MIT（GitHub `linebender/resvg`） |
  | tiny-skia、tiny-skia-path | 0.11.4 | **BSD-3-Clause**（GitHub `linebender/tiny-skia`） |
  | arrayref | 0.3.9 | **BSD-2-Clause** |
  | svgtypes、kurbo、simplecss、roxmltree、data-url、arrayvec、cfg-if、log、base64、flate2、siphasher | — | MIT OR Apache-2.0 |
  | strict-num、imagesize、xmlwriter、rgb、pico-args | — | MIT |
  | bytemuck | 1.24.0 | Zlib OR Apache-2.0 OR MIT |

  全部是寬鬆授權，可以商用。BSD 和 MIT 類的授權要求散布時附上聲明，第三方授權清單要多列這些套件。
- **優點**：任何縮放比例（125%、150%、175%）都是銳利的；換圖示只要放 SVG；不需要建置步驟。
- **缺點**：多約 20 個 crate，編譯時間和執行檔都會變大；第一次顯示時要光柵化（很快，但發生在 UI 執行緒）；載入器透過 URI 運作，要自己管理快取的鍵和尺寸。

### B. 建置前先轉成 PNG 圖集（本資料夾已準備好）

- **做法**：啟動時用現有的 `image` 套件解碼 `lucide-24@2x.png`（DPI 縮放 1.25 以下可以用 `@1x`），呼叫一次 `ctx.load_texture(...)` 上傳成一張貼圖。畫圖示時用 `lucide-atlas.json` 的位置算 UV，`egui::Image::from_texture((id, size)).uv(rect).tint(color)` 或 `painter.image(id, rect, uv, color)`。白色線條乘上 `tint` 就是任何顏色（一般、懸停、停用）。
- **優點**：**不加任何 Rust 依賴**（`image` 的 png 功能已經開了）；只有一張小貼圖（2x 是 8 KB）、一次上傳、繪製時不用光柵化；結果固定，雜湊可以驗證；授權只有 Lucide 一份。
- **缺點**：非整數縮放（例如 150%）時，是從 2x 圖縮小，線條會稍微柔一點；要新的尺寸或比例，就得重跑腳本（`--size 20 --scales 1 1.5 2` 這類參數已經支援）；改圖示要多一個步驟。

### 建議：先用 B

- 介面圖示是固定的一小組（33 個），尺寸也固定，正好適合圖集。
- 不加依賴，維持 yugodo 目前「依賴少、`default-features = false`」的方針，也不影響介面外殼 session 的 Cargo.toml。
- 缺點只在非整數縮放時略柔。實際用 150% 看起來不夠銳利時，再加 `--scales 1 1.5 2` 產生 1.5x 圖集，依 `ctx.pixels_per_point()` 挑最接近的一張就好，仍然不需要新依賴。
- 之後要讓 AI 在執行時加入任意 SVG 圖示（不在建置清單裡的）時，才值得改用 A。到時候 SVG 原檔和 `ui-icons.json` 都可以沿用。

接線時建議的小結構（給介面外殼 session 參考，這次沒有寫進程式）：

```rust
struct Icons { texture: egui::TextureHandle, atlas_px: [f32; 2], rects: HashMap<String, egui::Rect> }
impl Icons {
    /// role 是 ui-icons.json 的鍵，例如 "card.scene"
    fn image(&self, role: &str, size: f32, color: egui::Color32) -> egui::Image<'_> { /* 查 roles → rects → UV */ }
}
```

## 轉圖集的方式（`tools/build-icon-atlas.py`）

- 讀 `ui-icons.json`，只處理用到的 SVG；找不到檔案就停下來並報錯。
- 支援 Lucide 用到的 SVG 元素：`path`（M L H V C S Q T A Z，含相對座標）、`rect`（含圓角）、`circle`、`ellipse`、`line`、`polyline`、`polygon`。不認得的元素會報錯，不會默默畫錯。
- 曲線和圓弧先切成線段。每個像素取 4×4 個樣本：樣本到線段的距離不超過半個線寬，就算在線條上，所以圓頭和圓角是精確的；有填色的形狀用非零環繞規則。
- 輸出 RGBA PNG：顏色全白，形狀放在 alpha（straight alpha），程式自己上色。每格四周留空白，用線性取樣時不會沾到隔壁的圖示。
- 已經用深色背景把兩張圖集放大檢查過，33 個圖示的線條、圓弧、圓角和 `palette` 的填色圓點都正確。
