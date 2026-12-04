# connect-motion：標準動作資料

點子 15 的核心：**所有來源先轉成 VRM 標準資料，再映射到角色。** iFacialMocap、VMC，之後的 webcam 身體追蹤，都先變成同一種 `MotionFrame`；濾波、混合、部位遮罩都在標準資料上做，不需要知道資料從哪裡來；最後才由「映射到角色」那一步處理各個模型自己的骨架。

這是獨立的 crate（`Cargo.toml` 有空的 `[workspace]`），不依賴 `prototype/src` 和 `prototype/yugodo`。數學用 `glam` 0.34.3，跟 yugodo 同一個版本。

```powershell
cd prototype\motion
cargo test
```

目前 64 個測試全過，`cargo test`、`cargo clippy --all-targets --features udp` 都沒有警告。

## 檔案

| 檔案 | 內容 |
|---|---|
| `src/lib.rs` | `MotionFrame`（時間戳＋姿勢＋表情） |
| `src/humanoid.rs` | `HumanoidBone`（VRM 1.0 的 55 根人形骨骼）、`BodyPart`、`HumanoidPose` |
| `src/expression.rs` | `VrmExpression`（18 個 VRM 預設表情）、`ArkitBlendShape`（52 個 ARKit 名稱）、`ExpressionKey`、`Expressions` |
| `src/coords.rs` | 座標轉換、最短弧旋轉工具 |
| `src/ifacialmocap.rs` | iFacialMocap 文字格式 → 標準資料 |
| `src/osc.rs` | OSC 1.0 封包解析與編碼（純函式） |
| `src/vmc.rs` | VMC 訊息 → 標準資料、`VmcReceiver`（只吃位元組，沒有 socket）；`face_frame` 只取表情與頭、頸、眼 |
| `src/rhylive.rs` | RhyLive（iPhone）的 OSC `/Face` 52 個 ARKit 值 → 標準資料 |
| `src/openseeface.rs` | OpenSeeFace 的二進位封包 → 標準資料（眨眼、嘴、頭部旋轉） |
| `src/one_euro.rs` | One Euro 濾波（旋轉、位置、單一數值、整個 frame） |
| `src/spring.rs` | 臨界阻尼彈簧（旋轉、位置），每畫一張就走一步，給 VMC 這類已經平滑過、但到達間隔不平均的資料用；從 Yugo 的 `motion_processing.py` 移植 |
| `examples/vmc_smoothing_compare.rs` | 用錄下來的 VMC 封包比較「每包 One Euro」和「每張畫面彈簧」在 60 Hz 畫面上的停住比例與跳動 |
| `src/mix.rs` | 依權重混合、部位遮罩 `BodyMask` |
| `src/json.rs` | 輕量 JSON 讀取、GLB（`.vrm`）的 JSON 區塊 |
| `src/expression_map.rs` | Expression Map：標準表情 → 角色的 morph target 權重 |
| `src/continuity.rs` | 消失骨頭的保持與回中性、重新出現時的 Hermite 過渡 |
| `src/udp.rs` | VMC 的 UDP 接收，只綁 127.0.0.1；在 `udp` feature 後面，預設不編進來 |
| `LICENSE-RGBMOCAP.txt` | `one_euro.rs`、`continuity.rs` 的來源與授權（MIT） |

## 型別

### `MotionFrame`

| 欄位 | 型別 | 說明 |
|---|---|---|
| `timestamp` | `f64` 秒 | 來源自己的單調時鐘，只用到差值（濾波用） |
| `pose` | `HumanoidPose` | 骨骼旋轉 |
| `expressions` | `Expressions` | 表情權重 |

`mirrored()` 回傳鏡像版本（左右互換）。

### `HumanoidPose`

- 每根 `HumanoidBone` 一個 `Option<Quat>`：**相對 T-pose 的旋轉**，也就是 VRM 1.0「正規化人形骨架」（normalized humanoid）的 local rotation。正規化骨架在 T-pose 時每根骨頭都是單位旋轉、軸跟標準座標對齊，所以這個旋轉跟任何特定模型的骨架無關。
- `None` 表示「來源沒提到這根骨頭」，跟單位旋轉（「維持 T-pose」）不同；混合時靠這個區別才不會把沒追蹤到的部位拉回 T-pose。
- `set()` 會正規化四元數，拒收 NaN、無限大、長度接近 0 的值（回傳 `false`、骨頭保持不變）。
- `hips_position: Option<Vec3>`：hips 在來源模型空間的位置（公尺，地板 y = 0）。不同身高的角色怎麼縮放是映射那一步的事。

