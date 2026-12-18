# yugodo：VRM 模型檢視器

用 Rust 寫的 VRM 虛擬角色檢視器。它讀取 `.vrm` 檔，在顯示卡上繪製；可以開一個即時的視窗，也可以不開視窗、只輸出 PNG。VRM 0.x 和 VRM 1.0 都支援。

這是自製角色引擎的第一步：GLB / glTF 容器、VRM 擴充資料、骨架蒙皮和 MToon 著色都是自己寫的，沒有用現成的 glTF 或 VRM 套件。行為參考 [VRM 規格](https://github.com/vrm-c/vrm-specification) 和 pixiv 的 [three-vrm](https://github.com/pixiv/three-vrm)（MIT 授權），照著它們做的地方在程式註解裡有標明。

提供四種用法：

- `window`：開一個視窗即時顯示角色，用滑鼠旋轉、縮放、移動畫面；同時提供下面 `serve` 的網頁和一組控制視窗的指令。
- `info`：把模型的中繼資料和各種數量印成 JSON（不需要顯示卡）。
- `render`：繪製一張圖存成 PNG。
- `serve`：不開視窗，只在這台電腦上開一個網頁，可以挑模型、拖曳旋轉。

## 建置

需要 Windows 10 / 11、Rust stable（MSVC 工具鏈）和支援 Vulkan 或 DirectX 12 的顯示卡。

```powershell
cd prototype\yugodo
cargo build --release
cargo test
```

終端機找不到 `cargo` 的話，改用完整路徑：

```powershell
& "$env:USERPROFILE\.cargo\bin\cargo.exe" build --release
```

這個資料夾是獨立的 crate，有自己的 `Cargo.toml`、`Cargo.lock` 和 `target\`，和上一層的 `prototype` 專案互不影響。

## 文件地圖

這份只留建置和總覽，其他依主題分在 `docs/`。要找某一節（例如「場景」「效能基準」「是哪個 AI 在改」），看下表它在哪一份：

- [`docs/running.md`](docs/running.md)：開視窗｜介面｜工作資料夾｜角色動起來（含腳貼地：地面與腳部 IK）｜即時追蹤（身體 webcam／VMC、臉部 VMC／iPhone／OpenSeeFace）｜場景
- [`docs/rendering.md`](docs/rendering.md)：陰影（主光）｜城市的太陽：陰影、天空、霧與光束｜光追陰影｜烘焙光照｜光追與烘焙的時間｜角色 shader：PBR 寫實｜角色 shader：MToon 吃場景光｜後製（畫質與 shader 風格）｜環境光遮蔽與全域光照｜延遲渲染器（Deferred：G-buffer、動態向量、TAA 升頻、光追降噪）｜除錯畫面（白模、燈光亮度、反射、各通道）
- [`docs/window.md`](docs/window.md)：固定鏡頭與視角書籤｜存檔與關閉｜釘選與透明模式｜面板的樣子｜選角色：清單、從檔案加入、物件清單｜卡片與節點｜換成自己的角色｜看模型資料｜繪製一張圖｜量速度｜效能基準（每次改渲染，前後比較）｜開網頁
- [`docs/api.md`](docs/api.md)：控制視窗｜是哪個 AI 在改｜安全

## 朝向

VRM 0.x 的模型在檔案裡面朝 -Z，VRM 1.0 面朝 +Z。載入時會把 0.x 的模型繞 Y 軸轉 180 度（做法和 three-vrm 的 `VRMUtils.rotateVRM0` 一樣），之後所有模型都面朝 +Z。預設鏡頭放在 +Z 那一側往回看，所以兩種版本在 `--yaw 0` 時都是正面對著鏡頭。

這個旋轉加在場景根節點上，關節矩陣和外框都是轉完之後才算的。`info` 的 `orientation` 欄位會寫出原本的朝向和套用的角度。

## 視窗的做法

- **同一套畫法。** 不管是輸出圖片還是畫到視窗，場景都先畫進同一種多重取樣的 HDR 畫布（倍數由畫質卡片決定），再由 `fx` 做成 8 位元畫面（見「後製」）；輸出圖片時把結果讀回記憶體，畫視窗時多一道把結果貼到 3D 區域的步驟，再把介面畫在上面。3D 區域一個像素對一個像素時直接讀畫布的像素，不做內插。實測螢幕上的 3D 區域和 `/api/window/frame.png` 逐點相同，只有偶爾幾個像素差 1 階（`tools\check-window.ps1`，見「視窗還沒做的」）。
- **介面用 egui 0.37。** 頂列、左選單、卡片面板和效能顯示都是 egui（`egui-wgpu` 畫、`egui-winit` 接輸入），和 3D 畫在同一張畫面的最後一道。每張畫面只跑一次介面程式：egui 預設偶爾會為同一個輸入跑兩次，按鈕就會作用兩次（實際遇到過「右側面板鈕按一次開、再按沒反應」）。
- **3D 區域只畫該畫的大小。** 畫布大小跟著 3D 區域，面板收起或拉寬時鏡頭的長寬比跟著變。
- **8× 抗鋸齒要另外開。** 顯示卡回報支援 8×，但 wgpu 要在開裝置時要求 `TEXTURE_ADAPTER_SPECIFIC_FORMAT_FEATURES` 才能用 1× 和 4× 以外的倍數；沒有這個功能的裝置只列出 1× 和 4×。
- **一張顯示卡，兩條執行緒。** 視窗的迴圈在主執行緒，HTTP 在另一條；兩邊共用同一個顯示卡裝置，用一把鎖輪流，只在畫一張圖的時候持有。等螢幕的那段時間不持有鎖。
- **AI 透過訊息控制。** HTTP 那一邊把指令放進佇列並叫醒視窗迴圈，視窗在下一張畫面開始時處理。模型由 HTTP 那一邊先載入、上傳好，視窗只需要換上去。
- **視窗看不到時不畫。** 縮到最小或大小為零時停止繪製，實測這段時間不占 CPU；指令仍然會處理。
- **第一張畫好才顯示視窗**，不會先閃一下空白。
- **Windows 上預設用 DirectX 12。** 在開發電腦（RTX 5080、螢幕 59.996 Hz）量到：開著垂直同步時，DirectX 12 每張 16.67 毫秒，剛好一次螢幕更新一張；wgpu 自己會先選的 Vulkan 每張 17.23 毫秒（每秒 58 張），大約每秒重複兩張畫面。設了環境變數 `WGPU_BACKEND` 就照它的。
- **幾乎沒有為單一作業系統寫的程式。** 視窗和滑鼠鍵盤用 winit，繪圖用 wgpu，介面用 egui，資料夾視窗用 rfd，都支援 Windows 和 macOS；視窗迴圈放在主執行緒也是 macOS 的要求。只為 Windows 寫的兩處：視窗陰影的開關，和讀程式記憶體（`src/perf.rs`，其他系統回報 n/a）。macOS 上還沒有實際編譯和執行過。

## 已經做到的

**載入**
- GLB 容器和需要的 glTF 2.0 欄位：節點階層、網格、存取器（含步距、稀疏存取器、正規化整數）、蒙皮、材質、貼圖、取樣器。
- 版本判斷：有 `extensions.VRMC_vrm` 是 1.0，有 `extensions.VRM` 是 0.x。
- 兩種版本的中繼資料、授權欄位、人形骨骼、表情（0.x 的 BlendShapeGroup）、彈簧骨和各種數量。
- 多個圖元共用同一組頂點資料時只建立一份（UniVRM 匯出的檔案都是這樣），會發出相同繪製指令的圖元會合併。範例的 VRoid 模型 124 個圖元合併成 14 次繪製。

**繪製**
- 節點階層和蒙皮：關節矩陣是「關節的世界矩陣 × 反向綁定矩陣」，在頂點著色器裡混合。沒有蒙皮的網格跟著自己的節點。視窗裡每張畫面由 rig 重算後上傳；輸出圖片和網頁用的是載入時的靜止姿勢。
- Morph target：每個頂點串流的差值存在 GPU 上，每張最多 32 個啟用中的 target，在頂點著色器裡先加上再蒙皮。
- 基底顏色貼圖和顏色係數；貼圖和輸出都是 sRGB，著色和混合在線性空間裡算。
- 透明模式：不透明和鏤空（MASK）先畫並寫入深度，半透明（BLEND）之後依繪製佇列、再由遠到近畫。鏤空的邊緣用 alpha-to-coverage 配合多重取樣抗鋸齒。
- 材質標示雙面時不剔除背面，背面用翻轉的法線打光。
- 深度緩衝、4 倍多重取樣（MSAA）。
- 簡化的 MToon：依照 N·L 在「受光色」和「陰影色」之間切換。陰影色、陰影貼圖、`shadingShift`、`shadingToony` 取自 VRM 資料（1.0 讀 `VRMC_materials_mtoon`；0.x 讀 `materialProperties`，換算方式照 three-vrm 的 `VRMMaterialsV0CompatPlugin`）。沒有 MToon 資料的材質用中性的預設陰影；`KHR_materials_unlit` 的材質不打光。
- `KHR_texture_transform`（位移、縮放、旋轉），以及 0.x `_MainTex` 的位移和縮放。
- 所有貼圖都產生 mipmap（在顯示卡上做，鏤空和半透明的貼圖用 alpha 加權，避免透明區域的顏色滲到邊緣）。
- 自動取景：`body` 依外框拍全身，`face` 從人形的頭部骨骼和眼睛骨骼找出臉的位置。
- 視角：繞著角色旋轉、拉近拉遠、移動注視點；視窗、網頁和指令用的是同一組數值。
- 光的方向：一盞平行光，用兩個角度設定，執行中可以改（滑鼠、指令、命令列參數）。預設的方向和加入這個功能之前完全相同，實測視窗畫面逐點一致。

## 視窗還沒做的

- 透明模式只在 Windows（DX12 + DirectComposition）驗證過；進入透明模式那一刻（一般視窗縮成角色大小）會不會閃一張，只能靠肉眼確認。Mac 上能編譯，透明背景與點穿沒有做（點穿判斷在 Mac 上一律接收滑鼠）。
- 透明模式下視窗大小每張畫面跟著角色調整，系統改視窗大小要一兩張畫面，動作很大時邊緣可能晚一點跟上（有邊距）。
- 透明模式的設定面板高度跟著角色的高度，角色縮得很小時面板要捲動。

- 沒有在 macOS 上編譯和執行過（包括 rfd 的資料夾視窗、Command 鍵、沒有陰影的視窗在 macOS 上的樣子）。
- 介面的操作是用控制介面的測試輸入驗證的，系統的資料夾視窗只驗證到「會開」，沒有用程式開過、選過；真的用滑鼠操作的手感、觸控板捲動還沒有人回報。
- 實際移動視窗、拉大小要靠系統，測試只驗證到「判斷出要拖」；手動拖過一次是可以的，但改成注入測試之後沒有再實拖。
- 關掉垂直同步後，這台電腦上仍然是每秒 60 張左右，兩種後端都一樣，原因還沒查清楚（可能是顯示卡驅動程式或桌面合成的限制）。所以目前沒有「不限速能跑多快」的數字。
- GPU 時間是各個 pass（scene、後製、present）計時的和，不含合成器和螢幕；在 RTX 5080 上一個角色不開效果約 0.08 毫秒，三個角色約 0.17 毫秒。
- 視窗大小、位置不會記住（工作資料夾和語言會）。
- 改快捷鍵、換主題、選顯示卡後端：只有灰色項目。
- 圖示只有 1x 和 2x 兩張圖集：螢幕縮放 150%、175% 時是從 2x 縮小，線條略柔（需要時可以多產生一張 1.5x 圖集）。1x 圖集用 `YUGODO_UI_SCALE=1` 模擬 100% 縮放看過：線條一個像素寬、對齊像素格，清楚（真的 100% 螢幕還沒看過）。
- 動態模糊、升頻（`fx` 只有介面）：灰色。即時追蹤還沒做的見「即時追蹤」最後。場景的限制見「場景」。Yugo ③ 環境遮蔽用 `fx` 的螢幕空間 AO（yugodo 把鏡頭視角交給 `PostFx::set_camera`、距離圖當深度；`fx` README 建議的是 R32Float，這裡的距離圖是 R16Float，精度較低），外觀還沒有和 Blender 比對。
- AI 卡片目前只是資料：卡片和值存得起來、改得了、可以復原，但還沒有接到任何畫面效果。
- 多個角色只排成一列；每個角色各自擺位置、轉方向還沒有（之後屬於場景卡片）。角色之間沒有碰撞。
- 第 2 行以後的角色每個都另外載入一份（同一個模型放兩行就佔兩份記憶體）。
- 工作流編輯器還沒有：卡片只改既有節點的參數；新增或刪除節點、連線要改 `workspace.json`。
- 等待新按鍵時，按下的那個鍵不會傳給視窗的其他快捷鍵。視窗本身的快捷鍵（F3、Ctrl+Z…）不能改，表情快捷鍵設成同一個鍵時兩邊都會作用。
- 取景的高度至少用靜止時的全高：蹲下或躺下時畫面不會拉近。
- 接上 `fx` 之後，同一張畫面重畫時偶爾有 1～5 個像素差 1 階，原因還沒完全找到，`tools\check-window.ps1` 因此容許最多 16 個像素差 1 階，再多或差更多就算失敗。調查紀錄（RTX 5080、DX12、驅動 32.0.16.1088，同一個構圖連續要 16 張 `/api/render.png`，動作定住）：
  - 開著視窗、4× MSAA：16 張裡有 6 種結果。只差 1 階、在頭髮和臉的少數像素。
  - 同一個程式改成 1 個樣本：16 張完全相同。
  - 關掉 alpha-to-coverage：16 張裡 14 種；不寫部件 ID 和距離兩張圖：16 張都不同。所以不是這兩個原因（反而更亂）。
  - 關掉 GPU 計時（`YUGODO_GPU_TIMER=0`）：視窗連續幾張仍會差。
  - 不開視窗（`serve`）、4× MSAA：16 張完全相同。
  - 接 `fx` 之前的版本（8 位元多重取樣、單一輸出）：開著視窗也完全相同。
  - 結論：同樣的指令和資料，只有在視窗同時在畫的時候，多重取樣的 `Rgba16Float` 結果才會在少數像素差 1 階；看起來和 GPU 上兩個工作重疊時多重取樣 HDR 目標的處理（壓縮或解析）有關，不是 bloom／FXAA 讀到舊資料（測試時都沒開），也不是抖動（沒開，`fx` 也沒有隨時間變的種子）。下一步可以試：HDR 目標改用 `Rg11b10Ufloat`、或多重取樣時自己寫解析 pass，看是否變成完全一致。
- 手放下時會稍微插進裙子（姿勢本身沒有身體碰撞；飄動的碰撞體只管頭髮和衣服）。
- 每個節點各自的時間（`flow` 的每節點計時，預設關閉）還沒有接到效能顯示。
- 表情只套 morph target；材質顏色、貼圖位移的表情綁定、視線（lookAt）還沒做。
- 後製與 Yugo 風格（`../fx`）這一輪沒有接。
- 背景只能換顏色，還不能透明。
- 復原紀錄只在記憶體裡，關掉程式就沒了；最多 200 步。
- 沒有視窗陰影（見環境變數 `YUGODO_SHADOW`）。
- 光只有方向可以調，顏色和強度固定；只有一盞，沒有環境光。
- 沒有投影：頭髮、手臂不會在臉上或身上留下影子，地上也沒有影子。現在改變光的方向，只會移動每個面上亮色和暗色的分界。
- 換模型時，上傳貼圖的那段時間鎖住顯示卡，視窗會停一下（大型模型量到最多 0.18 秒）。可以改成先在背景解碼貼圖，只在送進顯示卡時才鎖住。用方向鍵換時，整段載入都在視窗的執行緒上做，停頓會再長一些（沒有量）。

## 還沒做的（和 three-vrm 相比）

形變目標（morph target）、表情、彈簧骨與碰撞體、人形骨骼的姿勢和 VRMA 動作已經接上（見「角色動起來」）。還沒有的：

- 視線控制（LookAt）、第一人稱設定
- 節點約束（`VRMC_node_constraint`）
- 表情的材質顏色與貼圖位移綁定
- 非人形節點的動畫（例如 glTF 動畫裡的道具節點）

MToon 還缺的部分：

- 描邊（outline）。VRoid 模型的皮膚和衣服原本有細描邊，這裡沒有。
- 邊緣光（rim）和 matcap。VRoid 模型的皮膚、頭髮原本有 matcap 高光。
- 自發光（emission）
- UV 動畫
- `shadingShiftTexture`
- 全域照明的部分（`giEqualizationFactor`）。角色只受主光（方向可以調），沒有環境光；場景有天空的環境光。
- 法線貼圖

其他：

- 頂點顏色（`COLOR_0`）會被忽略。
- 只用第一組貼圖座標（`TEXCOORD_0`）。
- 雙面的半透明材質只畫一次；three.js 會先畫背面再畫正面。
- 縮放為負值（鏡像）的節點不會反轉三角形的正反面。
- 取樣器和檔案寫的不完全一樣：線性過濾的貼圖一律加上 mipmap 和各向異性過濾，因為 UniVRM 匯出的取樣器不寫 mipmap，照字面做的話全身畫面會閃爍。
- 只讀 GLB 內嵌的資料。外部檔案、data URI 的緩衝區或圖片不會載入。
- 貼圖只支援 PNG 和 JPEG；KTX2 / Basis、Draco、meshopt 壓縮都不支援。
- 0.x 的 MToon 只處理 `VRM/MToon`、`VRM/Unlit*` 和 `VRM_USE_GLTFSHADER`，其他著色器名稱會退回 glTF 材質並留下警告。

## 授權聲明

介面圖示來自 Lucide 1.77.0（<https://lucide.dev>）：

- Lucide 自己的圖示：ISC License，Copyright (c) 2026 Lucide Icons and Contributors。
- 其中 8 個衍生自 Feather（`chevron-down`、`chevron-right`、`minus`、`plus`、`square`、`x`、`face-slightly-smiling`、`trash`）：MIT License，Copyright (c) 2013-present Cole Bemis。

兩種授權都要求散布時附上著作權聲明與許可聲明。全文在 `assets/icons/lucide/LICENSE`，也編進了執行檔，在「設定 → 關於／授權」可以看到。

## 不可信任的檔案

模型檔被當作不可信任的輸入：

- 所有偏移、長度和索引都先檢查範圍，格式錯誤會回傳錯誤訊息，不會讓程式當掉。
- UniVRM 舊版會寫出的 `-1` 索引和 `null` 陣列可以容忍。
- 節點階層有循環或一個節點有多個父節點時，會打斷並留下警告。
- 頂點數、三角形數、繪製次數、貼圖記憶體都有上限，避免很小的檔案撐爆記憶體。
- 圖片在解碼前先讀標頭檢查尺寸。
- 不會開啟檔案裡指定的任何外部路徑。

`cargo test` 裡有對應的測試：把真實檔案截斷、隨機改位元組，以及「JSON 語法正確、但把裡面的數字換成惡意數值」的測試（三個範例檔共 600 種變化，另外拿 120 種變化實際送進顯示卡繪製）。要跑更多輪可以設 `YUGODO_FUZZ`：

```powershell
$env:YUGODO_FUZZ = "10"; cargo test hostile
```

## 測試

```powershell
cargo test
```

- 單元測試：容器解析、存取器讀取、VRM 版本判斷和中繼資料、材質換算、蒙皮矩陣、朝向、鏡頭取景、模型名稱和 `Host` 檢查。
- 視角與控制：移動畫面時游標下的點留在游標下（誤差小於半個像素）、旋轉方向、縮放與移動的上下限、控制指令的解析、哪些路徑要 `POST`、沒有視窗或視窗關閉時的回應。這些都不需要開視窗就能測。
- 即時追蹤：`tracking::tests`（預覽縮圖的比例與平均、預覽只在被要求的 0.5 秒內做、疊加、淡入淡出、單骨淡入、只上半身、鏡像、臉部只動頭與表情、ARKit → VRM、轉換來回、角色槽）、`tracking_ui::tests`（手機 IP 檢查、預設的 CC0 範例路徑）、`tests/tracking.rs`（背景執行緒實際跑影片檔與錄製檔，檢查每秒畫面、可信度、資料進到角色的槽、沒人要時不做預覽、要了之後每秒 5～17 張 320 px 寬且有骨架點、校準、停止後預覽清掉；**不開攝影機、不開網路埠**；沒有 ONNX Runtime 時略過）。
- 介面：整個介面不開視窗也能跑一次（`ui::tests`，兩種語言），檢查 3D 區域的位置、預設配色全是灰階、字串表每種語言都填滿。設定、復原紀錄、節點參數、工作資料夾讀寫、測試輸入的展開都有單元測試。
- 視窗本身不在 `cargo test` 裡，要實際開著才能檢查。**測試不碰作業系統的滑鼠、鍵盤和焦點**：所有輸入都送到 `POST /api/window/input`，視窗把它們餵進和真的滑鼠鍵盤同一套處理（3D 操作、面板、頂列拖曳的判斷都走這裡），所以有人正在用電腦時也能跑。移動視窗、拉大小、開資料夾視窗這類要靠系統的動作，測試輸入只會在狀態裡記下「會做什麼」（`ui.window_drag`：`move`、`resize-south-east`、`dialog-open`…），不會真的去做。

  ```json
  [{"type": "click", "x": 1300, "y": 148},
   {"type": "drag", "from": [577, 525], "to": [927, 700], "steps": 7, "button": "left"},
   {"type": "modifiers", "ctrl": true}, {"type": "drag", "from": [577, 525], "to": [677, 525]}, {"type": "modifiers"},
   {"type": "move", "x": 577, "y": 525}, {"type": "frame"}, {"type": "wheel", "notches": 2},
   {"type": "double_click", "x": 400, "y": 30},
   {"type": "key", "key": "z", "ctrl": true}, {"type": "key", "key": "F3"},
   {"type": "key_down", "key": "F4"}, {"type": "frame"}, {"type": "key_up", "key": "F4"}, {"type": "blur"}]
  ```

  `key` 是按一下（按下再放開）；要測「按住」的快捷鍵用 `key_down`、`key_up`，`blur` 是視窗失去焦點。按鍵名稱可以用短名（`z`、`1`、`F3`、`Escape`、`ArrowLeft`、`Home`…）或 W3C `code`（`KeyQ`、`Digit5`、`F5`、`Space`、`Numpad1`）。

  座標是視窗裡的實體像素（和 `viewport` 同一套）。`click`、`double_click`、`drag` 會拆成一張畫面一步，介面看到的節奏和人操作一樣；`frame` 是等一張畫面。狀態裡的 `ui.input_pending` 降到 0 就是做完了。

  `tools\check-window.ps1`（只適用 Windows）用這個路徑檢查：旋轉、移動、縮放、連按兩下重設的數值，面板上的操作不會傳到 3D，F3、Ctrl+J、頂列拖曳、Ctrl+Z／Ctrl+Y，最後把視窗的 3D 區域（用 PrintWindow 讀像素，不動游標）和 `/api/window/frame.png` 逐點比對。改到視窗、介面或繪圖後跑一次；測試用的那份最好不搶焦點，或用另一個埠：

  ```powershell
  $env:YUGODO_PORT = "4192"; .\target\release\yugodo.exe window --focus off --width 960 --height 600
  powershell -ExecutionPolicy Bypass -File tools\check-window.ps1 -BaseUrl http://127.0.0.1:4192
  ```

  改到透明模式、交換鏈或最後複製到視窗的那一步時，另外跑 `tools\check-transparent.ps1 -BaseUrl http://127.0.0.1:4192`（見「釘選與透明模式」）。`frame.png` 是複製到視窗之前的圖，只看它會漏掉視窗合成的問題。

- 改變視窗大小、縮到最小、關閉這幾項是手動驗證的，結果記在結構樹的 PROTO 節點。
- `tests\models.rs`：對 `models` 裡三個下載來的檔案檢查版本、中繼資料、數量、朝向（左手在 +X、腳尖朝 +Z）、比例，並實際在顯示卡上繪製。
- `tests\render_synthetic.rs`：在記憶體裡組一個由方形面片組成的 VRM 1.0 檔，逐一讀回像素，檢查貼圖方向、sRGB、貼圖座標變換、鏤空、半透明混合、背面剔除、雙面、MToon 受光與陰影、光從背後或下方來時亮暗面跟著換、繪製佇列順序。

範例檔不存在時，對應的測試會印出 `SKIP` 然後略過；沒有可用的顯示卡時，需要繪製的測試也會略過。

## 測試模型

`models` 資料夾裡有三個檔案，來源、授權和雜湊值寫在 [`models/SOURCES.md`](models/SOURCES.md)。

| 檔案 | VRM 版本 | 說明 |
| --- | --- | --- |
| `cool-banana/24_CoolBanana.vrm` | 0.x | Polygonal Mind「100 Avatars」的低面數角色，CC0 |
| `vroid-hairsample-female/HairSample_Female.vrm` | 0.x | VRoid Studio 測試版的範例角色，CC0；有鏤空和半透明材質 |
| `shapell-vrm1/shapell.vrm` | 1.0 | CC0 角色「シャペル」的第三方轉檔；授權欄位有需要留意的地方，請看 `SOURCES.md` |

`models\private\` 放自己的角色檔（見「換成自己的角色」），不進 git，也不在自動測試裡。

## 實測數字

測試環境：Windows 11、NVIDIA GeForce RTX 5080、24 個邏輯處理器。wgpu 預設選到 RTX 5080 的 **Vulkan** 後端（設 `WGPU_BACKEND=dx12` 也能正常繪製）。圖片大小 1024×1024、4 倍 MSAA，繪製時間包含把圖讀回記憶體，是 60 張的平均。

| 模型 | 載入檔案 | 上傳到顯示卡 | 第一張 | 之後每張 | PNG 編碼 |
| --- | ---: | ---: | ---: | ---: | ---: |
| Cool Banana（0.x） | 1.2 ms | 17 ms | 4.6 ms | 1.4 ms | 1.3 ms |
| HairSample_Female（0.x） | 7.3 ms | 47 ms | 4.9 ms | 1.6 ms | 1.6 ms |
| Shapell（1.0） | 4.8 ms | 28 ms | 4.5 ms | 1.6 ms | 1.6 ms |

- 這是單次量測的結果，每次執行大約有一到兩成的浮動。
- 「載入檔案」是讀檔、解析 JSON、建立頂點資料；「上傳到顯示卡」包含貼圖解碼（多執行緒）和產生 mipmap。
- 另外，程式啟動時建立顯示卡裝置和著色管線約需 0.25 到 0.9 秒，只做一次。
- release 執行檔大小：8,526,848 位元組（約 8.1 MB），加入視窗之前是 7,951,360 位元組。
- 從頭建置 release 版（`cargo clean` 之後，套件已下載）：加入視窗之前約 30 秒、97 個 crate；加入之後還沒有重新量。

視窗（同一台電腦，螢幕 3840 × 2160、59.996 Hz、縮放 175%；視窗內容 2240 × 1400，4 倍 MSAA，垂直同步開啟，模型是 HairSample_Female）：

| 後端 | 每秒張數 | 兩張的間隔 | 等螢幕 | CPU 準備並送出一張 | 交給螢幕 |
| --- | ---: | ---: | ---: | ---: | ---: |
| DirectX 12（Windows 上的預設） | 60.0 | 16.67 ms | 16.0 ms | 0.36 ms | 0.20 ms |
| Vulkan（`WGPU_BACKEND=vulkan`） | 58.0 | 17.23 ms | 16.74 ms | 0.22 ms | 0.06 ms |

- 也就是每張畫面這支程式只忙 0.3 到 0.6 毫秒，其餘都在等螢幕。
- 視窗縮到最小 3 秒，占用的 CPU 時間量到是 0。
- 視窗開著時另外要一張 1024 × 1024 的圖（`/api/render.png`）約 5 到 18 毫秒；抓視窗畫面（`/api/window/frame.png`，2240 × 1400）連同等下一張畫面約 23 到 36 毫秒，再加約 4 毫秒的 PNG 編碼。
- 換模型（讀檔加上傳）約 50 毫秒。

大型模型（2026-11-23，工作室自己的角色：VRM 0.x、Blender 匯出、66 MB、21.9 萬個頂點、26.9 萬個三角形、6 張 4096 × 4096 貼圖），同一台電腦：

| 項目 | 結果 |
| --- | --- |
| 載入檔案 | 28 ms |
| 上傳到顯示卡（含貼圖解碼 85 到 90 ms） | 216 到 221 ms |
| 畫一張（1649 × 1400、4 倍 MSAA、含讀回，120 張的中位數） | 3.45 ms；同樣大小的 HairSample_Female 是 3.38 ms |
| 視窗 | 每秒 60 張，和小模型一樣 |
| 在開著的視窗裡換上它 | 第一次 0.28 秒；之後重新載入 0.25 到 0.29 秒；還留在快取裡時 0 到 4 ms |
| 換的時候視窗停頓 | 量了 3 次：0、135、177 ms |
| 顯示卡記憶體 | 在四個模型之間反覆換了約 90 次，期間量到的都是 1,234 MB |
| 程式記憶體（private bytes） | 沒有這個模型時約 1,384 MB，換上它約 1,770 MB，換掉後回到原處；連續換 30 次沒有往上爬 |

## 程式結構

| 檔案 | 內容 |
| --- | --- |
| `src/main.rs` | 命令列：`window`、`info`、`render`、`bench`、`serve` |
| `src/window.rs` | 視窗、滑鼠鍵盤事件（真的和測試注入的走同一套）、每張畫面的流程、復原紀錄、複製貼上、工作資料夾、狀態回報（winit） |
| `src/ui.rs` | 介面（egui）：頂列、左選單、卡片面板、效能顯示、配色 `Theme` |
| `src/i18n.rs` | 介面文字，一種語言一份字串表 |
| `src/icons.rs` | Lucide 圖示：讀內嵌的圖集與對照表、依縮放選 1x／2x、著色繪製 |
| `assets/icons/` | Lucide SVG、圖集、對照表、授權與來源（另一個 session 準備，這裡只讀） |
| `src/settings.rs` | 面板上的全部設定、復原紀錄、AI 卡片的資料描述、工作資料夾讀寫 |
| `src/nodes.rs` | 每張卡片的節點描述（id、擁有者、參數型別、範圍、預設值），改參數和比對差異 |
| `src/perf.rs` | 效能數字的格式和讀程式記憶體 |
| `src/catalog.rs` | 選角色的清單（自訂／內建、標題、作者、版本、授權標示）、`@workspace/` 名稱、從檔案加入 |
| `src/scenery.rs` | 場景：`scene` crate 的結果轉成模型、場景清單、檔名檢查、擺放矩陣 |
| `src/character_pbr.wgsl` | 角色 shader「PBR 寫實」的 fragment（`fs_pbr`），接在 shader.wgsl 與 `pbr::SHADING_WGSL` 後面 |
| `src/scene_pbr.rs` | 場景的 PBR 繪製（render 的子模組）：背景執行緒載入器、主光與環境、剖切、在場景 pass 裡的繪製步驟 |
| `src/render.rs` 的後製 | 場景畫進 HDR、部件 ID、距離三個目標，交給 `fx::PostFx`（每個 slot 一個），每個 pass 用 `fx::GpuTimer` 計時 |
| `src/animate.rs` | 工作流的執行與同步、預設工作流、`source.expression` 節點、每個角色的 rig 與表情 → GPU |
| `src/orbit.rs` | 滑鼠操作換算成視角與光的方向：旋轉、縮放、移動、移動光（不依賴視窗，可以單獨測試） |
| `src/light.rs` | 光的方向：兩個角度和方向向量的換算 |
| `src/control.rs` | HTTP 執行緒和視窗迴圈之間的指令與狀態 |
| `src/agents.rs` | 哪些 AI 在改視窗：登記表、作者、3D 區的標籤與游標資料 |
| `src/blit.wgsl` | 把畫好的圖貼到 3D 區域的著色器 |
| `workspaces/` | 兩個範例工作資料夾 |
| `tools/check-window.ps1` | 開著的視窗的檢查（只用測試輸入） |
| `tools/check-transparent.ps1` | 透明模式在螢幕上的合成結果（讀螢幕像素，不碰輸入和焦點） |
| `src/glb.rs` | GLB 容器 |
| `src/gltf.rs` | 用到的 glTF JSON 欄位、有範圍檢查的存取器讀取 |
| `src/vrm.rs` | VRM 0.x / 1.0 擴充：版本、中繼資料、人形骨骼、數量、MToon 參數 |
| `src/model.rs` | 節點階層、朝向、關節矩陣、頂點資料、繪製項目、外框 |
| `src/camera.rs` | 自動取景（`body`、`face`）、多個角色合併取景、平滑跟上，和環繞參數；固定鏡頭（`Preset::Fixed`：`eye`／`target`／`fov`，不跟角色） |
| `src/render.rs` | wgpu 離屏繪製、貼圖上傳和 mipmap、讀回、PNG 編碼 |
| `src/shader.wgsl` | 蒙皮和簡化 MToon 著色器 |
| `src/mipmap.wgsl` | 產生 mipmap 的著色器 |
| `src/server.rs` | HTTP 介面和請求檢查 |
| `src/page.html` | 檢視網頁 |
| `tests/` | 用範例檔和合成場景做的整合測試 |
| `tests/animate.rs` | 待機動作讓三個 CC0 角色真的動、不翻轉（頂端和身高不變、手臂放下後變窄、畫面有變化）；表情 `blink` 在 GPU 上闔眼、回到 neutral 與原本逐點相同 |

用到的套件：wgpu 30.0.2、winit 0.30.13（視窗；0.31 還在測試版，所以用 0.30）、glam 0.34.3、bytemuck 1.25、pollster 1.0.3、image 0.25.10（只開 PNG 和 JPEG）、serde 1、serde_json 1、tiny_http 0.12.0、egui／egui-wgpu／egui-winit 0.37（對應 wgpu 30 和 winit 0.30；關掉預設功能，只開字型和剪貼簿）、rfd 0.18（系統的資料夾視窗），以及同專案的 `rig`、`springbone`、`connect-motion`、`vrma`、`flow`、`fx`、`scene`（path 依賴）。
