# rig：人形骨骼映射、姿勢套用、飄動與蒙皮矩陣

點子 15「映射與套用」的骨骼部分。純 CPU 的 Rust crate，把「標準姿勢」（相對 T-pose 的人形骨骼旋轉）套到某個 VRM 模型的實際節點上，做身體碰撞（手臂不插進身體與裙子），接著跑飄動（`../springbone`），最後輸出 GPU 蒙皮用的 joint 矩陣。

```
cargo test        # 22 個測試，無警告（clippy 也無警告）
cargo run --release --example collision_check -- <模型.vrm> [動作.vrma]   # 碰撞的量測工具，只輸出到主控台
```

- 依賴：`glam` 0.34.3（和 yugodo、motion、springbone 同版本）、`serde_json`、`springbone`（path 依賴）。
- 測試另外用 `../vrma`（path 依賴，只在 dev-dependencies）讀待機動作。
- 沒有改動 `prototype/motion`、`prototype/yugodo`、`prototype/vrma`、`prototype/springbone`。

---

## 1. 介面

| 型別／函式 | 內容 |
|---|---|
| `HumanoidBone` | VRM 1.0 的 55 根人形骨骼。名稱、順序與 `prototype/motion` 的同名型別完全相同。`name()`、`from_name()`、`from_name_loose()`（不分大小寫，接受 0.x 的拇指名稱）、`parent()`（VRM 1.0 父子表）、`is_required()` |
| `HumanoidPose` | 與 `motion::HumanoidPose` 相同的鏡像結構：每根骨骼一個 `Option<Quat>`（相對 T-pose 的正規化區域旋轉；`None` = 來源沒提到，保持靜止），加上 `hips_position: Option<Vec3>`。`set()` 會正規化，並拒收 NaN 或長度為 0 的值 |
| `BoneMap` | 人形骨骼 → glTF 節點索引。`from_gltf_json` 讀 1.0 的 `VRMC_vrm.humanoid.humanBones`（物件）或 0.x 的 `VRM.humanoid.humanBones`（陣列，`node: -1` 視為未指定）。`overlay(&other)`：other 有的骨骼取代、沒提到的保留（同 Yugo 的 Bone Map Mix）。`set`、`remove`、`bone_of(node)`、`missing_required()` |
| `Rig::from_glb(bytes)` | 從 `.vrm` 建立：骨架、Bone Map、skin（joint 清單與 inverse bind matrices）、飄動設定。0.x 自動設成朝 −Z，1.0 朝 +Z |
| `Rig::new(skeleton, bone_map, facing, springs, skins)` | 由零件建立（測試與自訂模型用） |
| `rig.set_bone_map(map)` | 換 Bone Map（疊加或手動修改之後），重算每根骨骼的靜止資料 |
| `rig.update(&pose, dt) -> FrameTimings` | 一拍：姿勢 → 世界矩陣 → 手臂碰撞修正 → 飄動（前進 `dt` 秒）→ joint 矩陣。回傳各階段花的時間 |
| `rig.apply_pose(&pose)` | 第 1 階段：姿勢套用、正向運動學、手臂碰撞修正（§2.6），不跑飄動 |
| `rig.run_springs(dt)` | 第 2 階段：飄動前進 `dt` 秒、寫入彈簧骨旋轉、再算一次正向運動學。每次 `apply_pose` 之後呼叫一次；沒有新姿勢又呼叫會讓飄動多前進一次。沒有彈簧骨的模型什麼都不做 |
| `rig.update_joint_matrices()` | 第 3 階段：依目前的世界矩陣重算所有 skin 的 joint 矩陣 |
| `FrameTimings { pose, collision, springs, matrices }` | 各階段的 `Duration`（牆鐘時間），`total()` 是四者總和。`pose` 是姿勢套用加正向運動學；`collision` 是手臂修正（關掉時接近 0）；`springs` 包含第二次正向運動學，沒有彈簧骨時接近 0 |
| `CollisionSettings` | 身體碰撞的開關與尺寸，見 §2.6。`CollisionSettings::default()` 是建議值，`CollisionSettings::off()` 全關 |
| `rig.set_collision(s)`、`rig.collision()` | 改／讀碰撞設定。會重建飄動（飄動從下一拍重新開始），因為碰撞體清單變了 |
| `rig.body_capsules()`、`rig.set_body_capsules(v)`、`rig.regenerate_capsules()` | 讀、手動替換、重新產生身體膠囊（`BodyCapsule { part, node, head, tail, radius, from_mesh }`，端點在該節點的 local 空間）。替換後飄動重新開始 |
| `rig.skirt_shell()` | 裙子的靜止外形（`SkirtShell`），手臂修正用；沒有下半身彈簧骨時是 `None` |
| `rig.arm_correction_degrees()` | 上一拍左、右上臂被修正轉了幾度（診斷用） |
| `rig.lower_body_springs()`、`rig.lower_body_spring_segments()` | 含下半身關節的 spring、目前每段（關節、尾端、hit radius），診斷與測試用 |
| `rig.world()` | 每個節點的世界矩陣（模型自己的空間：0.x 朝 −Z） |
| `rig.local_rotations()` | 每個節點的 local 旋轉 |
| `rig.joint_matrices(skin)` | `world[joint] × inverseBind[joint]`，順序就是頂點 `JOINTS_0` 用的索引 |
| `rig.reset_springs()` | 飄動從下一拍的姿勢重新開始（瞬間移動、換動作時用） |
| `rig.hips_rest_height()` | 靜止時 hips 的高度，給 `vrma::Clip::hips_scale` 算動作的位移比例 |
| `rig.to_standard(p)`、`Facing::model_from_standard()` | 模型空間與標準座標（+Z 朝前）之間的轉換 |
| `glb::split`、`glb::skins`、`glb::rest_vertices` | GLB 的 JSON／BIN chunk、skin、靜止姿勢下蒙皮後的頂點位置與主要骨骼（所有位移、長度都檢查範圍） |
| `collision::*` | 膠囊產生、下半身彈簧判定、線段最近點等函式，可以單獨使用 |

