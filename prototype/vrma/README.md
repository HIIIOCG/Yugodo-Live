# vrma：VRM Animation 讀取器

讀 `.vrma`（glTF 擴充 `VRMC_vrm_animation` 1.0），輸出某個時間點的人形骨骼旋轉、臀部位置、表情權重和視線。可以在任何時間取樣（旋轉用 slerp 內插），可以循環，也可以用固定影格率一次烘焙成整段。

獨立的 crate（`Cargo.toml` 裡有空的 `[workspace]`），只依賴 `serde_json`。不依賴 `prototype/yugodo` 或 `prototype/motion`。

```powershell
cd prototype\vrma
cargo test                                              # 單元測試＋用 motion-assets 的檔案測試
cargo run --example info -- ..\motion-assets\chatvrm-idle-loop\idle_loop.vrma
```

## 用法

```rust
let data = std::fs::read("idle_loop.vrma")?;
let clip = vrma::Clip::load(&data)?;                 // 錯誤是 String，不會 panic
let pose = clip.sample(t_seconds, vrma::Wrap::Loop); // 任意時間，循環
let frames = clip.bake(30.0, vrma::Wrap::Loop);      // 每 1/30 秒一格
let k = clip.hips_scale(model_hips_height_m);        // 臀部位移要乘的比例
```

## 輸出的資料結構

```rust
pub struct Pose {
    pub time: f32,                                 // 取樣的時間（循環或夾住之後），秒
    pub bones: BTreeMap<HumanBone, [f32; 4]>,      // 正規化骨骼的區域旋轉 [x, y, z, w]
    pub hips_position: Option<[f32; 3]>,           // 臀部位置，模型空間，公尺
    pub expressions: BTreeMap<String, f32>,        // 表情權重 0..=1
    pub look_at: Option<[f32; 4]>,                 // lookAt 節點的區域旋轉
}

pub enum HumanBone { Hips, Spine, Chest, UpperChest, Neck, Head, LeftEye, ..., RightLittleDistal }
// HumanBone::name() 是 VRM 標準名稱（"leftUpperArm"），HumanBone::from_name() 反查
// HumanBone::ALL 是全部 55 個，父骨骼一定排在子骨骼前面；HumanBone::parent() 是 VRM 1.0 的父子表

pub enum Wrap { Loop, Clamp }
```

另有 `Clip::info()` 回傳 `ClipInfo`：規格版本、長度、關鍵影格數、估計影格率、內插方式、檔案有哪些骨骼、哪些骨骼實際有動、表情清單（含 preset 或 custom）、有沒有臀部位移和 lookAt、臀部靜止位置、讀檔時的警告。

### 各欄位的確切定義

座標系是 VRM 1.0 的模型空間：Y 朝上、角色面向 +Z、右手座標、公尺。

- **`bones`**：VRM 1.0「正規化骨骼」的區域旋轉。正規化骨骼的靜止旋轉是單位旋轉，軸向和模型空間對齊，所以這個值可以直接套到任何 VRM 1.0 模型的正規化骨骼上（three-vrm 的 `humanoid.getNormalizedBoneNode(...).quaternion` 也是這個量）。
  - 「區域」是相對於**這個動作檔裡存在的**最近一個人形祖先。例如檔案沒有 `upperChest`，`neck` 就是相對於 `chest`。
  - 播放的模型少了某根骨骼時，把那根骨骼的旋轉乘到它的子骨骼前面即可：子骨骼的新區域旋轉 = 缺少的骨骼旋轉 × 子骨骼旋轉。
  - `hips` 沒有父骨骼，它的值就是模型空間的旋轉。
  - 檔案裡有對應、但整段都沒動的骨骼，也會輸出（多半是單位旋轉）。檔案裡沒有對應的骨骼不會出現在 map 裡，播放端維持靜止姿勢。
- **`hips_position`**：臀部節點在動作檔模型空間的位置（已經套用上層節點的縮放，例如公分骨架上的 0.01）。要套到其他體型時，用 `clip.hips_scale(模型臀部靜止高度)` 乘上整個向量，和 three-vrm 的做法相同。動作檔沒有臀部位移軌道時是 `None`。
- **`expressions`**：依規格，表情權重是表情節點 `translation` 的 X 分量；超出 0..1 的值會被夾住。key 是表情名稱（preset 的 `happy`、`blink` 等，或自訂名稱）。要分辨 preset 或 custom，看 `info().expressions`。
- **`look_at`**：`lookAt` 節點的區域旋轉（依規格 1.0，PR vrm-specification#456 之後）。是否以及如何轉成眼球或頭部的轉動，由播放端決定。

