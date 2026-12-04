# 場景模型來源

下載日期：2026-11-23。這裡的檔案只當作場景測試輸入（角色站在裡面的背景），載入器把它們視為不可信任的資料，不會執行其中任何內容。只放資料檔（`.glb`／`.gltf`、授權文字、原始說明、預覽圖）；原始壓縮檔裡的 `.blend`、`.fbx`、`.obj`、`.skp` 都沒有放進來。

每個場景都核對了**散布處的授權**（儲存庫 LICENSE、作品頁面的 License 欄位、壓縮檔內的說明檔）。下載後的 SHA-256 與散布處公布的值（Git LFS 指標檔裡的 `oid`）逐一比對過，全部一致。

## 總表

| 資料夾 | 類型 | 格式 | 大小（位元組） | 實際顯示的三角形 | 授權查核結果 |
| --- | --- | --- | ---: | ---: | --- |
| `shapespark-example-room/` | 室內客廳＋餐廳 | GLB | 62,826,300 | 1,164,921 | 儲存庫為 CC0 1.0，**但牆上畫作貼圖疑似 Unsplash 照片，見說明** |
| `ipoly3d-concert-stage/` | 戶外演唱會舞台 | glTF（JSON，資料內嵌 base64） | 3,871,257 | 77,396 | 作品頁與說明檔都寫 CC0 1.0 |
| `hubs-surrounded-lake/` | 戶外湖景 | GLB | 7,504,356 | 30,654（另有 61,377 個隱藏的輔助網格） | 儲存庫根目錄為 CC0 1.0，**來源歷史有一點不一致，見說明** |
| `hubs-wide-open-space/` | 空曠地面（50 公尺格線） | GLB | 924,180 | 2（另有 34 個隱藏的輔助網格） | 同上 |

適合度簡評：

- **室內**：`shapespark-example-room` 比例完全正確（公尺、地板 y = 0），是目前唯一的室內房間。寫實風格，三角形偏多。
- **舞台**：`ipoly3d-concert-stage` 低多邊形、無貼圖，風格最接近動漫直播。檔案裡並排擺了四種舞台組合，要挑其中一組使用。
- **戶外**：`hubs-surrounded-lake` 是低多邊形地形加湖面，天空靠程式產生；`hubs-wide-open-space` 只是一塊格線地面，最適合當引擎第一個能讀進來的場景。

## 試讀結果（`yugodo.exe info`）

指令：`.\target\release\yugodo.exe info --model <檔>`（只讀檔，不開埠）。四個檔案目前都讀不進去，結束碼都是 1：

| 檔案 | 輸出 |
| --- | --- |
| 三個 `.glb` | `error: not a VRM file: the glTF has neither extensions.VRM (0.x) nor extensions.VRMC_vrm (1.0)` |
| `concert.gltf` | `error: not a GLB file: the first four bytes are not "glTF"` |

下面的數字是用另外寫的唯讀 Python 腳本取得的：腳本只解析 JSON 和 GLB 區塊，並讀圖片檔頭拿尺寸，不解碼像素，也不執行檔案裡的任何東西。腳本放在本次工作的共用筆記資料夾，沒有放進 repo。外框是依節點階層把每個網格的 `min`/`max` 轉成世界座標後算出來的。

---

## 1. `shapespark-example-room/`

- **檔案**：`shapespark-example-room.glb`（另附 `LICENSE.txt`，儲存庫 LICENSE 原文）
- **內容**：寫實風格的客廳與餐廳，有沙發、餐桌椅、書桌、壁爐、植物、陽台門。
- **來源**：Shapespark 官方儲存庫 <https://github.com/shapespark/shapespark-assets>（README 寫「main release channel for free 3D assets created by Shapespark」）
  - 檔案路徑：`shapespark-example-room/shapespark-example-room.glb`（Git LFS）
  - 下載網址：<https://media.githubusercontent.com/media/shapespark/shapespark-assets/main/shapespark-example-room/shapespark-example-room.glb>
  - 下載當時 `main` 的提交：`0e55e42306dfa8d173c134094e019dc7ceb65b36`（2022-09-26）；這個檔案最後一次更動在提交 `f5a03639df39a9c5a1ed9bc155c02ceb20d807d3`
  - Shapespark 論壇的公告也指向這個儲存庫：<https://forum.shapespark.com/t/shapespark-example-room-source-files/3287>