**標準座標**：右手座標、+Y 向上、角色面向 +Z、角色的左手在 +X、公尺。和 `prototype/motion`、`prototype/vrma` 相同。

---

## 2. 姿勢套用的算法

### 2.1 一根骨骼

照 three-vrm 的 `VRMHumanoidRig`（normalized bones）。設：

- `q`：標準姿勢裡這根骨骼的旋轉（正規化骨架的 local 旋轉）
- `P`：這個節點**實際父節點**的靜止世界旋轉
- `R`：這個節點的靜止 local 旋轉

則實際節點的 local 旋轉是

```
local = P⁻¹ · q · P · R
```

推導：正規化骨架在 T-pose 時每根骨骼的世界旋轉都是單位旋轉，所以「正規化世界旋轉 N」乘在實際骨骼的靜止世界旋轉前面，就得到實際骨骼該有的世界旋轉；再除掉父節點的世界旋轉，就得到上式。各骨骼的靜止軸向不同（VRM 0.x 原始骨骼常見）也沒關係，因為 `P` 和 `R` 都來自模型自己的靜止姿勢。

`q` 全部是單位旋轉時，`local = R`，也就是靜止姿勢不變。

### 2.2 VRM 0.x 與 1.0 的差異

| | VRM 1.0 | VRM 0.x |
|---|---|---|
| 模型朝向 | +Z（和標準座標相同） | −Z（等於轉了 180° 繞 Y） |
| 處理 | `q` 直接用 | `q' = F · q · F⁻¹`，`F` = 繞 Y 轉 180°；hips 位置同樣乘 `F` |
| 骨骼軸向 | 規格不要求單位旋轉，也用 §2.1 的式子 | 原始骨骼，各骨 rest 軸不同，用 §2.1 的式子 |

輸出的世界矩陣留在模型自己的空間（0.x 仍然朝 −Z），讓繪圖端決定要不要整體轉 180°（yugodo 現在就是在根節點上方套 180°，見 §4）。

### 2.3 模型缺少的骨骼

姿勢有、模型沒有的骨骼（例如沒有 `upperChest` 或 `leftShoulder`），它的旋轉會乘到「模型裡最近的子骨骼」前面：`q_子 = q_缺少 · q_子`，沿 VRM 1.0 父子表往上，一路乘到模型有的祖先為止。這和 `prototype/vrma` README 的建議相同。缺少的骨骼若沒有子骨骼（例如眼睛），旋轉就不會用到。

### 2.4 hips 位置

`hips_position` 是標準座標裡、目標模型尺寸的位置（公尺）。實際寫入的是 `hips 父節點的靜止世界矩陣⁻¹ × (F ×) 位置`。不同身高的換算由呼叫端負責；VRMA 動作用 `clip.hips_scale(rig.hips_rest_height())`。

### 2.5 每拍順序（`update`）