### 旋轉怎麼換算

對每一根人形骨骼 b，在時間 t：

1. 依 glTF 規則取樣每個節點的 TRS（沒有軌道的節點用靜止值），組出所有節點的世界矩陣。
2. 正規化的世界旋轉 `N_b(t) = 世界旋轉_b(t) × 世界靜止旋轉_b⁻¹`。
3. 區域旋轉 `L_b(t) = N_parent(t)⁻¹ × N_b(t)`。parent 是檔案裡存在的最近人形祖先。

如果檔案的人形骨骼之間沒有「有動畫的非人形節點」，這個結果和 three-vrm 的 `VRMAnimationLoaderPlugin`（`父節點世界靜止旋轉 × q × 自己的世界靜止旋轉⁻¹`）完全相同。不同的地方是：骨骼之間夾著有動畫的中間節點時，three-vrm 會丟掉這些節點的動作，這裡會保留。`idle_loop.vrma` 就是這種檔案：`head` 對應到沒有動畫的末端節點，頭的動作在上層的中間節點上。

### 內插與循環

- `LINEAR`：位移和表情線性內插，旋轉 slerp（走較短的弧）。
- `STEP`：保持前一個關鍵影格的值。
- `CUBICSPLINE`：依 glTF 附錄 C 的 Hermite 公式；旋轉算完再正規化。
- 內插發生在**每個節點各自的軌道**上，再組成骨骼旋轉，所以中間節點的動作也是平滑的。
- 長度是所有軌道最後一個關鍵影格的時間。`Wrap::Loop` 取 `t mod 長度`；`Wrap::Clamp` 在兩端保持第一格或最後一格。
- `bake(fps, Loop)` 不含 `t = 長度` 那一格（它和 `t = 0` 相同），`bake(fps, Clamp)` 含。

## 接到 `prototype/motion` 的方式（還沒有接）

`prototype/motion` 由另一個工作階段負責，這裡沒有修改它。對接時建議這樣對應：

| vrma | 標準動作資料（預期） |
| --- | --- |
| `HumanBone::name()` | 骨骼名稱（VRM 1.0 標準名稱，camelCase） |
| `Pose::bones[bone]` | 正規化骨骼的區域旋轉 `[x, y, z, w]` |
| `Pose::hips_position × clip.hips_scale(h)` | 根位移（公尺） |
| `Pose::expressions` | 表情權重（VRM 1.0 preset 名稱或自訂名稱） |
| `Pose::look_at` | 視線（可選） |
| `clip.bake(fps, Wrap::Loop)` | 固定影格率的一整段動作 |

如果 `motion` 的骨骼旋轉不是「正規化骨骼的區域旋轉」（例如是模型原始骨骼或世界空間），換算要放在 `motion` 那一側，或在這裡另外加一個轉換函式。`bones.rs` 的父子表可以共用。

## 安全與限制

- 輸入視為不可信任：所有長度和索引都有檢查，錯誤的檔案回傳 `Err`。截斷檔案的測試在 `tests/files.rs`。
- 只讀 GLB 內嵌的 BIN 區塊；外部檔案或 `data:` URI 的 buffer 會被拒絕（不會替檔案開啟任何路徑）。
- 不支援 sparse accessor；也不支援 `weights`（morph target）軌道，VRMA 用不到。
- 檔案裡有多段動畫時只讀第一段（會產生警告）。
- 有 `matrix` 的節點可以當靜止姿勢，但不能被動畫（glTF 規定），遇到會報錯。

## 測試

- `src/` 的單元測試：骨骼名稱與父子表、slerp、矩陣轉旋轉、三種內插、錯誤的取樣器。
- `tests/files.rs` 用 `prototype/motion-assets/` 的兩個檔案測試（檔案不存在時跳過）：
  - `idle_loop.vrma`：22 根骨骼、10.375 秒、24 fps、臀部靜止高度 0.906 公尺（公分骨架換算）、循環取樣、頭與脊椎確實有動、首尾接縫小於 2 度（實際 0 度）、烘焙的影格數。
  - `test.vrma`：靜止旋轉不是單位旋轉時的正規化結果（右上臂 0.5 秒時繞 +Z 轉 90 度、0.25 秒時 slerp 到 45 度；這些期望值另外用 Python 從節點資料算出）、`happy` 權重、lookAt。
  - 非 VRMA 輸入（VRM 模型、亂碼、截斷檔）都回傳錯誤，不會 panic。