骨頭名稱用 VRM 1.0 規格的寫法（`hips`、`leftUpperArm`、`rightIndexDistal`…）。`HumanoidBone::from_name_loose()` 不分大小寫，也接受 VRM 0.x／Unity 的拇指名稱：

| VRM 0.x／Unity | VRM 1.0 |
|---|---|
| `ThumbProximal` | `ThumbMetacarpal` |
| `ThumbIntermediate` | `ThumbProximal` |
| `ThumbDistal` | `ThumbDistal` |

### `BodyPart`（部位）

| 部位 | 骨頭 |
|---|---|
| `Body` | hips、spine、chest、upperChest（以及 hips 位置） |
| `Head` | neck、head、leftEye、rightEye、jaw（以及表情，見「混合」） |
| `Arms` | 左右 shoulder、upperArm、lowerArm、hand |
| `Legs` | 左右 upperLeg、lowerLeg、foot、toes |
| `Fingers` | 左右五指共 30 根 |

### `Expressions`

`ExpressionKey` → 權重，權重一律夾在 0..=1，NaN 不收。`ExpressionKey` 有三種：

- `Vrm(VrmExpression)`：VRM 1.0 預設表情 `happy angry sad relaxed surprised aa ih ou ee oh blink blinkLeft blinkRight lookUp lookDown lookLeft lookRight neutral`；
- `Arkit(ArkitBlendShape)`：ARKit 的 52 個名稱（`eyeBlinkLeft`…`tongueOut`），Left／Right 是被追蹤者自己的左右；
- `Custom(String)`：兩者都不是的名稱（模型自訂表情），原樣保留。

`ExpressionKey::from_name_loose()` 依序比對：VRM 預設（含 0.x 名稱）→ ARKit（含各種寫法）→ 自訂。

## 轉換規則

### 座標約定

**標準座標 = VRM 1.0／glTF**：右手系、+Y 向上、角色面向 +Z、角色的左手在 +X、單位公尺。

Unity（VMC 和 iFacialMocap 的數值都是 Unity 慣例）是左手系、+Y 向上，人形一樣面向 +Z，但右手在 +X。兩者只差 X 軸翻轉，跟 UniVRM 對 VRM 1.0 的轉換、以及 Yugo 進 Blender 前的轉換一致：

- 位置 `(x, y, z)` → `(-x, y, z)`
- 四元數 `(x, y, z, w)` → `(x, -y, -z, w)`

角色自己的左右鏡像也是同一個運算（對 YZ 平面反射），所以 `mirror_position`／`mirror_rotation` 共用。測試 `conversion_commutes_with_rotating` 驗證「在 Unity 裡旋轉再轉換」等於「轉換後再旋轉」。

### iFacialMocap → 標準資料（`ifacialmocap.rs`）

一格的格式：`eyeBlink_L-5|jawOpen-2|...|=head#rx,ry,rz,px,py,pz|rightEye#x,y,z|leftEye#x,y,z|`。

| 來源 | 標準資料 |
|---|---|
| `name-值`（v1）或 `name&值`（v2），0..100 | 名稱轉 ARKit（`eyeBlink_L` → `eyeBlinkLeft`，`_L`／`_R` → `Left`／`Right`），值 ÷ 100 再夾到 0..=1；不是 ARKit 的名稱保留成自訂表情 |
| `=head#rx,ry,rz,…` 角度 | `head` 骨頭：Unity 的 Euler 順序（先 Z、再 X、再 Y，即 `Quaternion.Euler`）組成旋轉，再從 Unity 轉成標準座標 |
| `rightEye#x,y,z`、`leftEye#x,y,z` | `rightEye`、`leftEye` 骨頭，轉法同上 |
| head 的位置 px,py,pz | 不使用 |

- 鏡像選項（`Options { mirror: true }`）：左右表情互換、左右眼互換，yaw 與 roll 變號、pitch 不變。這跟 Yugo 的做法一致。
- 解析不會 panic；解不出來的欄位跳過。
- `parse_recording()` 讀錄製檔（每行一格、`#` 開頭是註解、依指定 FPS 給時間戳）。測試用 `prototype/samples/generated/synthetic-face-30s.txt`（1800 格、60 FPS）：每格都有 52 個 ARKit 表情、頭和雙眼；頭有動作但不會轉到不合理的角度；鏡像後左眼眨眼變成右眼眨眼。