1. 所有節點回到靜止 TRS，套用姿勢（§2.1–2.4）。
2. 正向運動學算出每個節點的世界矩陣（節點依深度排序，父節點先算）。
3. 手臂碰撞修正（§2.6），每次修正後重算正向運動學。
4. 飄動：把這組世界矩陣交給 `springbone::SpringRunner::update(world, dt)`（固定 1/60 秒步長、插值），把回傳的 local 旋轉寫進彈簧骨，再算一次正向運動學。
5. 每個 skin：`joint 矩陣 = world[joint] × inverseBind[joint]`。

非人形、非彈簧的節點保持靜止 TRS。

### 2.6 身體碰撞

待機動作的手臂下垂到身體兩側，加上骨架與體型不同，手會插進臀部、大腿或裙子。做法分三部分。

**身體膠囊**（`collision::body_capsules`，載入時產生一次）

| 部位 | 掛在 | 線段 |
|---|---|---|
| 骨盆 `Pelvis` | hips | 左大腿根 → 右大腿根 |
| 腹 `Abdomen` | spine | spine → chest（沒有 chest 時到 neck） |
| 胸 `Chest` | chest（或 upperChest） | chest → neck |
| 大腿、小腿 | upperLeg、lowerLeg | 膝、腳踝 |
| 上臂、前臂 | upperArm、lowerArm | 肘、手腕 |
| 手 `Hand` | hand | 手腕沿前臂方向延伸到最遠的手或手指頂點 |

- **半徑**：用靜止姿勢蒙皮後的頂點。取「主要權重在這根骨頭上、而且投影落在線段中間 80%」的頂點，算它們到線段距離的**中位數**。頂點不到 8 個時改用骨長估計（例如大腿 = 長度 × 0.16，軀幹 = 肩寬 × 0.35–0.4），並夾在 1.5–35 cm。`from_mesh` 記錄是哪一種。
- **調整**：`radius_scale` 整體放大縮小；要逐一修改時用 `set_body_capsules`。

**飄動與身體**（`springs_with_hands`、`springs_with_body`）

- **哪些關節算下半身**：從關節往上找，第一個遇到的人形骨骼是 hips、spine、大腿或小腿，就是下半身關節（裙片、外套下擺、腰帶）。判斷以關節為單位。VRM 0.x 的一個骨群組可能同時包含裙片和手臂上的鏈；這種 spring 會被拆成「下半身」與「其他」兩個 spring，設定相同。拆開不改變物理，因為 spring 只是關節的分組。
- `springs_with_hands`（預設**開**）：下半身關節加上兩邊前臂與手的膠囊當碰撞體，手會把裙子推開。上臂不加，以免碰到垂在肩上的頭髮或袖子；頭髮等其他 spring 不受影響。
- `springs_with_body`（預設**關**）：再加上軀幹與腿的膠囊。實測會把裙子整個往外撐，Shapell 的裙子因此和手更貼近（手與裙子的距離 −4.8 cm），彈簧骨每拍最多跳 12°，飄動的時間也變成約三倍。VRM 檔本身通常已經有腿部碰撞體，所以預設關閉。

**手臂修正**（`arm_correction` 預設開、`arm_outside_skirt` 預設開、`clearance` 預設 2.5 cm）

- **要避開的東西**：每拍套完姿勢後，檢查前臂與手的膠囊。
  - 和軀幹、腿的膠囊之間至少要留 `兩者半徑 + clearance`。
  - 和裙子的靜止外形（`SkirtShell`，見下面）的距離也要夠。
- **推的方向**：有重疊時，取最深的一點，沿**身體縱軸（通過 hips 的垂直軸）向外的水平方向**推開，再以肩膀為軸轉動上臂，讓這一點往外移。
  - 不用膠囊表面的法線，是因為手在大腿內側時法線會指向內側或前方，前後方向就會不確定，手臂會突然跳到前面。
  - 每拍最多 4 輪，每輪重算正向運動學。
- **裙子的靜止外形**：所有下半身關節的關節點、中點、尾端（靜止姿勢，存在 hips 的 local 空間）。手臂上的每個取樣點，要求它離縱軸的水平距離至少達到

  ```
  max over 取樣點 s ( s 的水平距離 + s 的 hit radius + 探測點半徑 + clearance − 1.0 × 與 s 的距離 )
  ```

  距離是沿圓柱面量的（高度差與弧長）。後面的減項讓要求隨距離平滑遞減，在裙襬下方自然消失，所以修正對姿勢是連續的，不會跳。
