# fx：yugodo 的後製模組

獨立的 Rust crate（wgpu 30，和 yugodo 同一組後端），把 HDR 場景色變成最終畫面，對應兩張卡片：

- **畫質**：bloom、曝光與色調映射、抖動、FXAA。動態模糊與升頻目前只有介面。
- **shader 風格**：角色的 shader。每個角色從下拉選單選一個 shader（或不用），只影響那個角色；每個 shader 有自己的參數與 preset。目前註冊了兩個：**YugoStylePost**（MToon＋Yugo 的 Blender 合成 MainFX 的 9 個效果，改寫成即時 pass）與 **PBR 寫實**（角色的材質用 glTF PBR 著色，和場景同一套光）。

另外提供每個 pass 的 GPU 計時。背景研究見 [`../research/render-effects.md`](../research/render-effects.md)（畫質）與 [`../research/yugo-compositor.md`](../research/yugo-compositor.md)（Yugo 合成的節點分析）。

目前**還沒接進 yugodo**（那邊有其他工作進行中），整合要改的地方見最後一節。

---

## 流程

```
HDR 場景色（Rgba16Float，線性，已解析 MSAA）＋（風格開啟時）遮罩/部件 ID、線性深度、AO（可省略）
  ├─ [角色 shader] 每一組「shader 與數值都相同」的角色跑一次（只有一組時直接跑；多組時先用遮罩挑出那組的角色），一組接一組；YugoStylePost 的 pass：
  │    ├─ yugo parts：部件 ID 與深度的小模糊（水平、垂直各一個 pass，①② 一起）→ ①② 部件交界
  │    ├─ yugo ao：沒有 AO 輸入時，從深度算螢幕空間 AO（半解析度）＋雙邊模糊
  │    ├─ yugo base：①②③ 套到顏色 → C3
  │    ├─ yugo env：④ 的 300 px 模糊（降到約 68 px 高再做高斯）
  │    ├─ yugo masks：⑥⑦ 遮罩的方形擴張/侵蝕＋模糊（全解析度）、⑧⑨（約 270 px 高）
  │    └─ yugo final：④⑤⑥⑦⑧⑨ 的逐像素運算 → 風格化後的 HDR 色
  ├─ bloom down：13 取樣降採樣 ×N（第一層加 Karis 平均與柔和門檻）  ← 半解析度 mip 鏈
  ├─ bloom up：3×3 帳篷濾波升採樣 ×(N−1)，加法混合回上一層
  ├─ grade meter／reduce（有自動白平衡、自動曝光、保護亮部或提亮暗部時）：畫面縮成 64×64 → 5×1 的測光結果
  ├─ composite：曝光 × 場景 + bloom → [白平衡、亮部、暗部] → 色調映射 → [對比、飽和度、暗角] → [抖動] → 輸出編碼
  └─ fxaa（開啟時）：讀 8 位元中間圖 → 輸出
輸出：呼叫端給的目標（sRGB 格式寫線性值、硬體編碼；非 sRGB 格式由 shader 自己編碼）
```

風格在色調映射之前、線性 HDR 上計算，和 Blender 合成器在 view transform 之前（scene linear）計算一致。

### 畫質

- Bloom 依 Jorge Jimenez《Next Generation Post Processing in Call of Duty: Advanced Warfare》（SIGGRAPH 2014）的降／升採樣鏈。卡通角色的顏色多在 0–1，所以保留一個柔和門檻（預設 1.0，膝寬為門檻一半），只有高光、邊緣光、自發光會發光。
- 色調映射：
  - **無（Standard）**：截斷到 0–1，和直接畫進 8 位元 sRGB 目標相同（測試逐值確認），也等於 Blender 的 Standard view transform。
  - **中性**：Khronos PBR Neutral。色相、飽和度不變，只壓縮高光；但規格有 0.04 的暗部偏移，0.5 會變 0.46（sRGB 188 → 181）。
  - **ACES**：Stephen Hill 的 RRT＋ODT 擬合，對比強、會偏色。
  - **AgX**：Blender AgX 的多項式近似（基底，無 look），高光柔和，但會降飽和度、把深色背景提亮。
- 調色（`grade.rs`，像相機那一段）：全部在 composite 這一個全螢幕 pass 裡做，前面只多兩個很小的 pass 測光。
  - **測光**：HDR 畫面縮成 64×64（每格 16 個取樣）；角色（部件遮罩的 alpha）不算，有「室內範圍」時範圍外（窗外的街、人群、車）也不算，所以角色走過去、公車開過去，房間的曝光和顏色都不會動。再用一個 5×1 的 float 貼圖算：中央加權的平均對數亮度、暗端（1%）和亮端（99.5%）、光源顏色（中等亮度、扣掉光源色後接近灰的像素，做三輪）。結果留在 GPU 上，這一格量、這一格就用，所以離線算單張圖也有。視窗（`Smooth`）隨時間慢慢跟（`adapt_time`，變亮照全速、變暗半速），而且有一段不反應的範圍（`adapt_band`，預設 0.15 EV，顏色是一半）：量到的值離目前保持的值不超過這個範圍就完全不動，超過才跟超出的部分——螢幕在閃、反彈光的雜訊都不會讓畫面呼吸。單張圖（`Instant`）沒有這段範圍。
  - **白平衡**：Bradford 錐細胞空間的色適應，在色調映射之前。自動的部分照 `auto_wb_strength` 拿掉估到的色偏；手動的色溫（6500 K = 不變，越高畫面越暖）和色偏（綠↔洋紅）乘在上面。亮度不變。三個限制讓它只修該修的地方：**室內範圍**（`wb_region`，世界座標的一個盒子，`PostFx::set_grade_view`／`set_grade_depth` 給鏡頭和場景深度；盒子外 0.3 m 淡出到完全不套，窗外保持原色，估光源時也不算）、**只校正有色偏的地方**（`wb_cast_only`：在對數錐細胞空間看每個像素往光源色偏了多少，0 = 中性或反方向、1 = 和光源同色；同一個房間裡被日光照到的窗台、紗簾、角色不會被推成藍的）、**角色比例**（`wb_characters`，預設 1 = 和畫面一致）。
  - **自動曝光**：把場景平均亮度帶到中灰，限制在 `auto_exposure_min`～`auto_exposure_max`；再加上 `exposure_compensation`（曝光補償）。自動曝光開著時不看 `exposure_ev`（手動曝光），所以以前為了補亮存過手動曝光的工作資料夾不會被加兩次；關掉自動曝光才回到手動值。Bloom／Glow 的門檻也用這個曝光。
  - **保護亮部**：亮端超過色調曲線「快到白」的位置（顯示約 90%）時，膝點以上改用對數曲線壓下來（每一級光圈保留一樣多，窗外還看得到東西）；膝點以下不動。**提亮暗部**：暗端低於曲線還看得出來的值時套一條只作用在中灰以下的 gamma，越暗提越多、到中灰剛好沒有；黑還是黑，不會蒙一層灰。
  - **順序**（照 `docs/research/channel-mixing-audit.md`）：曝光 → ＋泛光 → 窗外曝光 → 白平衡 → 亮部、暗部 → 暗角（以上都在線性的場景光上）→ 色調映射 → 對比（在 sRGB 編碼的亮度上繞著中灰，三個通道同一個增益，不改色相）、飽和度、自然飽和度 → 銳化（一道，亮度增益；差異量在場景亮度的對數上算，不超出鄰近範圍所以不會有白邊）→ 抖動。
  - **窗外**（`outdoor_ev`／`outdoor_contrast`／`outdoor_saturation`，要開室內範圍）：範圍外的像素另外降一點曝光、對比、飽和度，讓窗外是安靜的背景。
  - `PostFx::set_grade_mode`：`Smooth`（視窗，隨時間跟）、`Instant`（單張圖，預設）、`Manual`（不測光，只有手動值）、`Bypass`（整段略過）。兩個自動都關、其他是預設值時，composite 的旗標是 0，輸出和沒有這一段時逐位元相同（測試確認）。`Settings::auto_grade_off()` 一次關掉自動的部分。
- 抖動：編碼成 8 位元前加 ±0.5/255 的交錯梯度雜訊（Jimenez 2014），對應 Blender 的 `dither_intensity = 1`，避免大範圍模糊（④⑧⑨、bloom）出現色階。
- FXAA：FXAA 3.11 quality 版，12 步邊緣搜尋。在 sRGB 編碼值上算亮度，所以 composite 在 FXAA 開啟時先寫到 `Rgba8Unorm` 中間圖。
- 每個 pass 都是全螢幕三角形的 render pass（不用 compute），和 yugodo 的 blit 一致，對 Apple 的 tile GPU 也比較有利。

### 角色 shader