### VMC → 標準資料（`osc.rs`、`vmc.rs`）

規格：<https://protocol.vmc.info/english.html>（MIT）。OSC over UDP。

| 位址 | 參數 | 處理 |
|---|---|---|
| `/VMC/Ext/Bone/Pos` | `s` Unity `HumanBodyBones` 名稱、`f` px py pz、`f` qx qy qz qw | 名稱轉 VRM 1.0 骨頭（拇指照上表改名，`LastBone` 與不認得的名稱忽略），旋轉轉成標準座標 |
| `/VMC/Ext/Root/Pos` | `s` "root"、7 個 `f`（多的忽略） | 併進 hips：hips 旋轉 = root × hips，hips 位置 = root 位置 + root × hips 位置 |
| `/VMC/Ext/Blend/Val` | `s` 名稱、`f` 值 | 先暫存；VRM 0.x 名稱轉 1.0（`Joy→happy`、`Sorrow→sad`、`Fun→relaxed`、`A/I/U/E/O→aa/ih/ou/ee/oh`、`Blink_L/R→blinkLeft/Right`），ARKit 名稱轉 ARKit，其餘自訂 |
| `/VMC/Ext/Blend/Apply` | 無 | 暫存的這一輪整批生效，取代上一輪 |
| `/VMC/Ext/OK` | `i` loaded | 記錄送出端是否載入模型 |
| `/VMC/Ext/T` | `f` time | 記錄送出端時間 |

- 照規格：不認得的位址、多出來的參數忽略；參數不夠或型別不對，那一則訊息丟掉。
- 其他骨頭的位置不使用（用角色自己的骨長）。
- `osc::decode_packet()` 是純函式：輸入一個 datagram 的位元組，輸出展平的訊息列表；支援 bundle（巢狀最多 8 層）與 OSC 1.0 全部型別標記。測試包含逐位元組手寫的封包，以及各種截斷、錯誤封包（只回錯誤、不 panic）。
- `VmcReceiver` 只吃位元組（`feed_packet`），保留每根骨頭最新的值，`frame(timestamp)` 輸出標準資料。
- **UDP**：`udp.rs` 的 `VmcUdpReceiver::bind_localhost(port)` 只綁 `127.0.0.1`、非阻塞、只收 loopback 來的封包。`bind(Listen::LocalNetwork, port)` 綁 `0.0.0.0`，讓區域網路裡別台裝置送來：會對外開埠、Windows 防火牆第一次會詢問，只能在使用者打開開關並按「連線」後才呼叫。它記錄封包數、上一個送出端與時間，給診斷用。在 `udp` feature 後面，預設不編譯；這個 crate 裡沒有任何地方會自動開埠，測試也不開埠。
- **診斷**：`VmcReceiver::stats`（`VmcStats`）記下最近的 OSC 位址（不管認不認得，最多 12 個）、每個收到的 `Blend/Val` 名稱與它變成什麼（`matched()` 是 VRM 預設或 ARKit，`unknown()` 是自訂名稱）；`has_bone` 說有沒有收到某根骨頭。ARKit 名稱不分大小寫，camelCase（`eyeBlinkLeft`）、PascalCase（`EyeBlinkLeft`）、iFacialMocap 的 `_L`／`_R` 都認得。`/VMCFacial/Ping`（VMCFacial iPhone app 找電腦時送的）只計數在 `pings`，不列進位址；`applies` 是收到幾次 `Blend/Apply`（完整的一格）。
- **VMCFacial**（iPhone ARKit app，送出端的程式碼確認過的格式）：每格 `/VMC/Ext/OK`、`/VMC/Ext/T`、Head／LeftEye／RightEye 三根骨頭（沒有 Neck、Root；ARKit 的 `(x, y, z, w)` 送成 Unity 的 `(x, -y, -z, w)`，經 `unity_rotation` 剛好轉回 ARKit 的旋轉，因為 ARKit 臉部座標就是標準座標）、52 個 PascalCase perfect sync 名稱（「VRM Basic」模式是 `Blink_L/R`、`A/I/U/E/O`、`Joy`，「Both」兩組都送），最後一個 `Blend/Apply`；一格拆成約 3 個 1200 bytes 以內的 bundle。值在 `Apply` 才生效，所以拆包不會閃。測試 `vmcfacial_frames_apply_whole_never_partial` 照這個格式組封包。

### RhyLive → 標準資料（`rhylive.rs`）