- **預覽**：線上瀏覽 <https://demo.shapespark.com/example-room/>；儲存庫內有預覽圖 <https://github.com/shapespark/shapespark-assets/blob/main/shapespark-example-room/previews/02.jpg>
- **授權**：CC0 1.0
  - 散布處：GitHub 判定授權為 `CC0-1.0`；`LICENSE` 是 CC0 1.0 Universal 全文；README 寫「License type: CC0 1.0, no rights reserved」。TurboSquid 和 CGTrader 上同一個模型也標 CC0 1.0。
- **作者**：Shapespark
- **SHA-256**：`f14bb3a64d3cfda07cd54e601bbd8917cfd64e6051a6be40a1fce757fe582c20`（與 LFS 指標的 `oid` 相同）
- **數字**
  - 產生器：Khronos glTF Blender I/O v3.2.43
  - 擴充：`KHR_materials_clearcoat`（只有一個材質用，非必要）；`extensionsRequired` 為空
  - 節點 65、網格 64、primitive 138；頂點 860,388；三角形 1,164,921（最多的是植物 Plant_02 約 21.6 萬、沙發約 9 萬、八張椅子各約 3 萬）
  - 索引同時有 16 位元和 32 位元
  - 材質 74 個：全部雙面；65 個 OPAQUE、9 個 BLEND（木頭、畫框、檯燈等，多半其實不透明，是匯出設定的關係）；只有一個材質有自發光（白色燈球）；**沒有法線貼圖**
  - 貼圖 31 張，全部內嵌：JPEG 26 張、PNG 5 張（植物葉片用 PNG 去背），總計 26.5 MB；尺寸混雜，最大 2048，很多不是 2 的次方（例如 2048×1153、1346×2000）
  - 有 TEXCOORD_1（17 個 primitive），但沒有任何材質用到第二組 UV
  - 外框：12.17 × 4.74 × 14.82 公尺（含外牆與陽台）；室內 8.35 × 3.53 × 13.80 公尺
- **比例**：正確，單位是公尺，地板在 y = 0。椅子 0.80 公尺、餐桌 0.76 公尺、門 2.67 公尺、天花板 3.53 公尺；1.6 到 1.8 公尺的角色站進去比例自然。
- **需要留意的地方**
  - **畫作貼圖的授權**：三幅畫（`Painting_01`～`03`）和相框用的貼圖，名稱是 Unsplash 照片的命名格式（`steve-johnson-…-unsplash`、`luca-bravo-…-unsplash` 等五張），另有一張叫 `frame_IKEA`。Unsplash 照片適用的是 Unsplash License，不是 CC0；Shapespark 把整個檔案標成 CC0，不一定能涵蓋這幾張照片。內部測試沒有問題；**要公開直播或散布之前，建議把這幾張畫作貼圖換成自己的圖或純色**。
  - 三角形 116 萬，對直播背景來說偏重，之後可能要減面。
- **引擎要補的東西**：能讀非 VRM 的 glTF；把整個場景當靜態網格放進去，不做角色的正規化與鏡頭自動框選；一般 PBR 材質（目前只用 baseColor 貼圖）；BLEND 材質的排序（9 個）；雙面；32 位元索引；非 2 的次方貼圖；26 MB 貼圖的記憶體與上傳時間。

## 2. `ipoly3d-concert-stage/`

- **檔案**：`concert.gltf`（從壓縮檔取出）、`README_original.txt`（壓縮檔內的說明，含授權宣告）、`preview.png`（壓縮檔內的預覽圖 `lowpoly_concert_pack1.png`）
- **內容**：低多邊形演唱會舞台，包括舞台、桁架、背板、喇叭、聚光燈、麥克風架、階梯、圍欄。**沒有貼圖**，材質只有顏色，舞台邊緣有自發光燈條。
- **來源**：OpenGameArt「LowPoly Concert Props」<https://opengameart.org/content/lowpoly-concert-props>（2021-02-27 上傳）
  - 下載網址：<https://opengameart.org/sites/default/files/lowpoly_concert_pack.zip>
  - 壓縮檔 4,934,055 位元組，SHA-256 `d62ff561818f52a1075debb5f71a7785200d9c7e8e0f6d2340f770f5113a57cd`；內含 `concert.blend`、`FBX/`、`OBJ/`、`glTF/concert.gltf`、`Textures/`（兩張 189 和 218 位元組的小色票圖，glTF 沒有用到）、兩張預覽圖、`README.txt`。只取 glTF、說明檔和一張預覽圖。