「shader」是一套完整的算圖處理方式；YugoStylePost 是第一個，之後會有好幾個。shader 放在角色裡：每個角色用下拉選單選一個（或不用），只影響那個角色；不同角色可以選不同的 shader，或同一個 shader 的不同設定。

**註冊表**（`fx::shaders`，`fx::settings::SHADERS`）：每個 shader 是一個 `ShaderDescriptor`：

| 欄位 | 內容 |
|---|---|
| `id` | 穩定的識別字，存進工作資料夾；參數的 key 是 `<id>.<名稱>`（例如 `yugo_style_post.drop_shadow_y`） |
| `name` | 顯示名稱，原樣顯示、不翻譯（例如 `YugoStylePost`） |
| `summary` | 一句說明（下拉選單的提示） |
| `params` | 參數描述，和畫質一樣用 `Param`（卡片、群組、標籤、單位、種類、範圍、預設、進階） |
| `presets` | 內建 preset（`ShaderPreset { id, name, apply }`），第一個是選這個 shader 時的預設 |
| `create` | 建立 GPU 端（`ShaderPass`） |
| `picture` | 和它搭配的畫面設定（YugoStylePost：色調映射「無」、抖動開），給整張畫面的「回到預設」用 |
| `unavailable` | 缺輸入時回報哪些參數跑不了 |

YugoStylePost 的內建 preset：

| id | 名稱 | 內容 |
|---|---|---|
| `yugo` | Yugo 預設 | Yugo `preset.blend` 的值（參數預設值） |
| `soft` | 柔和 | 陰影、AO、二次陰影、暗暈減弱，二次陰影較散，亮暈稍強、染色較淡：亮背景、可愛角色 |
| `contrast` | 強輪廓 | 分離陰影、邊緣光、二次陰影、暗暈加強，場景色融合減弱：角色在雜亂或暗的場景裡更突出 |

**PBR 寫實**（`fx::pbr_realistic`，id `pbr_realistic`）：角色的材質改用 glTF 金屬度／粗糙度 PBR 著色，光照和 PBR 場景相同：主光（太陽）、場景的點光與聚光、天空的環境光。這是「怎麼畫角色」，不是後製：它的 pass 什麼都不做，yugodo 畫角色時讀它的數值（`PbrRealistic::from_state`）。參數放在 `pbr_realistic::CARD`（「PBR 寫實」）卡片，不在舊的全域「shader 風格」卡片，角色卡片照 `DESCRIPTOR.params` 畫。

| 參數 | key | 範圍（預設） | 說明 |
|---|---|---|---|
| 曝光 | `.exposure` | −3～+3 EV（−0.4） | 角色的亮度；−0.4 讓白色在太陽＋天空下不超過 1.0（沒有色調曲線時不會截白） |
| 環境光 | `.ambient` | 0～3 ×（1） | 天空環境光的倍數 |
| 粗糙度偏移 | `.roughness_offset` | −0.5～+0.5（0） | 加在每個材質的粗糙度上 |
| 金屬度偏移 | `.metallic_offset` | 進階，−0.5～+0.5（0） | 加在每個材質的金屬度上 |
| 法線強度 | `.normal_strength` | 進階，0～2 ×（1） | 法線貼圖強度的倍數 |
| 補光 | `.fill` | 0～1（0.15） | 從鏡頭方向、主光另一側照來的補光（主光的倍數），只照這個角色 |
| 輪廓光 | `.rim` | 0～2（0） | 從後方照來的輪廓光，只照這個角色 |

內建 preset：

| id | 名稱 | 內容 |
|---|---|---|
| `natural` | 自然光 | 場景（或預設太陽與天空）的光，加一點補光 |
| `studio` | 攝影棚 | 三點光：補光 0.45、輪廓光 0.8、環境光 0.6、曝光 −0.2 EV |
| `soft` | 柔和 | 陰天：環境光 1.8、補光 0.35、粗糙度 +0.15、曝光 −0.6 EV |

**每個角色的選擇**（`fx::shaders::CharacterShader`）：

- `state: Option<ShaderState>`：選的 shader 和它所有的數值；`None` 是不用 shader。
- `preset: String`：數值從哪個 preset 來：內建 preset 的 id，或使用者 preset 的名稱（下拉選單顯示它）。
- 下拉選單：`choose(Some(id))` 換 shader（套它的第一個 preset；選同一個不會清掉數值）、`choose(None)` 不用。
- preset：`apply_preset(id)` 套內建 preset；`save_preset(名稱) -> UserPreset` 把目前的數值另存成使用者 preset；`apply_user_preset(&UserPreset)` 套用。`UserPreset { shader, name, values }` 由 yugodo 存在工作資料夾。
- 數值：`get` / `set` / `get_color` / `set_color`，key 和 `PARAMS` 相同（舊 key 也可以），超出範圍會夾住。
- 存檔：`overrides()` 是和 preset 不同的數值（preset 是內建的時候；使用者 preset 本身就存了全部數值），讀檔用 `CharacterShader::restore(shader, preset, &overrides, &使用者 presets)` 還原。

**`fx::Settings`**：

- `characters: Vec<CharacterShader>`：依角色槽位（slot）排；`character(slot)` 讀、`character_mut(slot)` 改（不夠長會先補上 `default_character` 的複本）。
- `default_character`：沒有自己一筆的角色用它。
- `shader_groups()`：把角色依「shader 與數值完全相同」分組（每組一個位元遮罩，表示哪些槽位用它）。

**合成**：`PostFx` 每一組跑一次 shader。

- 只有一組而且所有角色都用它時（所有人都一樣，最常見），直接跑，和以前一模一樣，不讀槽位。
- 否則每一組先用一個小 pass（`select.wgsl`）從部件 ID／遮罩圖挑出那組的角色（其他角色的遮罩清成 0），再跑那組的 shader；一組接一組，後一組讀前一組的輸出。
- 同一個 shader 被兩組用到時，各用一個獨立的 pass 實例（各自的參數緩衝與中間圖），同一幀裡不會互相蓋掉。
- 角色外圍的效果（二次陰影、暗暈、亮暈）屬於各自的角色，畫在各自那一組。

**槽位怎麼傳**：部件 ID／遮罩圖（`Inputs::mask_id`，`Rgba8Unorm`）的 **B 通道**是角色的槽位碼 `fx::shaders::slot_code(slot) = (slot + 1) / 16`（最多 16 個角色），R、G 仍是部件色，A 是角色遮罩。MSAA 解析後的平均值除以 A 就得回槽位碼，所以角色與背景的交界不會認錯；兩個角色重疊的邊緣像素可能歸到其中一個。只有角色之間的設定不同時才會讀這個值。

**新增一個 shader**（註冊表、角色選擇、preset、存檔、合成都不用改）：

1. 新增一個模組，例如 `src/my_shader.rs`：
   - `pub const ID`、`NAME`；
   - `pub const PARAMS: &[Param]`：key 為 `<ID>.<名稱>`、卡片 `settings::STYLE`；
   - `pub const SWITCH: Param`：key = ID 的開關（只給舊式全域設定用，照 YugoStylePost 的寫法）；
   - `pub const PRESETS: &[ShaderPreset]`：至少一個；
   - `pub const DESCRIPTOR: ShaderDescriptor`；
   - 一個實作 `ShaderPass` 的結構：`encode(ShaderFrame) -> Option<TextureView>`。`ShaderFrame` 帶 device、queue、encoder、要處理的顏色（線性 HDR）、`Inputs`（`mask_id` 只含這一組的角色）、相機、這組的 `ShaderState`（已夾住範圍；用 `number`、`color`、`flag`、`f32_or` 讀值）、計時器。輸出要和輸入同尺寸、`HDR_FORMAT`。
2. 在 `src/lib.rs` 加 `pub mod my_shader;`，在 `src/settings.rs` 的 `register_shaders! { crate::yugo_style_post, crate::my_shader, }` 加一行。

單元測試會自動檢查新 shader：每個參數都能存取、預設在範圍內、key 不重複、都屬於某個已註冊的 shader、精簡卡片每組最多 3 個數值。

### 舊設定的 key（自動轉換）

YugoStylePost 原本叫「Yugo 風格」，參數 key 是 `yugo_*`。改名規則只有一條：

| 舊 key | 新 key |
|---|---|
| `yugo`（總開關） | `yugo_style_post` |
| `yugo_<名稱>` | `yugo_style_post.<名稱>`（例如 `yugo_drop_shadow_y` → `yugo_style_post.drop_shadow_y`、`yugo_outer_alpha` → `yugo_style_post.outer_alpha`） |

完整的對照在 `fx::settings::LEGACY_KEYS`（44 組改名，加上 9 組搬到 TOON 層的，見下）。