- OSC over UDP，手機送到電腦；埠在 RhyLive 的設定裡改，沒有公開的預設值。
- `/Face` 帶 52 個 `f`，順序是 ARKit 名稱依字母排序（`browDownLeft`、`browDownRight`、`browInnerUp`…`tongueOut`），值夾到 0..=1。來源是第三方接收程式（RE4R-RhyLive-Face 的 `receiver.c`），不是官方文件。
- bundle 裡有多個 `/Face` 時用最後一個。其他位址不猜，記在 `unknown_addresses`（最多 16 個），讓卡片顯示實機到底送了什麼（Warudo 說 RhyLive 也送頭部旋轉）。

### OpenSeeFace → 標準資料（`openseeface.rs`）

- `facetracker` 預設送到 `127.0.0.1:11573`。每張臉 1785 bytes、本機位元組順序（little-endian），一個 datagram 可以有好幾張臉，用第一張 `success` 的。欄位順序照 `facetracker.py` 與 `Unity/OpenSee.cs`。
- 頭：Euler 角照 `OpenSee.cs` 轉成 Unity 角度（y 變號、`z - 90`、`-(x + 180)`），再轉標準座標；正對鏡頭是單位旋轉。左右方向沒有一手資料確認，方向反了用卡片的鏡像。
- 表情：`blinkRight/Left` = 1 − 眼睛張開（右眼在前，是本人的右眼），`aa` = `mouth_open` × 2.5、`ee` = `mouth_wide` × 2.0（夾到 0..1，倍數是估的）。OpenSeeFace 沒有 ARKit。
- `encode_face` 照 `facetracker.py` 的格式產生封包，給測試用。

## 處理

### One Euro 濾波（`one_euro.rs`）

從 Yugo 的 `addons/yugo/node/one_euro.py` 移植；那份程式改編自 RGB MoCap 的 `mocap/pear/temporal_filter.py`（MIT，聲明在 `LICENSE-RGBMOCAP.txt`，發布時要一起帶著）。

- 一個 `smooth`（0..=1）控制全部：0 = 關閉、直接通過；0.5 = RGB MoCap 預設強度。內部換算成 `(min_cutoff, beta, max_cutoff)` = `(1.2, 0.65, 8.0) ÷ 2^((強度 − 50) / 25)`，強度 = 1 + 99 × smooth。
- 旋轉：速度是父座標系的角速度，輸出沿最短弧往輸入移動，四元數分量從不直接平均；`q` 和 `-q` 視為同一個旋轉。
- 位置、表情權重：一般的 One Euro。
- 時間差取自 frame 的時間戳；相隔超過 0.25 秒或時間倒退就從輸入重新開始；時間差為 0 就維持上一個輸出。
- `FrameFilter` 每根骨頭、hips 位置、每個表情各自一個濾波器；某個通道從資料裡消失就重置，回來時從新的輸入開始，不會從舊值慢慢滑過去。

### 混合與部位遮罩（`mix.rs`）

- `BodyMask`：五個部位各一個 0..=1 權重（`all()`、`none()`、`only(&[...])`、`set()`）。
- `mix_pose(lower, upper, factor, mask)`：`upper` 有的骨頭，有效權重 = `factor` × 該骨頭部位的遮罩權重，從 `lower` 沿最短弧轉向 `upper`（`lower` 沒有這根骨頭就從 T-pose 開始）；只有 `lower` 有的骨頭原樣保留。hips 位置用 `Body` 權重線性混合；`lower` 沒有 hips 位置時，權重大於 0 就直接用 `upper` 的。
- `mix_expressions(lower, upper, factor)`：`upper` 有的鍵算 `lower + (upper − lower) × factor`（`lower` 沒有算 0）；只有 `lower` 有的鍵保留。
- `mix_frames()`：姿勢用 `mix_pose`，表情用 `factor × Head 權重`，時間戳取兩者較晚的。
- `apply_mask(pose, mask)`：權重 0 的部位整個移除、1 保留、中間值從 T-pose 轉一部分過去；`Body` 為 0 時移除 hips 位置。

典型用法：VMC 給身體（遮罩 Body＋Arms＋Legs＋Fingers），iFacialMocap 給頭和臉（遮罩 Head），依序 `mix_frames` 疊上去。

### 連續性：遮擋保持與重新出現（`continuity.rs`）

接在濾波之後，處理「骨頭這一格沒有資料」的情況（例如手出了畫面、可見度太低）。`Continuity::update` 每格對每根骨頭：

