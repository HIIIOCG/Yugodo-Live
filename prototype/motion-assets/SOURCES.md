# 動作資料來源

下載日期：2026-11-23。這裡只放資料檔（`.vrma` 和授權文字）。讀取它們的程式是 `prototype/vrma/`（Rust），把檔案當成不可信任的資料處理，不會執行其中任何內容。

表中的長度、影格率、骨骼、表情，都是用 `prototype/vrma` 讀出來的：

```powershell
cd prototype\vrma
cargo run --example info -- ..\motion-assets\chatvrm-idle-loop\idle_loop.vrma
```

## 總表

| 資料夾 / 檔案 | 用途 | 授權 | 大小（位元組） | 長度 | 影格率 | 骨骼 | 表情 |
| --- | --- | --- | ---: | ---: | ---: | ---: | --- |
| `chatvrm-idle-loop/idle_loop.vrma` | **預設待機動作**（可循環） | MIT（pixiv Inc.） | 157,664 | 10.375 秒 | 24 | 22 | 無 |
| `three-vrm-test/test.vrma` | 解析器測試用（手寫的短片段） | MIT（pixiv Inc.） | 11,548 | 3.0 秒 | 2（每 0.5 秒一個關鍵影格） | 51（含手指） | `happy` |

兩個檔案都不是 CC0；目前沒有找到可以直接下載的 CC0 VRMA（見最後「查過但沒有採用」）。MIT 的署名條件：**散布含有這些檔案的軟體時，要附上著作權聲明和 MIT 授權全文**。全文就在各資料夾的 `LICENSE.txt`。不需要在直播畫面上標示作者。

## 1. `chatvrm-idle-loop/idle_loop.vrma`

- **內容**：站立待機，手臂自然下垂（離 T 字姿勢約 76 度），身體輕微晃動。各骨骼在整段動作裡的擺動幅度最大 1 到 5 度（頭 3.8 度、右大腿 4.6 度、左上臂 4.5 度），臀部高度只變化約 1 毫米。**第一格和最後一格完全相同**（各骨骼差 0.000 度），可以直接循環。
- **來源**：pixiv 官方儲存庫 ChatVRM <https://github.com/pixiv/ChatVRM>（2024-07-18 起封存唯讀）
  - 檔案路徑：`public/idle_loop.vrma`
  - 下載網址：<https://raw.githubusercontent.com/pixiv/ChatVRM/6e687a81dc74194009d3ca874cc784faf49a3a01/public/idle_loop.vrma>
  - 提交：`6e687a81dc74194009d3ca874cc784faf49a3a01`（2023-04-28，Initial Commit；這個檔案之後沒有改過）
  - 同一個檔案也出現在 pixiv/local-chat-vrm，沒有另外下載。
- **授權**：MIT
  - 散布處：GitHub 判定儲存庫授權為 `MIT`；`LICENSE` 是「MIT License, Copyright (c) 2023 pixiv Inc.」，全文存在本資料夾 `LICENSE.txt`（SHA-256 `8f2598cf184ec846806eb75ae7fffbc341b9c07ae0acca914731ecbff1df2ca9`）。
  - README 沒有替這個動作檔另訂條款。同一個儲存庫裡的 `AvatarSample_B.vrm` 有自己的 VRoid 使用條件，所以「MIT 涵蓋 `public/` 底下所有檔案」並不是 pixiv 明文寫出的說法，而是依儲存庫授權推定。正式對外散布前，最好再向 pixiv 確認，或者換成自己錄的待機動作。
- **作者**：pixiv Inc.（檔案的 `asset.generator` 是 `THREE.GLTFExporter`，原始動作的作者沒有另外標示）
- **SHA-256**：`ace95ba6dcc0bdf2ed1081c002332b4184441117c8d543b6f642b3d2c5cf99be`
- **規格**：`VRMC_vrm_animation` `specVersion` 1.0；一段動畫；線性內插
- **長度與影格率**：10.375 秒，250 個關鍵影格，間隔 1/24 秒
- **骨骼（22）**：hips, spine, chest, upperChest, neck, head, leftUpperLeg, leftLowerLeg, leftFoot, leftToes, rightUpperLeg, rightLowerLeg, rightFoot, rightToes, leftShoulder, leftUpperArm, leftLowerArm, leftHand, rightShoulder, rightUpperArm, rightLowerArm, rightHand
  - 其中 20 個有動作；leftToes、rightToes 不動。沒有手指、眼睛、下巴。