**TOON 層（`fx::toon`）**：toon 角色怎麼吃場景的光（`toon.light_*` 九個參數，型別 `toon::ToonLight`）是角色自己的一層，放在 `CharacterShader::toon`，和它選哪個 shader 無關：`choose`、`apply_preset`、拿掉 shader 都不動它，`overrides()` 也不含它。以前這九個是 YugoStylePost 的「⓪ 場景光照」（`yugo_style_post.light_*`）；舊 key 一樣認得（`CharacterShader::get` / `set`、`Settings::get` / `set`、`CharacterShader::restore` 讀到舊 key 會放進 TOON 層）。當成整張畫面的 key 用 `Settings::set` 設時，是每個角色都改。算圖三層（BASE／TOON／STYLE）的說明在 repo 的 `docs/render-layers.md`。

**單一全域 shader 的舊設定**：以前只有一個全域的 YugoStylePost，用開關 `yugo_style_post`（更早是 `yugo`）和 `yugo_style_post.<名稱>` 的數值。這些 key 照樣可以用 `Settings::get` / `set` 讀寫：數值存在 `Settings::shared`（每個 shader 一份），開關打開時 `default_character` 就是這個 shader 加上這些數值，所以舊的工作資料夾載入後就是「每個角色都用 YugoStylePost＋原本的參數」。用舊 key 改數值時，數值還和全域相同的角色會一起變（行為和以前一樣）；角色自己改過的不受影響。

`fx::settings::param`、`Settings::get` / `set` / `get_color` / `set_color` 都同時接受新舊 key，所以 yugodo 存在工作資料夾的舊設定讀進來仍然有效；`fx::settings::migrate_key(key)` 把舊 key 換成新 key（其他 key 原樣回傳），讀檔時用它統一 key，存回去就是新格式。新加的 `yugo_style_post.ao_radius` 沒有舊 key（`yugo_style_post::NEW_KEYS`）。

### YugoStylePost

照 `research/yugo-compositor.md` §1.5 的公式，九個效果全部做了，預設值就是 Yugo `preset.blend` 的值。曲線用 Blender 自己取樣的 256 點表（`src/yugo_luts.rs`，由 `tools/gen_yugo_luts.py` 從 `research/yugo-compositor-luts.json` 產生），超出 0–1 時依 Blender 的 EXTRAPOLATED 模式線性外插。所有長度是 1080p 的像素，自動乘上 `輸出高度 / 1080`。

| # | 效果 | 做法 | 和 Blender 的差異 |
|---|---|---|---|
| ① | 分離陰影 | 部件 ID 與深度先用 Blender 的高斯核模糊（半徑 = 大小、σ = 大小/3），在偏移位置雙線性取樣；ID 不同且自己比較遠 → 套暗曲線 | 和 Blender 逐點一致（最大 1 階）。 |
| ② | 分離邊光 | 同上，鄰居比較遠 → 套亮曲線 | 同上 |
| ③ | 環境遮蔽 | AO 曲線＋飽和度 ×0.7（HSV），依 AO 值混合 | 有 `Inputs.ao` 時用它（和 Blender 逐點一致，最大 1 階）。**沒有 AO 輸入時改用螢幕空間 AO**（見下方），需要深度與 `PostFx::set_camera`；外觀和 EEVEE 的 AO 不會完全一樣。兩者都沒有就跳過。 |
| ④ | 場景色融合 | 角色內壓暗、和兩份位移縮放複本取亮（每個取樣點照公式算），再做大模糊得到環境色 | 300 px 模糊（σ = 100 px）改成：先平均到約 270 px 高，再降到約 68 px 高，在那裡做 σ ≈ 6.3 texel 的分離式高斯。4K 的第一步只取每 2 個像素。和 Blender 最大差 1 階。 |
| ⑤ | 陰影染色 | 純逐像素 | 無。Yugo 的 Range／Rotation 在群組裡沒有接線，不提供。 |
| ⑥ | 邊緣光 | 遮罩方形侵蝕 1 px → 模糊（σ = 10/3 px）→ 在偏移位置取樣 → 內緣帶 → ColorLighten | 全解析度、和 Blender 一致（最大 1 階）。 |
| ⑦ | 二次陰影 | 遮罩方形擴張 2 px＋模糊（σ = 5/3 px），取外緣帶 → ColorDarken | 全解析度。遮罩鏈改用 32 位元後，只剩 6 個接近全黑的像素差 2 階，其餘最多 1 階。 |
| ⑧ | 暗暈 | 擴張 25 px＋模糊（σ = 50/3 px） | 在約 270 px 高的解析度做：擴張 6 texel（兩個一維 pass），剩下的 1 px 用下方的邊緣位移公式。最大差 1 階。 |
| ⑨ | 亮暈 | 擴張 1 px＋模糊（σ = 100/3 px） | 同上（1 px 全部用公式）。最大差 1 階。 |

**擴張／侵蝕與模糊**：Blender 是「位移 → 方形擴張 n px（Dilate/Erode 的 Steps）→ 模糊」。位移和擴張、模糊可以交換順序，所以位移在最後取樣時才做，四個效果共用兩條遮罩鏈（⑥⑦ 一條全解析度、⑧⑨ 一條約 270 px 高）。每條鏈先做方形擴張／侵蝕（以該鏈的整數 texel，⑧ 的 13×13 拆成兩個一維 pass），再做高斯模糊；擴張量不足一個 texel 的部分（⑧ 的 1 px、⑨ 的 1 px），在最後逐像素把模糊值 `b` 換成 `Φ(Φ⁻¹(b) + n/σ)`（Φ 是常態分布累積函數，用 erf 近似），這對直線邊緣是精確的。

**模糊大小**：Blender 合成器的「Gaussian」與「Fast Gaussian」節點的大小都對應 σ = 大小/3（核心半徑 = 大小）。這是和 Blender 逐點比對量出來的（見「和 Blender 的比對」），原本研究文件推估的「Fast Gaussian 大小 = σ」會讓 ④⑥⑦⑧⑨ 的模糊寬三倍。

**遮罩鏈的精度**：⑥⑦⑧⑨ 的遮罩鏈（擴張、模糊）用 `Rg32Float`，最後取樣時手動做雙線性內插（32 位元浮點貼圖不能用硬體濾波）。顏色公式的暗化是 C·(1−f²)，f 接近 1 時對 f 的誤差很敏感；原本的 16 位元鏈在窄縫隙讓 ⑦ 差到 3 階，換成 32 位元後降到 2 階、只剩 6 個像素（見「和 Blender 的比對」）。

**螢幕空間 AO（③ 沒有 AO 輸入時）**：`yugo ao` 在半解析度從線性深度重建視空間位置與法線（每個方向取比較平的那一側，避免跨過深度邊緣），在投影後的半徑內取 12 個螺旋樣本，計算鄰點高出切平面多少（餘弦加權、隨距離淡出，McGuire 等 2011 的 Alchemy AO），再做兩次依深度加權的雙邊模糊（半徑 4、σ = 2 texel），避免 AO 滲過輪廓。`yugo_style_post.ao_radius`（進階，預設 0.25 m）是世界空間的取樣半徑，強度沿用 `yugo_style_post.ao_strength`。深度要是**視空間距離（公尺）**，才能還原位置；相機用 `PostFx::set_camera(Some(fx::styles::Camera::from_fov_y(垂直視角弧度, 寬/高)))` 設定，`None` 關閉。合成角色上的效果：只在部件之間的深度落差附近變暗（平均 3.9 階、範圍比合成 AO 大），因為測試角色的每個部件都是平面；真的 VRM 有曲面，效果會不同，要在 yugodo 接上後再看。

**透明背景**：和 Yugo 一樣，⑦⑧⑨ 只改 RGB、不改 alpha，在透明背景（OBS 疊加）上看不到。進階選項「外圍效果寫入 alpha」（`yugo_style_post.outer_alpha`，預設關）開啟後，⑦⑧ 的暗化會寫進 alpha。

**色彩管理**：Yugo 的 preset 是 Standard view transform、無 look、曝光 0、抖動 1。`Settings::yugo_preset()`（卡片的「回到 Yugo 預設」）因此會把色調映射設成「無（Standard）」並開啟抖動；風格本身和色調映射分開，也可以搭配中性、ACES、AgX。這裡的 AgX 是多項式近似，不是 Blender OCIO 的逐值結果；要完全一致，之後可以用 Blender 的 OCIO 設定烘一張 33³ 的 3D LUT，這一步還沒做。

**沒有做的部分**（都不屬於合成器）：Yugo 的材質層（`_MToonCustom` 的 ToonRamp 曲線、Shadow Mix、反向殼外框）要在 yugodo 的著色器裡做，曲線已在 `research/yugo-compositor-luts.json`（`ToonRamp/Float Curve.004`）。

### 場景整合（`yugo_style_post.scene_mode`）