- **有資料、上一格也有**：直接通過（正在進行的過渡繼續衰減）。
- **有資料、上一格沒有**（重新出現）：記下「上一個輸出與新值的差」與上一個輸出的角速度，用三次 Hermite 曲線 `h0 = 2t³ − 3t² + 1`、`h1 = t³ − 2t² + t` 在 `blend_time`（預設 0.16 s）內衰減到 0。重新出現的第一格輸出等於上一個輸出，之後平順地接到新值。這段移植自 RGB MoCap `mocap/pear/foot_lock.py` 的 `Contact.update`（L35–42，commit `7c5fea2`，MIT），原本用在腳的鎖定與放開。
- **沒有資料**：先保持最後的輸出 `hold_time`（0.15 s），再在 `return_time`（0.4 s）內以 smoothstep 轉到 `neutral` 姿勢；`Occlusion::Hold` 則一直保持。`neutral` 沒有的骨頭也一直保持。預設的 `relaxed_neutral()` 是上臂下垂 70°、前臂微彎、其他為 T-pose。
- 從沒出現過的骨頭不輸出；時間差超過 0.25 s 或倒退就全部重來。
- 旋轉的差用左乘的旋轉向量表示（`out = exp(offset) · target`），和 One Euro 的角速度同一個座標系；hips 位置與表情原樣通過。

用法：`FrameFilter` 之後接 `Continuity`（`prototype/body` 就是這樣接的）。

## 映射：表情（`expression_map.rs`）

「映射到角色」的表情部分：輸入標準 `Expressions`（VRM 預設名稱＋ARKit 名稱），輸出角色每個 mesh 每個 morph target 的最終權重（`MorphWeights`，鍵是 `(mesh 索引, target 索引)`）。

### 從 VRM 檔讀出對照表

`ExpressionMap::from_vrm_bytes(&bytes)` 讀 `.vrm`／`.glb`（或 glTF JSON 文字），回傳對照表、VRM 版本、讀取報告。JSON 用 `json.rs` 自己讀，不依賴 yugodo；輸入當成不可信任的資料（巢狀深度、GLB 區塊長度都有檢查，壞資料只回錯誤）。兩種版本都有時以 1.0 為準。

| | VRM 0.x | VRM 1.0 |
|---|---|---|
| 位置 | `extensions.VRM.blendShapeMaster.blendShapeGroups[]` | `extensions.VRMC_vrm.expressions.preset`／`.custom` |
| 對應的標準表情 | `presetName` 不是 `unknown` 時用它（`joy`→`happy`、`a`→`aa`、`blink_l`→`blinkLeft`…）；否則用 `name` | preset 用名稱；custom 用名稱 |
| morph target 綁定 | `binds[] {mesh, index, weight 0..100}`，權重 ÷ 100 | `morphTargetBinds[] {node, index, weight 0..1}`，node 換成它的 mesh |
| isBinary | 有 | 有 |
| override | 沒有（0.x 規格沒有） | `overrideBlink`／`overrideLookAt`／`overrideMouth`：`none`／`block`／`blend` |
| 材質 | `materialValues[] {materialName, propertyName, targetValue}` | `materialColorBinds[] {material, type, targetValue}`、`textureTransformBinds[] {material, scale, offset}` |

- 用 `name` 決定的那些，名稱比對規則同 `ExpressionKey::from_name_loose`：先比 VRM 預設（大小寫不分）、再比 ARKit（`EyeBlinkLeft`、`eyeBlinkLeft`、`eyeBlink_L` 都算同一個），都不是就當自訂名稱。所以工作室角色常見的「custom 表情用 ARKit 名稱」會自動對到 ARKit 輸入。
- 指到不存在的 node／mesh、或 target 索引超出該 mesh 的 morph target 數量的綁定會跳過，數量記在 `ReadReport::skipped_binds`。
- 兩個表情對到同一個標準名稱時保留先出現的，後面的名稱記在 `ReadReport::duplicate_keys`。
- **材質顏色與貼圖位移綁定只讀進來（`material_color_binds`、`texture_transform_binds`），`evaluate` 還沒有套用。**

### 計算順序（`evaluate`）