- **連續性**：修正量是姿勢的連續函數。待機中每拍修正角度的變化最多 0.3°（見 §3）。唯一不連續的情況，是原始姿勢把手放在身體的中心縱軸上（手臂穿過身體正中央）。那裡沒有唯一的「往外」方向，手稍微往前或往後，被推出去的方向就不同。

**沒有網格的模型**（`Rig::new`）用骨長估計的半徑，其餘相同。

---

## 3. 測試

| 檔案 | 內容 |
|---|---|
| `tests/synthetic.rs` | 手工骨架，每個節點故意給奇怪的靜止旋轉，朝 +Z 與 −Z 各測一次：T-pose 輸入完全等於靜止姿勢；`leftUpperArm` 繞 Z 轉 −90° 手臂朝下、子骨骼跟著；`leftLowerArm` 繞 Y 轉 −90° 前臂朝前（+Z）；模型沒有肩膀時，肩膀 30° 加上臂 60° 合起來朝下；hips 旋轉 90° 與 hips 位置；Bone Map 疊加、刪除、反查、缺少必要骨骼；兩種版本的 humanBones 讀取（1.0 名稱照原樣，只有 0.x 才改拇指名稱）；NaN 或長度為 0 的旋轉被拒收 |
| `tests/models.rs` | `../yugodo/models/` 的三個 CC0 檔（`HairSample_Female` 0.x、`24_CoolBanana` 0.x、`shapell` 1.0；不存在時跳過），見下面的清單 |
| `tests/collision.rs` | 身體碰撞，見 §3.1 |

`tests/models.rs` 的內容（以下的「待機動作」檢查也套用到工作室角色，見最後一項）：

- Bone Map 齊全、skin 讀得到。
- T-pose 輸入時所有世界矩陣等於靜止姿勢（誤差小於 1e−4）；標準座標下左臂朝 +X、頭在 hips 上方、左腿在 +X 側。
- 靜止時 joint 矩陣接近單位矩陣：兩個 0.x 檔完全一致。Shapell 的四肢與手指綁定時的姿勢和節點靜止姿勢最多差 6.9°（左腳趾）、6 cm，這是檔案本身的特性，joint 矩陣會把它補回來，所以只用寬鬆的上限檢查。
- 左右上臂各轉 90° 後朝下：方向等於「靜止方向轉 90°」（誤差小於 0.01°），而且 y 小於 −0.95。這一項只測姿勢套用，所以關掉碰撞（HairSample 的手臂垂直時會碰到臀部，修正會把它推開）。
- hips 位置準確放到標準座標的指定點。
- **待機動作**：`../motion-assets/chatvrm-idle-loop/idle_loop.vrma` 整段 10.4 秒、每秒 30 拍套到三個模型上（含飄動），檢查每一拍：
  - 世界矩陣與 joint 矩陣都是有限值。
  - 兩臂朝下（y 小於 −0.8）而且在正確的一側，身體直立（hips 到頭和 +Y 夾角小於 15°）。
  - 相鄰兩拍任一人形骨骼的世界旋轉變化（判斷有沒有翻轉）：HairSample 0.51°，其他 0.40°，上限 5°。
  - 彈簧骨在第一秒之後（先讓它下垂到位）相鄰兩拍的世界旋轉變化：HairSample 4.10°、CoolBanana 0°（沒有彈簧骨）、Shapell 0.63°，上限 10°。
  - 同一拍的左上臂方向，0.x 模型與 1.0 模型最多差 **5.2°**（兩者的體型與靜止手臂角度不同，碰撞修正的量也不同）。
- **分開呼叫等於 `update`**：`apply_pose` → `run_springs` → `update_joint_matrices` 與 `update` 跑 60 拍，世界矩陣與 joint 矩陣逐位元相同。
- **工作室角色**：`../yugodo/models/private/` 裡的每個 `.vrm`（git 忽略的資料夾）用同一組待機動作檢查整段 10.4 秒（Bone Map 齊全、有限值、兩臂朝下、直立、人形骨骼與彈簧骨不跳動）。資料夾不存在或沒有檔案時印出 `SKIP` 並通過。測試訊息只寫「private model N」，不輸出檔名或角色資料；2026-11-23 跑過一次，全部通過。

### 3.1 身體碰撞（`tests/collision.rs`）

待機循環整段（10.4 秒、每秒 30 拍、含飄動），每一拍量：