Yugo 的 Blender 合成是給「角色疊在平面背景上」用的。角色站在有光的房間裡時，同一套做法會把背景乘黑（⑦⑧）、把角色壓暗變濁（③④），而且曲線、柔光、濾色是算在沒有上限的 HDR 值上。所以風格多一個模式，三個選項：

| 值 | | |
|---|---|---|
| 0 | 自動（預設） | 渲染端說有房間（`PostFx::set_scene_present(true)`）才開 |
| 1 | 關（Blender 原樣） | 永遠走原本的路徑 |
| 2 | 開 | 永遠開 |

沒有房間、或選「關」時，shader 走的是原本的分支，輸出逐位元不變（`fx-blender-compare`、`fx-verify`、`tests/yugo.rs` 原有的測試都不呼叫 `set_scene_present`）。開著時九個效果和滑桿照舊，改的是它們怎麼套：

- **工作空間**（`yugo_common.wgsl` 的 `work_in` / `work_out`）：場景色 × 這張畫面的曝光（有自動曝光時讀測光結果，否則手動 EV），0.8 以上平滑收到 1，混合在這個 0–1 的值上算；算出來的變化用每個通道的比例套回 HDR 值。同一個設定在亮場景和暗場景效果一樣；比白亮的地方不會被夾掉；沒被效果碰到的像素逐位元不變。白平衡不在工作空間裡。
- **③ 環境遮蔽**：往「自己的顏色變暗」（亮度照 AO 曲線、色相不變、飽和度 ×1.1），不是降飽和的曲線色；只作用在不亮的地方（工作空間最大通道 0.45→0.85 淡出），亮面不動。
- **④ 場景色融合 → light wrap**：模糊的背景色只加在輪廓內側約 3 px（1080p）的一圈，強度 = 滑桿 × 0.8（`LIGHT_WRAP_*`）；角色中間不動。
- **⑦ 二次陰影、⑧ 暗暈**：強度是滑桿的 1/2（`SCENE_OUTER_SHADE`；12-02 以前是 1/5，在房間裡淡到看不出來），顏色是卡片顏色和「周圍環境色的深色」的濾色合成（黑 → 環境深色，不會是純黑），直接乘在畫面上。接地靠房間真的影子和接觸遮蔽。
- **強度只用一次、照順序疊**：Blender 的 ColorDarken／ColorLighten 把強度用兩、三次（實際強度 s²、s³：邊緣光 0.5 只剩 1/8），⑥⑨ 還從 ⑤ 之前的顏色重新開始。場景整合裡每個效果都疊在前一個的結果上，強度只乘一次（`yugo_final.wgsl` 的 `lighten_once`）。Yugo 預設下，中灰房間裡每個效果改了幾階（`scene_integration_effects_show`，Blender 原樣 → 場景整合）：④ 12 → 15、⑤ 3 → 3（預設強度只有 0.1）、⑥ 37 → 65、⑦ 153 → 24、⑧ 18 → 11、⑨ 4 → 22；12-02 以前的場景整合是 8、3、37、9、4、4。
- **測光和泛光**（`post.rs`，只看 `set_scene_present`，和模式無關）：讀角色後製之前的畫面，角色的暈和邊緣光不會帶著曝光和泛光跑。

測試在 `tests/yugo.rs` 的 `scene_integration_*`。

## 程式介面

```rust
let mut fx = fx::PostFx::new(&device, output_format);          // 依輸出格式建 pipeline
let mut timer = fx::GpuTimer::new(&device, &queue, 16);       // 沒有 TIMESTAMP_QUERY 時全部回報 n/a
fx.set_camera(Some(fx::styles::Camera::from_fov_y(fov_y, width as f32 / height as f32)));  // 視角改變時再呼叫

// 每幀：
fx.encode(&device, &queue, &mut encoder,
    &fx::Inputs {
        color: &hdr_view,            // Rgba16Float，線性
        mask_id: Some(&mask_id_view), // Rgba8Unorm：RGB 部件 ID 色、A 角色遮罩（風格用）
        depth: Some(&linear_depth),  // R32Float：線性視距（公尺），背景要很遠（①②、螢幕空間 AO 用）
        ao: None,                    // R8Unorm，1 = 不遮蔽（③ 用）；沒有時改用螢幕空間 AO
        velocity: None,
        width, height,
    },
    &output_view, &settings, Some(&mut timer));
timer.resolve(&mut encoder);
queue.submit([encoder.finish()]);
timer.after_submit();
// … device.poll(wgpu::PollType::Poll) 之後：
timer.collect();
for t in timer.latest() { println!("{} {}", t.name, t.display()); }   // "yugo final 0.089 ms" 或 "n/a"
```

- 所有輸入都是單樣本（MSAA 已解析）、要有 `TEXTURE_BINDING`，尺寸和輸出相同。
- **遮罩可以是 0–1 之間、ID 是預乘的**：角色前面有半透明的東西（玻璃、紗簾）時，呼叫端把整個 texel 乘上 `1 − 不透明度`，風格的每個效果就照比例變淡；讀 ID 時先除回遮罩（`yugo_common.wgsl` 的 `unmasked_id`），槽位本來就是 `B / A`。
- **遮罩／部件 ID**（`mask_id`）：對應 Blender 的 Cryptomatte。RGB 是每個部件一個不同的顏色（相當於 Cryptomatte 的 Pick 色），A 是「要套風格的角色」遮罩；背景全 0。MSAA 解析後的平均值剛好讓遮罩邊緣抗鋸齒。部件可以用 mesh 或材質區分；以材質區分（頭髮、皮膚、衣服、眼睛）交界更多、①② 更明顯。半透明部件建議 alpha > 0.5 才寫入。
- **線性深度**（`depth`）：視空間距離，單位公尺；背景要寫一個很大的值（例如 1e4，超過 1000 視為背景）。①② 只比大小，螢幕空間 AO 要用它還原位置。
- 缺少輸入時（YugoStylePost）：沒有 `mask_id` 整個風格跳過；沒有 `depth` 跳過 ①②；沒有 `ao` 時，有深度且設了相機就用螢幕空間 AO，否則跳過 ③。`fx.missing_inputs(&settings, &inputs)` 回傳這些「開了但跑不了」的 key（風格整個跑不了時是風格 id），卡片可以反灰；靜態的 `PostFx::unavailable(&settings, &inputs)` 當作沒有相機。
- 參數用 `queue.write_buffer` 上傳，在下一次 submit 生效：**同一個 `PostFx` 每次 submit 只 encode 一幀**。視窗與離屏各用一個實例。
- 中間緩衝依尺寸快取，尺寸改變才重建；關掉的效果不跑對應的 pass。

### 設定與卡片

`fx::Settings` 是所有參數（畫質欄位＋`styles` 風格清單）；`fx::settings::PARAMS` 列出每個參數的 key、所屬卡片、群組（卡片的一列）、中文標籤、單位、種類（開關／小數／整數／選項／顏色）、範圍、預設值、是否已實作、是否屬於「進階」。卡片可以只走這張表產生控制項，用 `Settings::get(key)` / `Settings::set(key, f64)` 讀寫數值（開關 0/1、選項為索引），`get_color` / `set_color` 讀寫顏色；超出範圍會自動夾住。精簡卡片（不含進階）每個效果最多 3 個數值，有測試檢查。

**畫質**