- **表情**：無；**lookAt**：無；**臀部位移**：有
- **檔案的特殊之處**（`prototype/vrma` 已經處理）
  - 骨架以公分製作，放在一個 `scale: 0.01` 的根節點底下；換算後臀部靜止高度 0.906 公尺。
  - 臀部在模型空間的 X 約 −0.15 公尺（偏向一側）。如果要讓角色站在原點，播放端可以減掉第一格的水平位置。
  - `head` 對應到一個沒有動畫的末端節點（`ENDSITE`）；中間的 `torso_1`、`neck_2`、`head` 等非人形節點反而有動畫。如果只看人形骨骼自己的旋轉，頭和脊椎的動作會不見。`prototype/vrma` 用世界空間的姿勢來換算，這些動作都有保留（測試 `idle_loop_moves_head_and_spine`）。

## 2. `three-vrm-test/test.vrma`

- **內容**：三秒的手寫測試片段：右上臂在 0.5 秒時抬起 90 度、`happy` 表情在 1.5 秒時為 1、視線在 2.5 秒時往側邊轉 90 度。不是待機動作，只拿來驗證解析器（旋轉正規化、slerp、表情、lookAt、手指骨骼都有）。
- **來源**：pixiv 官方儲存庫 three-vrm <https://github.com/pixiv/three-vrm>
  - 檔案路徑：`packages/three-vrm-animation/examples/models/test.vrma`
  - 下載網址：<https://raw.githubusercontent.com/pixiv/three-vrm/3caf7a21ee68f0d5dfa363ab3d577450bbf60136/packages/three-vrm-animation/examples/models/test.vrma>
  - 下載當時 `dev` 的提交：`3caf7a21ee68f0d5dfa363ab3d577450bbf60136`；這個檔案最後一次更動在提交 `63dd83ce78`（2024-03-06，「fix test.vrma」，補上 specVersion）
- **授權**：MIT，「Copyright (c) 2019-2026 pixiv Inc.」，全文存在本資料夾 `LICENSE.txt`（SHA-256 `279ec82987aec7e72ecb9850bb704a87e352d577bc7581454c30f3551a88ea92`）。和上一項一樣是依儲存庫授權推定。
- **作者**：pixiv Inc.（`asset.generator`：「VRM Add-on for Blender v2.20.4 / handwritten」）
- **SHA-256**：`38d0fd12d61e896f1a970b5e358ebb41a96c8d5ee8e284496ea18f0ba1f04e7b`
- **規格**：`specVersion` 1.0；線性內插
- **長度與影格率**：3.0 秒，7 個關鍵影格（每 0.5 秒一個）
- **骨骼（51）**：hips, spine, chest, neck, head, 左右的 upperLeg / lowerLeg / foot / toes / shoulder / upperArm / lowerArm / hand，以及左右手全部 15 節手指（thumbMetacarpal 到 littleDistal）。沒有 upperChest、眼睛、下巴。只有 rightUpperArm 有動作。
- **表情**：`happy`（preset）；**lookAt**：有；**臀部位移**：無
- **檔案的特殊之處**：節點的靜止旋轉不是單位旋轉（例如 hips 是 `[0.5, 0.5, -0.5, 0.5]`，Blender 匯出的座標軸），剛好用來驗證正規化。

## 查過但沒有採用的來源

| 來源 | 不採用的原因 |
| --- | --- |
| VRoid 官方 BOOTH 的 7 種免費 VRMA（VRoid Hub 拍照亭用：全身展示、打招呼、比 YA 等；VRoid 公告：<https://vroid.com/en/news/6HozzBIV0KkcKf9dc1fZGW>，檔案放在 VRoid 官方 BOOTH） | 下載要登入 pixiv 帳號；授權條款要在 BOOTH 商品頁確認，沒有讀到，不能確定是 CC0。這些是姿勢動作，不是循環的待機動作。 |
| tfuru/vrma-loader-sample 的 mocopi 動作（`.bvh` 與 `.vrma`） | 儲存庫沒有授權檔，無法判定。 |
| Bandai Namco Research 動作資料集（BVH，約 3,000 段） | CC BY-NC-ND，不能商用、不能改作，而且要轉檔。 |
| vrm-c/UniVRM、vrm-c/vrm-specification、vrm-c/bvh2vrma | 儲存庫裡沒有 `.vrma` 檔。 |

之後想換成 CC0 待機動作的話，有兩條路：自己用 mocopi 或其他動態捕捉錄一段，再用 bvh2vrma（<https://vrm-c.github.io/bvh2vrma/>）轉成 VRMA；或者用 Blender 的 VRM Add-on 手動做關鍵影格。