- **手與身體**：前臂、手的膠囊與軀幹、腿的膠囊之間的最小距離（扣掉兩者半徑）。
- **手與裙子**：前臂、手的膠囊與下半身彈簧骨每個尾端之間的最小距離（扣掉膠囊半徑與該關節的 hit radius）。
- 修正角度、相鄰兩拍修正角度的變化、彈簧骨相鄰兩拍的轉動（第一秒之後）。

預設設定下必須：兩個距離都大於 0、修正角度小於 30°、每拍變化小於 1°、彈簧骨每拍小於 10°、全部是有限值；關掉時修正必須是 0。

| 模型 | 關閉：手與身體 | 關閉：手與裙子 | 預設：手與身體 | 預設：手與裙子 | 最大修正 | 每拍修正變化 | 彈簧骨每拍 |
|---|---:|---:|---:|---:|---:|---:|---:|
| HairSample（0.x） | −3.4 cm | +1.8 cm | +4.7 cm | +0.85 cm | 14.1° | 0.30° | 4.1° |
| CoolBanana（0.x，沒有彈簧骨） | −2.7 cm | — | +2.5 cm | — | 7.6° | 0.05° | 0° |
| Shapell（1.0） | −6.6 cm | −4.3 cm | +2.5 cm | +2.1 cm | 16.0° | 0.08° | 0.63° |
| 工作室角色 | 穿入 | 穿入 | 通過 | 通過 | 小於 30° | 小於 1° | 小於 10° |

- 工作室角色的實際數字只在本機主控台顯示，不寫進這個檔案。
- HairSample 的「關閉：手與裙子」是正數，但那是手在裙子**裡面**、離內側還有距離。修正把手移到裙子外面。

其他項目：

- 沒有網格時由骨長估計出全部 13 個膠囊，半徑在範圍內。
- 混合 spring 會被拆開：只有裙片那一半拿到碰撞體（預設是兩邊前臂與手，共 4 個），袖子那一半沒有；關閉時 VRM 原本的設定完全不變。
- **連續性**：手工骨架上，左上臂每次 0.5°：
  - 從水平下 40° 一路放到超過垂直 10°（插進臀部）；
  - 再往前擺到 60°；
  - 再往後擺到 −60°。

  相鄰兩個姿勢之間手的位移都小於 2 cm（不修正時約 4 mm），手和身體膠囊始終不重疊，而且確實有超過 20 個姿勢被修正。
- 各開關確實關掉修正；`FrameTimings::total()` 等於四段之和。
- 線段最近點的計算。

### 3.2 時間成本（release 建置，每拍）

| 模型 | 關閉碰撞：整拍 | 預設：整拍 | 其中手臂修正 | 載入（`from_glb`，含讀頂點） |
|---|---:|---:|---:|---:|
| HairSample | 19 µs | 41 µs | 21 µs | 3.0 ms |
| CoolBanana | 1 µs | 5 µs | 4 µs | 0.5 ms |
| Shapell | 21 µs | 76 µs | 52 µs | 2.3 ms |
| 工作室角色 | 與上列同一量級（數字只在本機主控台顯示） | | | |

- 手臂修正的成本主要來自裙子外形的取樣點數（Shapell 有 22 個下半身 spring）。
- 手的碰撞體讓飄動多花幾 µs。
- 60 fps 時最多約 0.08 ms／拍。

---

## 4. 接進 yugodo 要改的地方

yugodo 現在在 `model.rs` 載入時算一次 joint 調色盤（`palette`）：`world_matrices(root, root_transform)` 加上 `joint 世界 × inverse bind`，0.x 模型的 `root_transform` 是繞 Y 轉 180°，之後調色盤上傳 GPU 就不再變動。要讓角色動起來：

1. **載入**：在讀模型時另外建立 `rig::Rig::from_glb(&bytes)`，和 `Model` 放在一起（每個角色一個）。yugodo 自己的 glTF 解析可以保留，兩邊用同一組 glTF 節點索引與 skin 順序，不需要互相轉換。
2. **調色盤的排列**：yugodo 的 `palette` 依 skin 順序串接（`skin_offsets`），未蒙皮但掛在節點上的 mesh 各佔一格（該節點的世界矩陣）。每一拍照同樣的排列重填：
   - skin `i` 的區段 = `root_transform × rig.joint_matrices(i)[k]`
   - 節點 mesh 的那一格 = `root_transform × rig.world()[node]`
   - `root_transform`（0.x 的 180°）由 yugodo 繼續負責；rig 的輸出不含它。