| 群組 | key | 標籤 | 範圍 | 預設 | 已實作 |
|---|---|---|---|---|---|
| 色調映射 | `exposure_ev` | 曝光（手動，自動曝光關閉時才用） | −4～+4 EV | 0 | ✓ |
| 色調映射 | `tonemap` | 曲線 | 無（Standard）／中性／ACES／AgX | 中性 | ✓ |
| 色調映射 | `dither` | 抖動 | 開關 | 關 | ✓ |
| 白平衡 | `auto_wb` | 自動白平衡 | 開關 | 開 | ✓ |
| 白平衡 | `auto_wb_strength` | 自動強度 | 0～1 | 0.7 | ✓ |
| 白平衡 | `wb_region` | 只校正室內（窗外保持原色） | 開關 | 開 | ✓ |
| 白平衡 | `wb_region_min_x`…`wb_region_max_z`（進階） | 室內範圍的盒子 | 公尺 | x −5.3～5.3、高 −0.3～3.4、z −1.7～4.9 | ✓ |
| 白平衡 | `wb_cast_only`（進階） | 只校正有色偏的地方 | 開關 | 開 | ✓ |
| 白平衡 | `wb_characters`（進階） | 角色套用的比例 | 0～1 | 1 | ✓ |
| 窗外 | `outdoor_ev`、`outdoor_contrast`、`outdoor_saturation`（進階） | 窗外曝光、對比、飽和度 | −2～+1 EV、0.5～1.2、0～1.5 | −0.3、0.85、0.8 | ✓ |
| 白平衡 | `wb_temperature` | 色溫 | 2500～12000 K | 6500 | ✓ |
| 白平衡 | `wb_tint` | 色偏（綠↔洋紅） | −1～1 | 0 | ✓ |
| 自動曝光 | `auto_exposure` | 自動曝光 | 開關 | 開 | ✓ |
| 自動曝光 | `exposure_compensation` | 曝光補償 | −3～+3 EV | 0 | ✓ |
| 自動曝光 | `highlight_protect` | 保護亮部 | 0～1 | 1 | ✓ |
| 自動曝光 | `shadow_lift` | 提亮暗部 | 0～1 | 1 | ✓ |
| 自動曝光 | `auto_exposure_min`、`auto_exposure_max`（進階） | 自動曝光下限、上限 | −8～0、0～10 EV | −3、+6 | ✓ |
| 自動曝光 | `adapt_time`（進階） | 適應時間 | 0～30 秒 | 6 | ✓ |
| 自動曝光 | `adapt_band`（進階） | 不反應的範圍 | 0～1 EV | 0.15 | ✓ |
| 調色 | `contrast` | 對比 | 0.5～1.5 | 1 | ✓ |
| 調色 | `saturation` | 飽和度 | 0～2 | 1 | ✓ |
| 調色 | `vibrance` | 自然飽和度 | −1～1 | 0 | ✓ |
| 調色 | `vignette`、`sharpen`（進階） | 暗角、銳化 | 0～1 | 0 | ✓ |
| Bloom | `bloom` | 開啟 | 開關 | 關 | ✓ |
| Bloom | `bloom_intensity` | 強度 | 0～1 | 0.3 | ✓ |
| Bloom | `bloom_threshold` | 門檻 | 0～4 | 1.0 | ✓ |
| Bloom | `bloom_levels` | 擴散 | 2～8 層 | 6 | ✓ |
| 抗鋸齒 | `fxaa` | FXAA | 開關 | 關 | ✓ |
| 動態模糊 | `motion_blur`、`motion_blur_shutter` | 開啟、快門角度 | 開關、0～360° | 關、180° | 只有介面 |
| 升頻 | `upscaler`、`render_scale` | 方式、渲染比例 | 關／FSR 1／DLSS／MetalFX、50～100% | 關、100% | 只有介面 |

Bloom 強度的意義：升採樣鏈把每一層加總，composite 先除以層數再乘強度，加到曝光後的場景上；因此層數改變時整體亮度大致不變。

**shader 風格：YugoStylePost**（偏移照 Yugo／Blender 慣例：x 向右、y 向上，負值往下；長度是 1080p 像素。key 前綴 `yugo_style_post.` 在表中省略）

| 群組 | 開關 key（預設） | 卡片上的參數（預設） | 進階（預設） |
|---|---|---|---|
| YugoStylePost | `yugo_style_post`（關） | — | `.outer_alpha` 外圍效果寫入 alpha（關） |
| ① 分離陰影 | `.sep_shadow`（開） | 強度 0.8、偏移 Y −8.1 px、模糊 1 px | 偏移 X 1 px |
| ② 分離邊光 | `.sep_rim`（開） | 強度 0.9、偏移 Y −5 px、模糊 2 px | 偏移 X 2 px |
| ③ 環境遮蔽 | `.ao`（開） | 強度 0.75 | 半徑 0.25 m（`.ao_radius`，只用在螢幕空間 AO） |
| ④ 場景色融合 | `.scene_blend`（開） | 強度 0.5、模糊 300 px | — |
| ⑤ 陰影染色 | `.tint`（開） | 強度 0.1、顏色 (0.471, 0.528, 1.0) | — |
| ⑥ 邊緣光 | `.rim_light`（開） | 強度 0.5、顏色 白、模糊 10 px | 偏移 (0.7, −3) px |
| ⑦ 二次陰影 | `.drop_shadow`（開） | 強度 1.0、顏色 黑、模糊 5 px | 偏移 (1, −5) px |
| ⑧ 暗暈 | `.dark_halo`（開） | 強度 0.5、顏色 黑、範圍 50 px | 偏移 (0, −13) px |
| ⑨ 亮暈 | `.light_halo`（開） | 強度 0.2、顏色 白、範圍 100 px | 偏移 (0, −15) px |

總開關預設關，所以不開風格時畫面和以前一樣；各效果預設開（照 Yugo，開啟總開關就是 Yugo 的樣子）。固定不開放的常數（照研究文件 §3.1）：各曲線、③ 的飽和度 0.7、④ 的暗色 0.011、位移 ±200 px 與縮放 0.9／0.8、各 Ramp、⑥⑦⑧⑨ 的侵蝕／擴張量（1／2／25／1 px）。

### GPU 計時

- 只用 pass 邊界的 timestamp（`RenderPassDescriptor::timestamp_writes`，`Features::TIMESTAMP_QUERY`），DX12 與 Apple Silicon 的 Metal 都支援；不用 `write_timestamp`（Apple GPU 不支援）。
- 一個計時範圍可以跨多個 pass（bloom 的 6 次降採樣、yugo parts、yugo masks 的多個 pass 各算一項）：第一個 pass 寫開始、最後一個寫結束。
- 項目名稱：`yugo parts`、`yugo ao`（螢幕空間 AO）、`yugo base`、`yugo env`、`yugo masks`、`yugo final`、`bloom down`、`bloom up`、`composite`、`fxaa`（只列出有跑的）。
- 讀回走 3 個輪替的可映射緩衝，不會讓 CPU 等 GPU；結果約晚 1～2 幀出現在 `latest()`。三個緩衝都忙時該幀的數字直接捨棄。
- 裝置沒開 `TIMESTAMP_QUERY` 時，`latest()` 每項都是 `None`，`display()` 顯示 `n/a`（有測試）。

## 驗證

```powershell
cargo build --release
```

```powershell
cargo test
```

```powershell
cargo run --release --bin fx-verify
```

- `cargo build --release`、`cargo test`：無警告、全部通過（單元測試 14 個、畫質 GPU 測試 9 個、shader GPU 測試 15 個）。
- 畫質的 GPU 測試確認：不做色調映射時 0.5／0.2／3.0 → sRGB 188／124／255（誤差 ≤1）、alpha 保持；曝光 +1 EV 等於 ×2；三種曲線都單調遞增且不在 2.0 截白；中性曲線的中間調；bloom 會擴散亮點且關閉時完全不變；門檻以下的像素不發光；FXAA 會柔化階梯邊緣但不動平坦區；計時器的項目名稱與 n/a 行為。
- 風格和 Blender 的逐點比對見「和 Blender 的比對」。
- 風格的 GPU 測試（`tests/yugo.rs`）確認：沒有角色（遮罩全 0）時開風格和不開完全一樣；九個效果各自單獨開都會改變畫面；二次陰影落在角色下方、上方淡很多、角色本身和遠處不變；暗暈／亮暈影響得比二次陰影遠；邊緣光在輪廓上緣內側；分離陰影只出現在被前面部件蓋住的那一側、分離邊光只在前面部件；缺少深度或 AO 時對應效果跳過、`unavailable()` 回報正確；外圍效果寫入 alpha 的開關；1080p 與 4K 的陰影輪廓一致（長度有隨解析度縮放）；抖動最多改 1 階；計時項目名稱；沒有 AO 輸入但有深度與相機時，螢幕空間 AO 讓深度落差旁邊變暗、平坦處不變；角色不用 shader 時和不開完全相同；兩個角色（不同槽位碼）一個有二次陰影、一個沒有時，陰影只出現在有的那個下面（換過來也對），同一個 shader 不同強度時各自不同；所有角色設定相同、角色個別列出時，結果和只跑一次逐位元相同。
- 單元測試另外確認 YugoStylePost 的預設值與 preset 一致、精簡卡片每個效果最多 3 個數值、曲線表的端點、每個舊 key 都讀寫到和新 key 相同的值、舊式全域設定會變成每個角色的 YugoStylePost、角色各自的選擇與分組（位元遮罩）、內建 preset 互不相同、overrides 存讀與使用者 preset 還原、每個 shader 參數都屬於已註冊的 shader。
- GPU 測試共用一個裝置並輪流執行：在測試機上，多個測試執行緒同時各建 DX12 裝置會讓程序當掉（access violation），序列化後穩定。
- `fx-verify` 不開視窗，把 PNG 寫到 `target/verify/`：
  - `00_none` … `08_all_aces`：HDR 測試圖（灰階漸層、色條、1 像素細線、硬邊卡通圓盤、亮點格）在各畫質設定下的畫面（1920×1080），`*_lines_x4.png`、`*_points_x2.png` 是放大的局部；
  - `20_character_off`、`21_character_yugo`、`22_character_yugo_neutral_bloom`：合成的卡通角色（頭、頭髮、脖子、身體、手臂四個部件，附遮罩／ID、線性深度、AO），不開風格、Yugo 預設、Yugo＋中性＋bloom；`*_chin_x2.png` 是下巴到肩膀的放大；
  - `31_only_sep_shadow` … `39_only_light_halo`：每次只開一個效果；
  - `33_only_ao_ssao`、`23_character_yugo_ssao`：不給 AO 輸入、③ 改用螢幕空間 AO；
  - `timings.md`：計時結果。

