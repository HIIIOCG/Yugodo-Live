# springbone：角色飄動（VRM spring bone）

純 CPU 的 Rust crate，計算頭髮、裙子、緞帶等「彈簧骨」的擺動。不依賴繪圖程式，之後再接進 `prototype/yugodo`。

- 讀 VRM 0.x（`extensions.VRM.secondaryAnimation`）與 VRM 1.0（`extensions.VRMC_springBone`）的設定。
- 求解演算法照 three-vrm（`VRMSpringBoneJoint.update`，也就是 UniVRM 的做法）。
- 時間步照使用者的 Yugo 專案（`addons/yugo/node/README.md` 的「Spring time and diagnostics」與 `node/flow.py`）：內部固定步長、累積實際經過時間、一次更新有步數上限、驅動姿勢在更新之間插值、輸出在最後兩步之間插值。

```
cargo test                                             # 19 個測試，無警告
cargo run --release --bin spring_check -- <檔案.vrm> [秒數，至少 3，預設 6]
```

座標一律是 glTF：右手座標、+Y 向上、公尺。數學型別用 `glam` 0.34.3，和 yugodo 同一個版本，`Vec3`、`Quat`、`Mat4` 可以直接互傳。

---

## 1. 介面

| 型別 | 內容 |
|---|---|
| `Skeleton { nodes: Vec<Node> }` | 骨架的靜止姿勢。`Node` = 名稱、父節點索引、平移、旋轉、縮放（就是 glTF 的節點）。索引就是 glTF 的節點索引 |
| `SpringSetup` | `colliders`、`collider_groups`（每組列出碰撞體索引）、`springs` |
| `Spring` | 一組關節，共用碰撞體組與 `center`。`Spring::from_chain`（1.0 的鏈）、`Spring::from_vrm0_group`（0.x 的骨群組）負責把兩種規格轉成同一種形式 |
| `SpringJoint { node, tail, params }` | 一段會轉動的骨頭。`tail` 是 `Tail::Node(子節點)` 或 `Tail::Offset(本地座標的位移)` |
| `JointParams` | `stiffness`、`gravity_power`、`gravity_dir`（世界座標）、`drag_force`、`hit_radius` |
| `ColliderShape` | `Sphere { offset, radius }`、`Capsule { offset, tail, radius }`，都在碰撞體節點的本地座標 |
| `SpringSolver` | 求解器本身：`step(world, dt)` 前進一步、`reset(world)` 回到靜止 |
| `SpringRunner` | 固定步長時鐘包住求解器：`update(world, 經過秒數) -> &[JointPose]` |
| `JointPose { node, rotation }` | 輸出：這個節點該用的**本地旋轉** |
| `vrm::load_glb(bytes)` / `vrm::from_gltf_json(&json)` | 從 `.vrm` 讀出 `Skeleton` 與 `SpringSetup`；壞資料略過並列在 `warnings` |

每拍的輸入 `world: &[Mat4]` 是**每個節點一個世界矩陣**：已經套用身體動畫、但還沒套用彈簧結果的姿勢。求解器實際會讀的是：各關節的父節點、關節自己（只取相對父節點的平移與縮放，旋轉由求解器決定）、`center` 節點、碰撞體所在節點。其他節點的值不影響結果，但陣列長度必須等於節點數。

---

## 2. 演算法

### 2.1 一步（`SpringSolver::step`）

所有關節依深度排序（祖先先算），所以子關節看到的是父關節這一步的新姿勢；跨 spring 也成立。每個關節：

1. 父節點世界矩陣 `P`：父節點是關節或在關節底下時，用這一步剛算出的結果，否則用輸入姿勢。
2. 頭 `head = P × 本地平移`；靜止框架 `R = P × 靜止本地矩陣`；長度 `L = |R × tail_local − head|`。
3. 進入 center 空間（沒有 center 時就是世界空間），做 Verlet 積分：

   ```
   next = 目前尾端
        + (目前尾端 − 上一步尾端) × (1 − drag_force)          // 慣性
        + 靜止方向 × stiffness × dt                            // 拉回靜止方向
        + gravity_dir × gravity_power × dt                     // 外力（轉到 center 空間）
   ```

4. 回到世界空間，限制長度：`next = head + normalize(next − head) × L`。
5. 碰撞：對這個 spring 的每個碰撞體，若 `距離 − hit_radius − 半徑 < 0` 就沿法線推出去，再重新限制長度（最多重複 8 輪，見 §3）。
6. 存回 center 空間的尾端（目前 → 上一步），算旋轉：`靜止旋轉 × 由 axis 轉到 R⁻¹ × next 方向的最短旋轉`。

`dt` 夾在 0 到 0.1 秒（同 Yugo）。

### 2.2 center 空間