- **預覽**：作品頁有兩張預覽圖；本資料夾的 `preview.png`
- **授權**：CC0 1.0
  - 散布處：作品頁的 License 欄位是 CC0，Copyright/Attribution Notice 欄位也寫 CC0，並收在「3D Assets (CC0)」合集。
  - 壓縮檔內：`README.txt` 寫「License: CC0 1.0 Universal (CC0 1.0) Public Domain Dedication」，附 creativecommons.org 網址，並寫明不需要標示作者。
- **作者**：iPoly3D
- **SHA-256**：`concert.gltf` = `19f02bbc0c6fb9091fb8cf9079a9c4f232d2192859af244c598860bb93c29427`
- **數字**
  - 產生器：Khronos glTF Blender I/O v1.2.75
  - 擴充：無
  - 節點 30、網格 30、primitive 71；三角形 77,396（四組桁架就佔 59,144）
  - 材質 15 個：全部 OPAQUE、全部雙面；3 個有自發光顏色（燈條、燈具）
  - 貼圖：無；只有一個 buffer，用 `data:` URI 以 base64 內嵌（2.8 MB）
  - 外框（整個檔案）：184.8 × 15.3 × 35.1 公尺
- **場景配置**：檔案裡沿 X 軸並排了**四組**不同的舞台組合，不是單一場景：
  - x ≈ −71 到 −13：兩個小舞台＋桁架＋兩片背板
  - x ≈ −4 到 30：**預覽圖那一組**（主舞台 27.7 × 17 公尺、約 15 公尺高的方形桁架、背板、喇叭、麥克風、階梯、圍欄、地上散放的燈具）
  - x ≈ 40 到 73、82 到 113：另外兩種舞台和桁架
- **比例**：大致是公尺，略偏大。舞台台面高約 2.1 公尺、麥克風架 1.62 公尺、喇叭 1.7 公尺、圍欄 1.39 公尺（實物約 1.1 公尺）、桁架 15 公尺。1.7 公尺的角色站在舞台上看起來合理，舞台本身很大。
- **引擎要補的東西**：讀 `.gltf`（JSON）格式；讀 `data:` URI 的 buffer（目前的讀取器只接受 GLB 內嵌的 BIN 區塊）；能讀非 VRM 的 glTF；只顯示其中一組，或者由使用者選一個範圍或節點；自發光顏色（目前材質沒有自發光）；沒有貼圖、只有顏色的材質。
  - 不想在引擎裡加 `data:` URI 支援的話，也可以事先把它轉成 GLB（純資料轉換，不改內容）。這一步這次沒有做。

## 3. `hubs-surrounded-lake/`

- **檔案**：`Surrounded_Lake_by_Hubs_Team_id_UNzm1IH.glb`、`scene_metadata.json`（同一個儲存庫裡的場景資料原檔）、`LICENSE.txt`（儲存庫根目錄的 LICENSE 原文）
- **內容**：低多邊形山谷地形圍住一座湖，有水面。天空不是模型，而是 Hubs 元件裡的參數（程式產生的天空）。
- **來源**：Hubs Foundation 官方儲存庫 <https://github.com/Hubs-Foundation/hubs-blender-files>，`demo-server/hubs_scenes_export/`。這批檔案是 hubs.mozilla.com 示範伺服器上由「Hubs Team」製作、核准公開的場景匯出檔（2024-05-22 匯出）。
  - 下載網址：<https://media.githubusercontent.com/media/Hubs-Foundation/hubs-blender-files/main/demo-server/hubs_scenes_export/Surrounded_Lake_by_Hubs_Team_id_UNzm1IH.glb>
  - 加入檔案的提交：`4cc395cb93180bc29896c488217025adebdd1657`（2024-05-22）；下載當時 `main` 為 `043a0401951180c241bc885b144da41e869b99ff`
  - 同一份檔案（相同 SHA-256）在 `mFlWhw5`、`wKHKPXB` 兩個場景編號下也各有一份。