### 實測（RTX 5080，DX12，驅動 32.0.16.1088，2026-11-23）

每組設定先跑 30 幀暖機，再取 200 幀的中位數；每幀單獨 submit 並等 GPU 完成，所以 GPU 可能沒有拉到最高時脈，數字偏保守。完整的分項見 `target/verify/timings.md`。

**畫質**（HDR 測試圖）

| 設定 | 1920×1080 | 3840×2160 |
|---|---|---|
| 合成（中性） | 0.012 ms | 0.035 ms |
| 合成（ACES） | 0.012 ms | 0.038 ms |
| 合成（AgX） | 0.016 ms | 0.052 ms |
| FXAA（合成＋FXAA） | 0.013 + 0.039 = 0.052 ms | 0.043 + 0.111 = 0.153 ms |
| Bloom 6 層（down＋up＋合成） | 0.027 + 0.018 + 0.010 = 0.054 ms | 0.064 + 0.043 + 0.035 = 0.142 ms |
| Bloom 8 層 | 0.062 ms | 0.149 ms |
| 全部（ACES＋Bloom 6＋FXAA） | **0.096 ms** | **0.270 ms** |

**shader 風格**（合成角色；每格是該 pass 的時間，最後一欄含 composite）

| 設定 | parts | ao | base | env | masks | final | 合計 1080p | 合計 4K |
|---|---|---|---|---|---|---|---|---|
| YugoStylePost 預設（①–⑨ 全開），1080p | 0.083 | — | 0.016 | 0.167 | 0.386 | 0.090 | **0.756 ms** | — |
| YugoStylePost 預設（①–⑨ 全開），4K | 0.506 | — | 0.065 | 0.282 | 0.402 | 0.352 | — | **1.657 ms** |
| 預設，③ 用螢幕空間 AO | 0.083 / 0.506 | 0.033 / 0.110 | 0.016 / 0.064 | 0.167 / 0.282 | 0.386 / 0.402 | 0.090 / 0.352 | 0.789 ms | 1.767 ms |
| 只有 ①② | 0.083 / 0.507 | — | 0.015 / 0.057 | — | — | 0.015 / 0.057 | 0.126 ms | 0.671 ms |
| 只有 ③（螢幕空間 AO） | — | 0.035 / 0.114 | 0.015 / 0.059 | — | — | 0.015 / 0.057 | 0.078 ms | 0.281 ms |
| 只有 ④ | — | — | 0.016 / 0.058 | 0.146 / 0.185 | — | 0.032 / 0.124 | 0.208 ms | 0.418 ms |
| 只有 ⑥⑦⑧⑨ | — | — | 0.017 / 0.058 | — | 0.408 / 0.517 | 0.064 / 0.252 | 0.502 ms | 0.877 ms |
| YugoStylePost 預設＋Bloom＋FXAA | | | | | | | **0.826 ms** | **1.857 ms** |

（「a / b」是 1080p / 4K。）

- 這是和 Blender 對齊之後的數字（見下一節）：為了逐點一致，①② 改成真正的高斯模糊（兩個全解析度 pass）、⑥⑦ 的遮罩鏈改在全解析度、⑦⑧ 加了方形擴張 pass、遮罩鏈改用 32 位元，所以比第一版（1080p 0.38 ms、4K 0.89 ms）貴。全開在 1080p 0.76 ms、4K 1.66 ms，再加 bloom 與 FXAA 為 0.83／1.86 ms，仍只佔 60 fps 預算（16.7 ms）的 5%／11%，和研究文件估計的 1.0–1.8 ms 相當。
- 遮罩鏈由 16 位元改成 32 位元後，1080p 的 final 多約 0.007 ms，masks 不變；4K 的 final 多約 0.03 ms。
- 螢幕空間 AO 在 1080p 約 0.03 ms、4K 約 0.11 ms，比研究文件估計的 GTAO（0.5–1.0 ms）便宜很多，代價是只有 12 個樣本、品質較粗。
- 目前最貴的是 masks（1080p 0.39 ms）與 4K 的 parts（0.51 ms）。還可以再省的地方：高斯用雙線性取樣減半取樣數、⑥⑦ 的小模糊改用 compute shader 的共享記憶體；這些不影響結果。
- ④ 的第一步原本在 4K 要 0.71 ms，改成每 texel 最多取 4×4 個點後降到約 0.2 ms。

### 看圖的觀察

- 畫質：bloom 在門檻 1.0 時只有亮點、亮邊、HDR 漸層的亮端發光；FXAA 讓 1 像素細線變淡、變灰，所以預設關、MSAA 4x 仍是主要的抗鋸齒；AgX 會把很暗的背景提亮成灰色並降低飽和度。
- YugoStylePost（`21_character_yugo` 對 `20_character_off`）：瀏海下緣、脖子底部接到身體、手臂下緣、側髮下緣都出現接觸陰影；手臂上緣、頭髮與身體的上緣有亮邊；角色中間調整體提亮、暗部帶一點角色自身的紫色；輪廓外下方有一圈二次陰影。⑧ 暗暈與 ⑨ 亮暈在 Yugo 的強度下很淡（ColorDarken 的因子作用兩次，亮暈強度只有 0.2），單獨開時在中灰背景上分別只改變幾階和 1 階，和研究文件「在測試圖上不明顯」的觀察一致。
- 和 Blender 的逐點比對見下一節。


## 和 Blender 的比對

用 Yugo 自己的合成節點樹當標準答案，把同一組輸入送進兩邊、逐像素比較。

### 做法

1. `fx-blender-compare export <資料夾>`：在 GPU 上畫合成卡通角色（1920×1080，Yugo 參數的原生解析度），把它的輸入（線性 HDR 顏色、角色遮罩、部件 ID 色、線性深度、AO）和 fx 每種設定的風格輸出（色調映射前的線性 HDR）寫成原始 f32 檔。
2. `tools/blender_yugo_compare.py`：在 Blender 背景模式開 Yugo 的 `preset.blend`（`--background --factory-startup`，只在記憶體裡改，**不存檔**，不動 Yugo 資料夾的任何檔案）。腳本把合成樹裡 Render Layers 的 Image／Depth／AO 與所有 Cryptomatte 節點的 Matte／Pick 輸出改接到載入上述輸入的 Image 節點（共 14 條連線），MainFX 的節點本身不動；每次只留一個效果，其他效果的 Mix 設 0（Yugo 關掉效果的方式），渲染後把合成結果存成 32 位元 EXR，再轉回原始 f32。
3. `fx-blender-compare compare <資料夾>`：逐像素比較，寫出報告與圖到 `target/verify/blender-compare/`：每種設定的 `*_fx.png`、`*_blender.png`、差異圖 `*_diff_x8.png`（8 位元階差放大 8 倍，黑 = 相同），以及 `report.md`。

```powershell
cargo run --release --bin fx-blender-compare -- export $env:TEMP\fx-blender
```

```powershell
& "C:\Program Files\Blender Foundation\Blender 5.1\blender.exe" --background --factory-startup "<path to preset.blend>" --python tools\blender_yugo_compare.py -- $env:TEMP\fx-blender
```

```powershell
cargo run --release --bin fx-blender-compare -- compare $env:TEMP\fx-blender
```

驗證流程本身：全部效果關閉（`off`）時兩邊逐位元相同，代表輸入在 Blender 裡沒有被色彩轉換或翻轉。

### 結果（Blender 5.1.2，GPU 合成器，2026-11-23，遮罩鏈改 32 位元後重跑）

誤差是 fx 和 Blender 線性輸出的差；「階」是編碼成 8 位元 sRGB 後的差（每像素取 RGB 最大）。「受影響區」是任一方的效果讓像素變化超過 1 階的區域；最後一欄是 Blender 的效果本身在受影響區平均改變了幾階，用來對照誤差的大小。③ 兩邊都用同一張合成 AO（Blender 的 AO 輸入改接這張圖），比的是 AO 的套用公式；螢幕空間 AO 和 EEVEE 的 AO 是不同的演算法，要用真的渲染才能比，這裡沒有比。