尾端位置存在 `center` 節點的座標系裡。center 移動時，尾端跟著平移旋轉，所以「整個角色走路或被拖動」不會造成甩動，只有相對於 center 的動作會。測試 `center_space_follows_the_character_without_swinging` 驗證：以 3 m/s 平移整個角色，有 center 時結果和靜止相同（差小於 0.01°），沒有 center 時差超過 1°。

### 2.3 固定步長（`SpringRunner`）

- `step` 預設 1/60 秒，`max_steps_per_update` 預設 240（同 Yugo）。
- 每次 `update(world, elapsed)`：把 `elapsed` 加到「待模擬時間」，執行 `floor(待模擬 / step)` 步（上限 240），扣掉已執行的時間。
- 超過上限的時間：`Overflow::Keep`（預設，同 Yugo）保留到之後追上；`Overflow::Drop` 只留不到一步的零頭，長時間卡頓後畫面慢於實際時間，但不會連續數幀追趕。
- **驅動姿勢插值**：每次更新記下這次與上次的姿勢；每個內部步驟依它在兩次更新之間的時間位置，對每個節點的平移、縮放做線性插值，旋轉做球面插值。
- **輸出插值**：最新一步落後實際時間 `待模擬` 秒；輸出取「上一步」到「最新一步」之間 `待模擬 / step` 的位置（球面插值）。代價是固定一步（1/60 秒）的延遲，換來不規則更新間隔下的平滑畫面。`interpolate_output: false` 可以關掉，直接輸出最新一步。
- **Reset**：`request_reset()` 之後的下一次 `update` 從當下給的姿勢重新開始（關節回到靜止旋轉、速度歸零、計數歸零），不執行任何步驟。新建的 runner 第一次 `update` 也是這樣。
- `stats()`：上一次執行的步數、待模擬秒數、總步數、輸出插值係數，給效能／診斷 overlay 用。

---

## 3. 和規格、three-vrm、Yugo 的差異

| 項目 | 這個 crate | 參考對象 |
|---|---|---|
| 碰撞後重新限制長度 | 推出、限制長度，**最多重複 8 輪直到不重疊** | three-vrm 每個碰撞體只推一次。單次推出後再限制長度，尾端可能又陷回碰撞體；測試中單次做法會穿入 2–3 cm，重複後小於 0.1 mm |
| 擴充碰撞體（`VRMC_springBone_extended_collider` 的平面、內側球／膠囊） | 不支援，讀檔時略過並記一筆警告 | Yugo 的 Blender 版支援平面與 inside |
| 半徑與節點縮放 | 碰撞體半徑與 `hit_radius` 不乘節點的世界縮放 | VRM 角色通常是 1 倍縮放；有縮放的模型需要再處理 |
| 同一節點出現在兩個 spring | 只保留第一個 spring 的關節，其餘略過並記警告 | 規格要求每個 spring 是一條鏈，但實際檔案（例如 Shapell 的頭髮分支共用前幾節）會重複。three-vrm 會為每個 spring 各建一個關節，後算的覆蓋先算的 |
| VRM 0.x 的座標 | 碰撞體 `offset` 與 `gravityDir` 的 Z 取負號 | UniVRM 0.x 匯出時反轉 Z 軸，這兩個值是 Unity 空間。three-vrm 也做轉換，但沒有逐行對照原始碼確認；`gravityDir` 常見值 (0, −1, 0) 不受影響 |
| VRM 0.x 葉節點 | 沒有子節點的骨頭用 7 cm 的虛擬尾端，方向是該骨頭相對父節點的位移方向 | 同 UniVRM、three-vrm |
| VRM 1.0 最後一個關節 | 只當作鏈的終點，不轉動 | 同 three-vrm |
| 重力方向 | 世界空間的 `gravity_dir` 用 center 的反旋轉轉進 center 空間 | — |
| center 與碰撞體的姿勢 | 用輸入姿勢（彈簧計算之前）。center 本身若是彈簧關節，用的是它計算前的姿勢 | three-vrm 也是先更新碰撞體再算關節 |
| 第一次更新 | 只初始化，不跑步驟 | Yugo 第一次 pull 會把傳入的 elapsed 跑完 |
| 姿勢插值範圍 | 所有節點 | Yugo 只插值父骨、center、碰撞體（結果相同，只是多算一些） |

---

## 4. 測試