- **預覽**：<https://github.khronos.org/glTF-Sample-Viewer-Release/?model=https://media.githubusercontent.com/media/Hubs-Foundation/hubs-blender-files/main/demo-server/hubs_scenes_export/Surrounded_Lake_by_Hubs_Team_id_UNzm1IH.glb>（Khronos 官方線上檢視器；檔案伺服器有開放跨站讀取，但這次沒有實際開啟確認畫面）。場景資料裡的截圖網址（reticulum.io）已經失效，hubs.mozilla.com 的場景頁對自動化工具只回傳驗證頁。
- **授權**：CC0 1.0
  - 散布處：儲存庫根目錄的 `LICENSE` 是 CC0 1.0 Universal 全文，開頭加註「部分資料夾可能另有授權，請看該資料夾內的 LICENSE」（2024-10-24 加上）。`demo-server/` 底下沒有另外的 LICENSE，所以適用根目錄的 CC0。
  - 場景資料（`scene_metadata.json`）：`allow_remixing` = `true`，`attributions.content` 是空的，也就是**沒有引用任何第三方模型**；`creator` = 「Hubs Team」。
- **作者**：Hubs Team（Mozilla Hubs，現由 Hubs Foundation 維護）
- **SHA-256**：`f9df8374594c4f93368c4c9ce5f0ba4ec7333a32b0c353f682efb67ad719d06b`（與 LFS 指標的 `oid` 相同）
- **數字**
  - 產生器：Mozilla Spoke 1.0.0.20200110004939
  - 擴充：`KHR_materials_unlit`、`MOZ_hubs_components`（Hubs 專用的節點元件：天空、平行光、出生點、陰影、可見性）；`extensionsRequired` 為空
  - 節點 16、網格 4、primitive 4；三角形 92,031，其中**實際顯示的只有 30,654**（地形 `CombinedMesh` 30,576＋水面 78）。另外兩個網格 `navMesh`（69）和 `trimesh`（61,308）是 Hubs 的導航網格和碰撞網格，只靠 `MOZ_hubs_components` 裡的 `visible: false` 隱藏。
  - 材質 4 個：地形一個（baseColor＋ORM＋法線）、水面一個（BLEND，法線＋用 TEXCOORD_1 的 AO）、兩個輔助網格用的 unlit 材質
  - 貼圖 5 張，全部 1024×1024 PNG，內嵌，總計 4.6 MB。**其中 `Terrain_BaseColor` 宣告的 `mimeType` 是 `image/jpeg`，實際內容是 PNG**。
  - 用到 TEXCOORD_1（水面 AO）
  - 外框：296 × 118 × 365 公尺（地形四周往上、往下延伸）；水面 116.5 × 189 公尺，在 y ≈ −0.1；導航網格（可走的地面）在 y ≈ 0.11
  - 場景元件：平行光（`#ffb22e`、強度 4、開陰影）、程式天空（turbidity 1、rayleigh 3.36 等參數）、4 個出生點、1 台預覽相機
- **比例**：公尺。湖很大，角色會顯得很小，鏡頭要靠近角色、把地形當遠景。
- **需要留意的地方**
  - 授權的歷史有一點不一致：這些場景原本在 hubs.mozilla.com 上以「允許改作」公開，當時網站的說法是 CC BY 3.0；後來 Hubs Foundation 在這個儲存庫以 CC0 釋出。目前散布處明確寫 CC0，場景裡也沒有引用任何第三方模型。採用時以 CC0 處理，但在這裡留下記錄。
- **引擎要補的東西**：能讀非 VRM 的 glTF；**依 `MOZ_hubs_components.visible.visible = false` 隱藏節點**，或者用節點名稱 `navMesh` / `trimesh` 排除。不處理的話，碰撞網格會和地形重疊、閃爍；一般 PBR（法線、ORM、AO）；第二組 UV（TEXCOORD_1，目前只支援 TEXCOORD_0）；BLEND 水面；大場景的鏡頭與遠近裁切面（目前的鏡頭只框選一個角色）；天空（引擎自己畫漸層或天空盒，Hubs 的天空參數可以忽略）。貼圖格式要看檔頭判斷，不能只看 `mimeType`；目前的 `image` 讀取用 `with_guessed_format()`，本來就看檔頭，所以這點已經沒問題。