| 設定 | 平均誤差（線性） | 最大誤差（線性） | 最大（階） | 99% 分位（階） | 受影響像素 | 受影響區平均誤差（階） | 效果本身的平均強度（階） |
|---|---|---|---|---|---|---|---|
| 全關 | 0 | 0 | 0 | 0 | 0 | 0 | 0 |
| ① 分離陰影 | 0.00000 | 0.0013 | 1 | 0 | 6,000 | 0.01 | 43.4 |
| ② 分離邊光 | 0.00000 | 0.0021 | 1 | 0 | 8,545 | 0.13 | 26.2 |
| ③ 環境遮蔽 | 0.00000 | 0.0005 | 1 | 0 | 13,094 | 0.02 | 16.2 |
| ④ 場景色融合 | 0.00006 | 0.0020 | 1 | 1 | 336,249 | 0.14 | 13.8 |
| ⑤ 陰影染色 | 0.00002 | 0.0008 | 1 | 1 | 336,249 | 0.47 | 2.7 |
| ⑥ 邊緣光 | 0.00000 | 0.0006 | 1 | 0 | 12,025 | 0.13 | 8.6 |
| ⑦ 二次陰影 | 0.00000 | 0.0004 | 2 | 0 | 9,600 | 0.17 | 43.0 |
| ⑧ 暗暈 | 0.00002 | 0.0012 | 1 | 1 | 86,145 | 0.17 | 9.0 |
| ⑨ 亮暈 | 0.00001 | 0.0008 | 1 | 0 | 22,622 | 0.18 | 2.9 |
| 全開（YugoStylePost 預設） | 0.00008 | 0.0034 | 1 | 1 | 420,423 | 0.17 | 13.0 |

- 除了 ⑦，每個效果和全開的最大差都是 1 個 8 位元階（四捨五入的差）。⑦ 只剩 6 個像素差 2 階（原本 889 個像素差 2–3 階），都在角色與側髮、手臂之間的窄縫隙、線性值約 0.001 的近黑處（那裡 sRGB 的斜率最大，0.0003 的線性差就是 2 階）；受影響區平均誤差由 0.39 降到 0.17 階。全開沒有任何像素差 2 階以上。
- ⑤ 的「受影響區平均誤差」0.47 階看起來偏高，是因為效果本身只有 2.7 階，誤差全部是 0 或 1 階的四捨五入。
- 同一組輸入在 **Blender 5.2 LTS**（`preset.blend` 是 5.2 存的）和 Blender 5.1 的 **CPU 合成器**的輸出，和這版 fx 比的結果相同（⑦ 最大 2 階、全開最大 1 階；`report_b52.md`、`report_cpu.md`），所以這個比對不依賴 Blender 版本或合成裝置。

### 比對找到並修正的問題

第一次比對（照研究文件的公式與推估）的結果，以受影響區平均誤差／效果強度表示：④ 4.4／13.8 階、⑥ 3.3／4.4、⑦ 14.4／22.6、⑧ 3.4／7.2，① 與全開的最大差 48、70 階。原因與修正：

1. **模糊大小的換算**（④⑥⑦⑧⑨）：Blender 的「Fast Gaussian」大小 5 量出的邊緣剖面是 σ ≈ 1.67 px，也就是 σ = 大小/3，不是研究文件推估的 σ = 大小。改成 σ = 大小/3 後 ④⑥⑨ 幾乎完全一致。⑥⑦ 的 σ 因此只有 1.7–3.3 px，遮罩鏈改在全解析度做（原本在 1/2 解析度）。
2. **擴張的近似**（⑦⑧）：原本「只模糊、再用 Φ 公式位移邊緣」在角色與頭髮、手臂之間的窄縫隙裡擴張不夠（Blender 的方形擴張會把縫隙填滿）。改成真正的方形擴張 pass，公式只處理不足一個 texel 的部分。⑦ 從最大 72 階降到 3 階。
3. **部件交界的模糊**（①②）：原本用 5 點近似、深度取最近點。Blender 的「Gaussian」大小 1 仍會混到 ±1 px 的鄰居；在部件邊緣的最後一行，混進背景的深度（10⁴）會讓 Blender 判定「沒有被遮擋」而不畫陰影，fx 卻畫了（48 階的差）。改成和 Blender 相同的核心（半徑 = 大小、σ = 大小/3）、ID 與深度都先模糊再雙線性取樣，① 的最大差從 48 降到 1 階。也試過 σ = 大小/4、大小/2、1.6×大小/3，都比 大小/3 差。
4. **①的位移遮罩**：Yugo 的 ID 群組在畫面邊界用 Extend（不是 Clip），一併改成相同。
5. **遮罩鏈的精度**（⑦）：剩下的 3 階差，用 Python 照 Blender 節點逐步重算（32 位元浮點）可以和 Blender 完全一致，差異來自 fx 的遮罩鏈是 `Rgba16Float`：f 接近 1 時，16 位元的量化經過 C·(1−f²) 放大。遮罩鏈改成 `Rg32Float`、手動雙線性取樣後，⑦ 由 889 個像素差 2–3 階降到 6 個像素差 2 階。

### 比對沒有涵蓋的部分

- 測試輸入是合成的平塗角色，不是真的 VRM 渲染；Yugo 的效果只依賴這四種輸入，所以只要引擎輸出的遮罩／ID／深度和 Blender 的 Cryptomatte／Z pass 一樣，結果就會一樣。實際差異會來自輸入本身：Cryptomatte 的覆蓋率遮罩 vs 引擎的 MSAA 平均遮罩、EEVEE 的 AO vs fx 的螢幕空間 AO。
- 只比對了 1080p（Yugo 參數的原生解析度）。4K 的縮放用 GPU 測試檢查（1080p 與 4K 的陰影剖面一致）。
- 色調映射在比對範圍之外：兩邊都比較色調映射前的線性值；Yugo preset 用 Standard（= fx 的「無」）。

---

## 整合進 yugodo 要改的地方

1. **相依**：`yugodo/Cargo.toml` 加 `fx = { path = "../fx" }`（wgpu 版本相同，不會重複編譯）。
2. **場景改畫到 HDR**（`src/render.rs`）：
   - MSAA 色彩目標由 `COLOR_FORMAT`（`Rgba8UnormSrgb`）改成 `fx::HDR_FORMAT`；8 條 mesh pipeline 的 `ColorTargetState.format` 一起改。
   - 新增一張單樣本 `Rgba16Float` 的「HDR 解析」貼圖（`RENDER_ATTACHMENT | TEXTURE_BINDING`），當 scene pass 的 `resolve_target`。
   - 現有的 `resolve`（`Rgba8UnormSrgb`）保留，改當 `PostFx` 的輸出；`blit_group`、`copy_texture_to_buffer` 讀回都不用改。`PostFx::new(&device, COLOR_FORMAT)`。
   - 背景清除色維持線性值（現在就是）；`Rgba16Float` 也是線性，不用改。
   - 記憶體：MSAA 色彩由每樣本 4 bytes 變 8 bytes，4K 約多 133 MB，另加 HDR 解析 66 MB 與 bloom 鏈約 20 MB。
3. **風格需要的額外輸出**（只有開 shader 風格時才需要，可以延後）：
   - **遮罩／部件 ID**：scene pass 加第二個顏色目標（MRT）`Rgba8Unorm`，4× MSAA，解析到單樣本。`shader.wgsl` 的 `fs_main` 多輸出一個 `@location(1)`：角色的材質寫「部件 ID 色」與 alpha 1，其他寫 0。部件 ID 色可以由材質索引雜湊成顏色，放進 `DrawUniform`。8 條 mesh pipeline 的 `targets` 都要加這個目標；半透明材質的 blend 只套在第 0 個目標，第 1 個目標在 alpha > 0.5 時才寫（或用獨立的 write mask）。
   - **線性深度**：現在深度是 `StoreOp::Discard`。改成 `Store`、加 `TEXTURE_BINDING`，再加一個小 pass 讀 `texture_depth_multisampled_2d` 取樣本 0，用相機的 near/far 轉成線性視距寫進 `R32Float`；背景（深度 1.0）寫 1e4。
   - **AO**：引擎沒有 AO pass 也可以：`ao: None`，並在視角或視窗比例改變時呼叫 `fx.set_camera(Some(fx::styles::Camera::from_fov_y(fov_y, 寬 / 高)))`，③ 會用螢幕空間 AO。此時深度必須是視空間距離（公尺）。沒設相機時 ③ 跳過，`fx.missing_inputs()` 會回報 `yugo_style_post.ao`。