1. **取輸入**：每個表情拿它對應標準名稱的輸入權重。有手動改名（`rename`）的輸入改送到目標表情，不再驅動自己原本的表情；目標表情取「自己的輸入」與「改名送來的」兩者較大的值。
2. **binary**：`isBinary` 的表情大於 0.5 算 1，否則 0。
3. **override**（照 VRM 1.0 規格）：程序控制的三組表情是眨眼（`blink`、`blinkLeft`、`blinkRight`）、視線（`lookUp/Down/Left/Right`）、嘴型（`aa ih ou ee oh`）。每個設了 override 的表情算出影響量：`block` 在權重大於 0 時為 1，`blend` 等於它的權重。該組的權重乘上 `1 − 最大影響量`。同一組裡的表情不會壓制自己這一組。
4. **合成**：每個綁定把 `表情權重 × 綁定權重` 加到它的 morph target；同一個 target 有多個來源就相加，最後夾在 0..=1。

### 疊加與改名

- `base.overlaid(&overlay)`：Base＋Overlay，同一個標準名稱的表情由 Overlay 整個取代，改名設定也是 Overlay 優先，其餘兩邊都保留。用來在角色原本的對照表上加工作室自己的調整。
- `map.rename(ArkitBlendShape::JawOpen, VrmExpression::Aa)`：把 ARKit 的 `jawOpen` 對到角色的 `aa`（角色沒有 ARKit 表情時很常用）。`unrename` 取消。
- 也可以用 `insert(ExpressionDef)` 手動加入或取代單一表情。

### 測試用的模型

- VRM 1.0：`yugodo/models/shapell-vrm1/shapell.vrm`（CC0），18 個預設表情；驗證綁定、node→mesh、`happy`＋`relaxed` 共用同一個 target 時相加後夾到 1。
- VRM 0.x：`yugodo/models/vroid-hairsample-female/HairSample_Female.vrm`（CC0），15 個表情，驗證 0..100 權重換算、`presetName` 為 `unknown` 但名稱是 `Surprised` 的情況、自訂表情；`cool-banana/24_CoolBanana.vrm` 沒有任何表情，驗證空對照表。
- override、binary、改名、疊加、ARKit 各種寫法、壞綁定、材質綁定用測試內手寫的 JSON 驗證。
- 工作室角色（`yugodo/models/private/`，已 gitignore）：測試只做通用檢查（每個以 ARKit 命名的表情，輸入該 ARKit 名稱時只驅動它自己的綁定），只印出數量、不寫入任何名稱或索引；資料夾不存在時直接略過。結果用 `cargo test private_models -- --nocapture` 看。

## 還沒做的

- **映射到角色（骨骼）**：把標準姿勢套到特定模型的骨架（VRM 0.x 模型非正規化骨架的 rest rotation、VRM 0.x 面向 −Z、hips 位置依身高縮放）。這是下一步，會接到 yugodo。
- **表情映射的其餘部分**：材質顏色與貼圖位移綁定還沒套用；對照表還不能存成檔案或從檔案讀回（Overlay 目前只能用程式建立）；VRM 1.0 的 lookAt（`expression` 型的視線）還沒有從眼球骨頭旋轉換算成 `lookUp/Down/Left/Right` 權重。
- **VMC 的前提**：VMC 的骨頭旋轉是送出端模型的 local rotation，只有送出端模型是正規化骨架（T-pose 時為單位旋轉，Unity 裡的 VRM 0.x 模型是這樣）時才等於「相對 T-pose」。還沒有用 VSeeFace、XR Animator 等實際軟體的封包驗證過座標轉換。
- **iFacialMocap 方向**：頭和眼的轉換照 Yugo 的約定，還沒有用真實手機資料在這個 crate 裡驗證方向（例如頭往右轉、角色是否也往右轉）。頭的旋轉目前只放在 `head`，沒有像 Yugo 那樣分配一部分到 neck／chest／spine，也沒有校正（歸零）功能。
- **其他來源**：Live Link Face 的 CSV（`ArkitBlendShape::from_name_loose` 已經認得 `EyeBlinkLeft` 這種寫法，只差讀檔）、webcam 身體追蹤（研究見 `prototype/research/body-tracking.md`）、Blender／BVH 動作檔。
- **VMC 送出端**：`osc.rs` 已有編碼函式，但還沒有把標準資料轉回 Unity 座標、VRM 0.x 表情名稱、分包（每包 ≤ 1500 bytes）。
- **VMC 其他訊息**：`/VMC/Ext/Cam`、裝置追蹤器、`/VMC/Thru/...` 等目前忽略；收不到資料時的逾時與淡出也還沒做（`VmcReceiver` 只保留最後狀態，逾時由呼叫端判斷）。
- **表情的進階混合**：Yugo 有「相加」「取大」等模式，這裡只有線性插值。
- **UDP 接收實際跑過**：`udp.rs` 只編譯、沒有執行過（這次規定不開埠）。