3. **GPU**：`render.rs` 的調色盤 buffer 要加 `COPY_DST` usage，每拍用 `queue.write_buffer` 上傳。其他的 bind group、shader 不用改（shader 已經是 `Σ weight × palette[joint] × position`）。
4. **每拍呼叫**：`let t = rig.update(&pose, dt);`，效能 overlay 可以直接顯示 `t.pose`、`t.collision`、`t.springs`、`t.matrices`。需要在中間插入別的處理時，改成依序呼叫 `apply_pose`、`run_springs`、`update_joint_matrices`（不要先 `apply_pose` 再 `update`，那樣姿勢會算兩次）。`pose` 來源：
   - VRMA 待機動作：用 `vrma::Clip::sample` 轉成 `HumanoidPose`（`tests/models.rs` 有完整的轉換範例，十幾行）。
   - 動作捕捉：`prototype/motion` 的 `HumanoidPose`。兩邊的骨骼名稱、順序、意義相同，可以逐根複製；之後也可以讓 rig 直接改用 motion 的型別。
5. **UI**：
   - 「重設飄動」→ `rig.reset_springs()`。
   - Bone Map 編輯 → 改完呼叫 `rig.set_bone_map(map)`（身體膠囊會跟著重新產生）。
   - 診斷 overlay 讀 `rig.springs().map(|s| s.stats())`。
   - 碰撞的開關與尺寸 → `rig.set_collision(CollisionSettings { .. })`。建議放在卡片上的有：總開關、手臂修正、手推裙子、裙子外形、`clearance`、`radius_scale`。改了會讓飄動重新開始。
6. **CPU 蒙皮的情況**：如果繪圖端改成 CPU 蒙皮，用法相同，只是在 CPU 上乘調色盤。
7. **成本**：一拍的工作量是「節點數 × 幾次 4×4 矩陣運算」加上飄動。測試裡三個模型的 10 秒待機動作（含飄動，每秒 30 拍）在 release 建置下合計約 30 ms，也就是每拍不到 0.1 ms。

---

## 5. 介面變更紀錄

- **2026-11-23**：`update` 由不回傳值改成回傳 `FrameTimings`（不用回傳值的呼叫端不必改）。新增 `run_springs(dt)`、`update_joint_matrices()`（原本是內部函式）與 `FrameTimings`。既有函式的行為不變。
- **2026-11-23（身體碰撞）**：
  - **預設開啟**：`apply_pose` 與 `update` 會修正手臂；下半身彈簧骨多了手的碰撞體。要完全回到之前的行為，呼叫 `rig.set_collision(CollisionSettings::off())`。
  - **`FrameTimings` 多一個欄位 `collision`**：直接建構這個 struct 的程式要補上這個欄位；只讀欄位或用 `total()` 的程式不用改。
  - **新增**：`CollisionSettings`、`BodyCapsule`、`BodyPart`、`SkirtShell`、`PlacedShell`、`collision` 模組、`glb::rest_vertices`，以及 Rig 的 `set_collision`、`collision`、`body_capsules`、`set_body_capsules`、`regenerate_capsules`、`skirt_shell`、`arm_correction_degrees`、`lower_body_springs`、`lower_body_spring_segments`。
  - **載入**：`from_glb` 會多讀一次網格頂點（CC0 模型 0.5–3 ms）。

## 6. 限制與待確認

- 非人形、非彈簧的節點固定在靜止 TRS。之後如果要播「含非人形節點動畫」的 glTF 動作，需要另外加一層。
- 表情、視線（lookAt、眼骨）不在這個 crate；VRMA 的 `look_at` 沒有使用。
- 縮放：姿勢只動旋轉與 hips 位移，不處理骨骼縮放動畫。
- 飄動碰撞體半徑等限制見 `../springbone/README.md` §3。
- 身體碰撞是近似：
  - 膠囊是圓的，軀幹的橫切面其實是扁的。
  - 裙子外形用的是靜止姿勢與關節點，不是網格，所以關節之間的布料仍可能被手指碰到。
  - 「手與裙子」的測試量的是關節尾端，不是裙子網格。
  - 「手在身體中心縱軸上」那類姿勢的推出方向不連續（§2.6）。
- 手臂修正只轉上臂（肩膀），不彎手肘、不動手腕；手放在大腿上方這類主要是上下重疊的姿勢，水平推開的效果有限。
- 只修正手臂；腿與腿、頭髮與身體的穿透不在這次範圍。