## 4. `hubs-wide-open-space/`

- **檔案**：`Wide_Open_Space_by_Hubs_Team_id_JLAAZf9.glb`、`scene_metadata.json`、`LICENSE.txt`（同上）
- **內容**：一塊 50 × 50 公尺的格線地面，天空同樣是 Hubs 元件參數。幾乎沒有東西，適合當**引擎第一個要讀進來的場景**：可以拿來驗證非 VRM 讀取、隱藏輔助網格、地面高度和陰影。
- **來源**：同第 3 項的儲存庫與提交
  - 下載網址：<https://media.githubusercontent.com/media/Hubs-Foundation/hubs-blender-files/main/demo-server/hubs_scenes_export/Wide_Open_Space_by_Hubs_Team_id_JLAAZf9.glb>
- **預覽**：<https://github.khronos.org/glTF-Sample-Viewer-Release/?model=https://media.githubusercontent.com/media/Hubs-Foundation/hubs-blender-files/main/demo-server/hubs_scenes_export/Wide_Open_Space_by_Hubs_Team_id_JLAAZf9.glb>（同上，這次沒有實際開啟）
- **授權**：CC0 1.0，查核內容與第 3 項相同；`scene_metadata.json` 的 `attributions.content` 也是空的，`creator` = 「Hubs Team」，`parent_scene_id` = `null`。
- **作者**：Hubs Team
- **SHA-256**：`fd34c85663e35d5007b248a42ae48e4806c5b176898c9299ac13755e2f8629cb`（與 LFS 指標的 `oid` 相同）
- **數字**
  - 產生器：Mozilla Spoke 1.0.0.20200110004939
  - 擴充：`KHR_materials_unlit`、`MOZ_hubs_components`
  - 節點 14、網格 3；三角形 36，實際顯示的只有地面 2 個（`50MeterGrid`），另有 `navMesh` 30 個、`trimesh` 4 個（隱藏）
  - 材質 3 個：格線（baseColor＋ORM＋法線，`metallicFactor` 為 1）、兩個輔助網格用的 unlit BLEND 材質
  - 貼圖 3 張，全部 512×512 PNG，內嵌，0.9 MB；`GridMaterial_BaseColor.png` 同樣宣告為 `image/jpeg`，實際是 PNG
  - 外框：50 × 0.2 × 50 公尺；地面在 y = −0.1，導航網格在 y ≈ 0.11
  - 場景元件：平行光（白色、強度 1、開陰影）、程式天空、4 個出生點、1 台預覽相機
- **比例**：公尺。格線本身就是比例尺。
- **引擎要補的東西**：和第 3 項相同（非 VRM 讀取、依 `visible: false` 隱藏、PBR、天空）；不需要 TEXCOORD_1。地面在 y = −0.1，角色腳底要對齊地面，或者把場景往上移 0.1 公尺。

---

## 引擎支援度差距（四個場景合起來）

依照實際需要的先後排列。對照的是 `src/gltf.rs`、`src/vrm.rs`、`src/render.rs` 目前的寫法。