| 檔案 | 測試 |
|---|---|
| `tests/physics.rs` | 單段在 stiffness 與重力下的靜止角度符合 `tan θ = gravity / stiffness`（四組參數，誤差小於 0.5°）；沒有 stiffness 時垂直下垂；沒有外力時靜止不動；球與膠囊碰撞體每一步都不穿透（容許 0.1 mm），而且尾端確實停在碰撞體上；center 空間；子關節使用父關節的新姿勢；10 分鐘劇烈不規則運動後全部有限、每段長度誤差小於 1 mm，停下 10 秒後每步變化小於 0.01°；VRM 0.x 骨群組展開與虛擬尾端；錯誤設定被拒絕 |
| `tests/runner.rs` | 靜止姿勢下 8、24、30、60、144、240 Hz 與不規則間隔跑 2 秒，步數都是 120、結果相同；運動中 30／60／90 Hz 與 120 Hz 的差小於 3°；卡頓上限與 Keep／Drop；輸出插值（一步延遲、係數 0.5 時等於兩步的中間）；Reset 後回到靜止、同樣輸入得到完全相同的結果 |
| `tests/vrm.rs` | 合成的 VRM 1.0 與 0.x JSON（預設值、`stiffiness` 拼法、`center: -1`、Z 反轉、不支援的平面碰撞體）；壞檔案不會 panic；`../yugodo/models/` 裡的 CC0 模型存在時載入並跑 240 步 |

### 4.1 CC0 模型的檢查結果（`spring_check`，release 建置）

`spring_check` 讓整個模型左右平移 ±0.3 m、繞 Y 軸轉 ±0.6 弧度擺動 3.6 秒（振幅用正弦窗淡入淡出），再靜止 2.4 秒；以 60 Hz 為基準，另外用 24 Hz、144 Hz 各跑一次比較。

| 模型 | 版本 | spring／關節／碰撞體 | 每步耗時 | 非有限值 | 最後 0.5 秒最大變化 | 24 Hz 與 60 Hz 差（運動中／結束） | 144 Hz 與 60 Hz 差（運動中／結束） |
|---|---|---|---|---|---|---|---|
| `vroid-hairsample-female` | 0.x | 10／46／28 | 6 µs | 0 | 0.0000° | 0.010°／0.000° | 0.000°／0.000° |
| `shapell-vrm1` | 1.0 | 33／65／0 | 7 µs | 0 | 0.0000° | 0.625°／0.000° | 0.018°／0.000° |
| `cool-banana` | 0.x | 沒有彈簧設定 | — | — | — | — | — |

- Shapell 的 13 筆警告都是「頭髮分支共用前幾節」造成的重複關節（見 §3）。
- HairSample 的 10 個 spring 都有 center，整體平移與轉動會被 center 吸收，所以不同更新頻率幾乎沒有差別。
- 24 Hz 在運動中的差距來自「兩次更新之間把姿勢當成線性移動」，是預期內的；靜止後完全一致。

---

## 5. 整合到 yugodo

1. **載入**：yugodo 已經解析 glTF JSON。直接呼叫 `springbone::vrm::from_gltf_json(&json)`，或自己用 glTF 節點建 `Skeleton`（索引維持 glTF 節點索引）。建立 `SpringRunner::new(&skeleton, &setup, StepConfig::default())`。
2. **每幀**：
   1. 套用身體動畫（臉部追蹤、動作），算出每個節點的世界矩陣 `world`。彈簧節點保持動畫給的值即可，它們的旋轉會被覆蓋。
   2. `let poses = runner.update(&world, 這一幀經過的秒數);`
   3. 把每個 `JointPose` 的 `rotation` 寫進該節點的本地旋轉，從最上層的彈簧節點往下重算世界矩陣與蒙皮矩陣（`SpringSolver::world_with_result` 示範了這個計算）。
3. **按鈕與卡片**：「重設飄動」→ `request_reset()`。可放進卡片的參數：物理頻率（`step`，預設 60 Hz）、每幀最多步數、卡頓時保留或丟棄、輸出插值開關。診斷 overlay 讀 `stats()`。
4. **角色瞬間移動**（切換場景、重設位置）時呼叫 `request_reset()`，否則尾端會被甩一大段。
5. **執行緒**：全部是 `&mut self` 的同步計算，沒有全域狀態，可以放在動畫執行緒；每個角色一個 runner。
6. **成本**：release 建置下 46–65 個關節每步約 6–7 µs，60 Hz 時每秒不到 0.5 ms。每步會配置一個節點數長度的暫存陣列；要再省可以改成只處理會用到的節點。

---

## 6. 檔案

| 路徑 | 內容 |
|---|---|
| `src/model.rs` | 輸入資料結構、VRM 0.x 群組展開、1.0 鏈轉換 |
| `src/solver.rs` | 一步的求解、碰撞、`world_with_result` |
| `src/runner.rs` | 固定步長時鐘、姿勢與輸出插值、Reset、統計 |
| `src/vrm.rs` | `.vrm`／`.glb` 的 JSON 讀取（只讀 JSON chunk，所有索引都檢查範圍） |
| `src/bin/spring_check.rs` | 檢查工具；只讀檔，不寫任何檔案 |
| `tests/` | 見 §4 |