4. **接上後製**：`encode_scene` 的 scene pass 結束後、同一個 encoder 內呼叫 `fx.encode(...)`。`Slot::Offscreen` 與 `Slot::Window` 各用一個 `PostFx`（中間緩衝依尺寸快取，各自尺寸不同）。
5. **設定**：`Gpu` 保存一份 `fx::Settings`；卡片面板走 `fx::settings::PARAMS`，依 `card` 欄位分到「畫質」與「shader 風格」兩張卡片，`advanced` 的參數放進「進階」。數值用 `settings.set(key, value)`、顏色用 `set_color`。若要求「預設畫面和現在完全一樣」，把 `tonemap` 預設改成「無」（中性曲線會讓中間調暗約 7/255）。
6. **角色 shader 卡片**（shader 改成每個角色各選一個之後，yugodo 要改的地方）：
   - **放在角色裡**：「shader 風格」卡片從共用區移到每個角色那一行（`character/N` 底下），每個角色一張。
   - **下拉選單**：選項是「無」加上 `fx::settings::SHADERS` 每個的 `name`（原樣顯示，不翻譯；`summary` 當提示）。選了就 `settings.character_mut(N).choose(Some(id))`，選「無」就 `choose(None)`。
   - **preset 下拉**：內建的 `descriptor.presets`（`name` 顯示），加上工作資料夾裡這個 shader 的使用者 preset；選了用 `apply_preset(id)` 或 `apply_user_preset(&p)`。旁邊放「另存 preset」：輸入名稱後 `save_preset(名稱)`，存進工作資料夾（例如 `shader_presets: [{ shader, name, values }]`），同名就覆蓋。數值和 preset 不同時，preset 名稱後面可以加「（已修改）」：`!overrides().is_empty()`。
   - **參數**：照選的 shader 的 `descriptor.params` 畫（依 `group` 分列、`advanced` 進「進階」），讀寫用 `settings.character(N).get(key)`、`character_mut(N).set(key, v)`，顏色用 `get_color` / `set_color`。每次修改照現在的方式進 undo（節點 id 改成 `character/N/shader`）。
   - **存檔**：每個角色存 `shader`（id 或 null）、`preset`、`overrides`（`overrides()` 的 key 與值）；讀檔用 `CharacterShader::restore(shader, preset, &overrides, &使用者 presets)`。工作資料夾還是舊格式（扁平的 `fx` key、只有一個全域開關）時，照舊把 key 交給 `settings.set` / `set_color`（`fx::settings::param` 認得的才收），fx 會把它變成 `default_character`，也就是每個角色都用 YugoStylePost＋原本的參數；之後存檔就寫成每個角色一份。
   - **槽位**：`fx::Settings::characters` 的索引就是角色行的索引。render.rs 寫部件 ID 時，B 通道要改成角色的槽位碼 `fx::shaders::slot_code(行號)`（R、G 照舊用材質的雜湊色）。槽位要在每幀畫的時候給（例如每個 `GpuModel` 一個小 uniform，或放進 `DrawUniform`），因為角色行可以重新排序。還沒改之前，所有角色用同一個 shader 與數值時完全正常（不讀槽位）；設定不同時會分不出角色。
   - **整張畫面的「回到預設」**：`fx::Settings::shader_preset(id)` 給「每個角色都用這個 shader 的第一個 preset＋搭配的畫面設定（色調映射、抖動）」；角色自己的「回到預設」用 `apply_preset(第一個 preset)`。
   - **寫死的 `"yugo"`**：`ui.rs` 讀總開關 `post.get("yugo")` 的地方改成看各角色的 `character(N).shader()`；英文翻譯以 `yugo_style_post.` 前綴比對參數照舊可用，群組名稱直接用 `ShaderDescriptor::name`。
   - **反灰**：`fx.missing_inputs(&settings, &inputs)` 會列出所有角色用到的 shader 跑不了的參數。
7. **計時**：
   - `request_device` 現在用 `Default::default()`，要改成 `required_features: adapter.features() & wgpu::Features::TIMESTAMP_QUERY`。
   - 視窗用一個 `GpuTimer`（容量 16 夠用；YugoStylePost 全開含螢幕空間 AO 是 7 項）。scene pass 與 present（blit）pass 也可以計時：`let s = timer.begin("scene");` 然後在 `RenderPassDescriptor` 填 `timestamp_writes: timer.writes(s, true, true)`。
   - 每幀 submit 前 `timer.resolve(&mut encoder)`、之後 `timer.after_submit()`；視窗迴圈每幀 `device.poll(wgpu::PollType::Poll)` 後 `timer.collect()`，把 `timer.latest()` 交給效能 overlay。
   - HTTP 執行緒的離屏渲染不要共用視窗的計時器，以免兩邊的數字混在一起。
8. **透明背景**：composite 保留場景 alpha，但 bloom 與 ⑧⑨ 不寫 alpha（⑦⑧ 可用 `yugo_style_post.outer_alpha` 寫入）。若之後要輸出帶 alpha 的畫面給 OBS 去背，bloom 的光暈也要在 composite 加進 alpha。
9. **不受影響的部分**：MSAA 4x 與 MASK 材質的 alpha-to-coverage 照舊（FXAA 是疊加在後面的選項）。

## 檔案

| 檔案 | 內容 |
|---|---|
| `src/settings.rs` | `Settings`（含每個角色的 shader、`shader_groups`）、`Tonemap`、`Upscaler`、`PARAMS` 參數表、shader 註冊（`register_shaders!`、`SHADERS`）、舊 key 對照（`LEGACY_KEYS`、`migrate_key`）與舊式全域設定 |
| `src/shaders.rs` | shader 的介面：`ShaderDescriptor`、`ShaderPreset`、`ShaderPass`、`ShaderFrame`、`ShaderState`、`CharacterShader`、`UserPreset`、`slot_code`、`Camera`（`fx::styles` 是它的舊名） |
| `src/post.rs` | `PostFx`、`Inputs`、pass 排程、每組角色的 shader 與挑角色的遮罩（`encode_shaders`） |
| `src/shaders/select.wgsl` | 從部件 ID／遮罩圖挑出一組角色 |
| `src/yugo_style_post.rs` | YugoStylePost：參數、描述、型別化設定 `YugoStylePost`、GPU 端 `YugoStylePostPass` |
| `src/yugo_luts.rs` | Yugo 的 6 條曲線（產生檔，勿手改） |
| `tools/gen_yugo_luts.py` | 從 `research/yugo-compositor-luts.json` 產生 `yugo_luts.rs` |
| `src/timer.rs` | `GpuTimer`、`PassTiming` |
| `src/pattern.rs`、`src/shaders/pattern.wgsl`、`character.wgsl` | 合成 HDR 測試圖、合成卡通角色（四個輸出） |
| `src/util.rs` | 無視窗的裝置建立、讀回、PNG 輸出（工具與測試用） |
| `src/shaders/common.wgsl` | 全螢幕三角形、sRGB 轉換 |
| `src/shaders/bloom.wgsl`、`composite.wgsl`、`fxaa.wgsl` | 畫質效果 |
| `src/shaders/yugo_*.wgsl` | 風格：共用參數與擴張近似（common）、曲線（curves）、部件交界（parts）、螢幕空間 AO（ssao）、①②③（base）、低解析度鏈（blur）、④–⑨（final） |
| `src/bin/fx-verify.rs` | 離屏驗證與計時工具 |
| `src/bin/fx-blender-compare.rs`、`tools/blender_yugo_compare.py` | 和 Blender 合成器的逐點比對（匯出輸入、Blender 端腳本、比較） |
| `tests/gpu.rs`、`tests/yugo.rs` | GPU 測試（畫質、風格） |

## 參考

- Jorge Jimenez，[Next Generation Post Processing in Call of Duty: Advanced Warfare](https://www.iryoku.com/next-generation-post-processing-in-call-of-duty-advanced-warfare)（bloom、交錯梯度雜訊）
- Khronos，[PBR Neutral](https://github.com/KhronosGroup/ToneMapping/tree/main/PBR_Neutral)
- Stephen Hill 的 ACES 擬合（[BakingLab](https://github.com/TheRealMJP/BakingLab/blob/master/BakingLab/ACES.hlsl)）
- Benjamin Wrensch 的 AgX 多項式近似（[Minimal AgX Implementation](https://iolite-engine.com/blog_posts/minimal_agx_implementation)）
- Timothy Lottes，FXAA 3.11；本實作的結構參考 [Simon Rodriguez 的 FXAA 解說](http://blog.simonrodriguez.fr/articles/2016/07/implementing_fxaa.html)
- Morgan McGuire 等，The Alchemy Screen-Space Ambient Obscurance Algorithm（HPG 2011）
- Sergei Winitzki 的 erf 近似（[A handy approximation for the error function and its inverse](https://www.academia.edu/9730974/A_handy_approximation_for_the_error_function_and_its_inverse)）
- wgpu [`Features`](https://docs.rs/wgpu-types/latest/wgpu_types/struct.Features.html) 與 [timestamp 範例](https://wgpu.rs/doc/wgpu_examples/timestamp_queries/index.html)
- Yugo 合成的節點與數值：[`../research/yugo-compositor.md`](../research/yugo-compositor.md)