1. **讀非 VRM 的 glTF**：現在沒有 `extensions.VRM`／`VRMC_vrm` 就直接報錯。場景要走另一條載入路徑，只取節點、網格、材質、貼圖，不做骨架、表情、彈簧骨與角色正規化（轉向 +Z、縮放）。四個場景都需要。
2. **場景和角色同時存在**：場景放在世界座標原點、單位公尺、y 軸朝上，角色站在地面上。鏡頭不能再自動框選整個模型（`camera.rs` 的框選、`MAX_DISTANCE` 都以單一角色為準），否則大場景會把角色縮成一個點。
3. **隱藏輔助網格**：讀 `MOZ_hubs_components` 的 `visible: false`，或者用節點名稱（`navMesh`、`trimesh`）排除。兩個 Hubs 場景需要。
4. **一般 PBR 材質**：目前非 MToon 的材質只用 `baseColorFactor` 和 baseColor 貼圖。要補法線貼圖、metallic-roughness／ORM、occlusion（含 `texCoord: 1`）、自發光（`emissiveFactor`／`emissiveTexture`）。Hubs 兩個場景用法線＋ORM，舞台用自發光顏色，客廳有一個自發光材質。
5. **TEXCOORD_1**：目前只支援 TEXCOORD_0（`vrm.rs` 會警告）。湖景的水面 AO 用第二組 UV。
6. **`.gltf` JSON 與 `data:` URI buffer**：目前只讀 GLB 內嵌的 BIN 區塊。舞台場景需要。不想在引擎裡支援的話，也可以事先轉成 GLB。外部檔案路徑的 buffer 依然不要開（現在的安全做法要保留）。
7. **光源與陰影**：場景沒有用 `KHR_lights_punctual`，平行光參數放在 Hubs 元件裡。引擎需要自己的平行光和陰影，否則角色會像浮在場景上。
8. **天空**：兩個 Hubs 場景的天空都是程式產生，模型裡沒有天空。引擎要自己畫漸層或 HDRI 天空盒（例如 Poly Haven 的 CC0 HDRI）。
9. **透明排序**：客廳有 9 個 BLEND 材質、湖景水面是 BLEND。現在的佇列排序是為角色設計的，場景的透明物要依距離排序。
10. **效能**：客廳 116 萬個三角形、86 萬個頂點、26.5 MB 貼圖（多張非 2 的次方）。需要 32 位元索引（客廳同時用 16 和 32 位元），並考慮減面或視錐裁切。

這次沒有用到、所以目前**不需要**的：KTX2／Basis、Draco、meshopt、`EXT_texture_webp`、光照貼圖擴充（`MOZ_lightmap`）、`KHR_materials_transmission`（玻璃）。客廳的窗戶玻璃只是一般的 BLEND 或 OPAQUE 材質。

## 查過但沒有採用的來源

| 來源 | 不採用的原因 |
| --- | --- |
| Khronos glTF-Sample-Assets | CC0 的都是測試物件（方塊、球、材質比較），沒有房間或舞台；Sponza 等場景是 CC BY。 |
| Polygonal Mind 開源儲存庫（`2011_AvatarShowAssetPack`、`2301_AvatarWebcamAssetPack` 等） | CC0，但只有一個個 FBX 零件，沒有 glTF，也沒有組好的場景。 |
| Poly Haven 模型 | CC0，但都是單一道具（家具、岩石等），沒有完整房間；而且是寫實掃描風格。 |
| hubs-blender-files 裡其他 Hubs Team 場景（Club Hub、Cliffside Meeting Room、MozAtrium、Hubs Commons 等） | `attributions.content` 引用了 Sketchfab 上的模型（作者 mozillareality 等），那些零件是 CC BY，整個場景不是純 CC0。 |
| hubs-blender-files 的 Hubs School v1.0 | 授權乾淨（沒有第三方引用），但 65.6 MB、教室風格；牆上海報的圖片來源不明。之後需要校園場景時可以再考慮。 |
| adamjenkins/moodle-vrroomenv_rooms | 個人維護的再加工版（WebP 貼圖、重新排列），而且多數房間是 CC BY。原始來源已經直接取自 Hubs Foundation 和 Kenney。 |
| Kenney Furniture Kit／Building Kit、KayKit、Quaternius | CC0，但都是零件包，要自己組房間；之後需要動漫風的小房間時，可以從這些零件組一個。 |
| OpenGameArt「Neptunian Museum」 | CC0，但只有 COLLADA（`.dae`），要轉檔。 |
| TurboSquid／CGTrader 上的 Shapespark example room | 同一個模型，但下載要登入；改從 Shapespark 官方 GitHub 取得。 |

## 重新查核的方法

```powershell
# 核對雜湊值（應與本文件與 LFS 指標的 oid 一致）
Get-FileHash scenes\shapespark-example-room\shapespark-example-room.glb -Algorithm SHA256

# 引擎試讀（目前四個檔案都會回報錯誤，見上方「試讀結果」）
.\target\release\yugodo.exe info --model scenes\hubs-wide-open-space\Wide_Open_Space_by_Hubs_Team_id_JLAAZf9.glb
```
