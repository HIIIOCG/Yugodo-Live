# flow：工作流執行核心（點子 15）

節點圖的資料模型與執行核心：工作流存成 JSON，由時脈節點驅動，套用節點往回拉取依賴，每一拍的計算結果共用；工作流在自己的執行緒執行，對外只提供「最新結果」的快照。

規則參考 Yugo Node（`Yugo-BlenderVtubing-Dev/addons/yugo/node/README.md` 的「Trigger flow」、「Explicit targets and End flow」、「Button Trigger」）。這裡是重新實作，沒有複製 Yugo 的程式碼。

獨立的 crate（`Cargo.toml` 有空的 `[workspace]`），依賴 `serde`、`serde_json`，並以 path 依賴唯讀使用 `../vrma`。不依賴也不修改 `motion`、`springbone`、`yugodo`。

```powershell
cd prototype\flow
cargo test
```

## 資料模型

### 工作流檔案

一個工作流就是一個 JSON 檔，建議放在工作資料夾的 `flows/<名稱>.flow.json`。參數裡的相對路徑（例如 `.vrma`）**以這個檔案所在的資料夾為起點**。範例：[examples/idle.flow.json](examples/idle.flow.json)。

```json
{
  "format": "connect-flow",
  "version": 1,
  "name": "預設待機",
  "nodes": [
    { "id": "clock", "type": "clock", "params": { "hz": 30 }, "ui": { "x": 0, "y": 0 } },
    { "id": "idle", "type": "source.vrma", "params": { "path": "../../motion-assets/chatvrm-idle-loop/idle_loop.vrma" } },
    { "id": "pose", "type": "apply.pose", "params": { "character": 0 } }
  ],
  "links": [
    { "from": { "node": "idle", "port": "motion" }, "to": { "node": "pose", "port": "motion" } },
    { "from": { "node": "clock", "port": "tick" }, "to": { "node": "pose", "port": "enter" } }
  ]
}
```

- **節點**：`id`（工作流內唯一）、`type`（註冊表裡的型別）、`params`（只存有設定的值，沒寫的用預設值）、`ui`（編輯器自己的資料，例如位置；核心不讀也不改，存讀時原樣保留）。
- **連線**：從某個節點的輸出埠連到另一個節點的輸入埠。埠有兩種：**事件**（脈衝，沒有值，相當於 Yugo 的紅色線）和**資料**（`Float` 或 `Motion`）。事件只能接事件，資料型別要相同；一個資料輸入只能接一條線，一個輸出可以接很多條。
- **參數規格**：每個節點型別宣告自己的參數：名稱、顯示名稱、型別與範圍（`Float{min,max}`、`Int{min,max}`、`Bool`、`Choice[...]`、`Text`）、預設值。讀檔和修改時都會檢查。
- 存檔（`Workflow::save`）先寫到暫存檔再改名覆蓋，當機不會留下寫一半的檔案。`format` 不對、`version` 比程式新、JSON 壞掉，都會回報錯誤。

### 參數修改（undo / redo）

```rust
pub struct ParamEdit { pub node: String, pub param: String, pub old: Value, pub new: Value }
```

- `workflow.edit_for(&registry, "mix", "weight", json!(0.9))` 用目前的值當 `old`，產生一筆修改（沒設定過的參數，`old` 是預設值）。
- `workflow.apply_edit(&registry, &edit)`：套用前檢查節點和參數存在、新值在範圍內、`old` 和目前的值相同。不符合就拒絕，工作流不變。
- `edit.inverse()` 是反向的修改。介面保存修改清單，undo 時依序套用反向修改，redo 時重新套用原本的修改。
- 執行中也可以改參數：`Runtime::edit(edit)` 或 `Engine::apply_edit`。節點會用新參數重建；把 `enabled` 改成 `false` 時，該節點寫過的輸出會立刻還原。

只有參數修改走這個機制。新增或刪除節點、連線，目前要改 `Workflow` 之後重新建立 `Engine`，舊的要先 `stop()`。

## 執行規則

1. **時脈驅動**：`clock` 節點每秒送出 8 / 12 / 24 / 30 / 60 次 `tick` 事件，第 k 次排在 `k / Hz` 秒（從啟動算起，第一次在 0 秒）。用絕對時間排程，所以不會累積誤差。多個時脈可以並存，同一時間的事件依檔案裡的節點順序處理。
2. **一個事件就是一拍（pulse）**：每次時脈觸發或按鈕按下，都開始新的一拍。拍的時間是排定的時間，不是實際醒來的時間，所以動作取樣很平滑。
3. **往回拉取，每拍共用**：事件到達某個節點時，引擎先拉取它所有的資料輸入；上游節點**在一拍內最多計算一次**，結果存在這一拍的快取。兩個套用節點拉同一個來源，來源也只算一次。沒有被拉取的節點完全不計算。
4. **套用節點是唯一的寫入者**：只有 `apply.*` 會寫「角色 N 的姿勢 / 表情」。來源、混合等資料節點只計算值。停用的套用節點不拉取任何依賴。
5. **Enter / End 決定先後**：套用節點在 Enter 時寫入，**寫入成功後才送出 End**。把 End 接到下一個套用節點的 Enter，就能保證先後。事件是深度優先處理：一個輸出接了多條線時，依連線在檔案裡的順序，每一條都先跑完它整條後續鏈，才換下一條。
6. **失敗不擴散**：節點計算失敗，錯誤會記在快照的 `errors`（節點 id → 訊息，成功後清除）。依賴它的套用節點這一拍不寫入、也不送 End，後面串接的節點也不會執行；引擎繼續跑，下一拍再試。
7. **停止時還原**：每個套用節點第一次寫某個欄位時，引擎記下原本的值。`stop()` 依寫入的相反順序還原，再通知所有節點（`NodeImpl::on_stop`）。停用單一套用節點時，只還原它寫的欄位，而且只在欄位目前還是它的值時才還原。
8. **錯誤的工作流不會執行**：建立 `Engine` 時一次檢查完並回報所有問題：重複或空白的 id、未知的節點型別、連到不存在的節點或埠、埠的種類或型別不合、一個資料輸入接兩條線、參數不認得或超出範圍、資料連線成環、事件連線成環（例如 End 接回自己的 Enter）、節點建立失敗（例如 `.vrma` 讀不到）。另外每拍最多處理 100,000 個事件，作為保險。

## 執行緒與快照

```rust
let engine = Engine::new(workflow, Arc::new(Registry::builtin()), workflow_dir)?; // Err = Vec<FlowError>
let rt = Runtime::start(engine);         // 工作流自己的執行緒，時間從 0 開始
let reader = rt.reader();                // 可以複製、給繪圖執行緒
let snap: Arc<Snapshot> = reader.latest();   // 只讀，不會被寫入卡住
rt.press("button");                      // 介面按鈕
rt.edit(edit)?;                          // 執行中改參數
let engine = rt.stop();                  // 還原輸出、發布最後的快照
```

- 工作流執行緒每跑完一拍，就產生一份新的 `Snapshot`，用 `RwLock<Arc<Snapshot>>` 換掉指標。讀取端只是複製一個 `Arc`，不會被寫入卡住，也不會讀到寫一半的資料。快照的 `pulse` 只會增加。
- `Snapshot`：`pulse`（已執行幾拍）、`time`（秒）、`running`、`slots`（每個欄位的值、寫入序號 `seq`、第幾拍、哪個節點寫的）、`errors`、`timing`（見下一節）。另有 `pose(角色)`、`expressions(角色)` 兩個方便函式。
- 執行緒在兩個時脈事件之間睡覺，每次最多 2 毫秒（Windows 10 1803 之後 `std::thread::sleep` 用高精度計時器），所以按鈕、修改、停止最多延遲約 2 毫秒。落後超過一個週期時，跳過錯過的那幾拍，不一次補跑（同 Yugo scheduler）；跳過的拍數在 `Engine::skipped_ticks()`。
- `Engine` 本身是同步、可重現的：`advance_to(t)` 跑完 t 秒以前排定的所有拍。測試用虛擬時間，`Runtime` 用真實時鐘，兩者是同一套邏輯。

## 效能數字（`Snapshot::timing`）

每一拍花多少時間，在工作流執行緒上用 `std::time::Instant` 量，結果跟著快照發布，繪圖執行緒直接讀 `reader.latest().timing`。

```rust
pub struct Timing {
    pub last: Duration,          // 最近一拍的總時間
    pub average: Duration,       // 最近 N 拍的平均
    pub max: Duration,           // 最近 N 拍的最大值
    pub samples: usize,          // 視窗裡目前有幾拍（最多 N）
    pub window: usize,           // N，預設 120
    pub skipped_ticks: u64,      // 落後超過一個週期而跳過的時脈拍數（累計）
    pub node_timing: bool,       // 每個節點耗時是否開啟
    pub nodes: Arc<BTreeMap<String, NodeTiming>>,  // 節點 id → 耗時；關閉時是空的
}

pub struct NodeTiming {
    pub last: Duration,          // 這個節點最近一次有執行的那一拍，在它自己程式碼裡的總時間
    pub average: Duration,       // 它最近 N 次有執行的拍的平均
    pub max: Duration,           // 同上的最大值
    pub samples: usize,
    pub calls: u32,              // 最近那一拍被呼叫幾次（compute / on_event / on_tick / on_external 合計）
}
```

- **每拍總時間**：從時脈觸發或按鈕按下開始，到這一拍所有事件處理完（拉取、計算、寫入、End 串接）為止。不包含發布快照，也不包含兩拍之間的睡眠。按到不是觸發器的節點時，不算一拍，也不記錄。
- **最近 N 拍**：固定大小的視窗，新的一拍進來時最舊的一拍離開。平均用累計和計算，最大值每次產生快照時掃一遍視窗（N = 120 時可以忽略）。`Engine::set_timing_window(n)` 或 `Runtime::set_timing_window(n)` 可以改 N（1 到 10,000），改了會清掉已收集的數字。
- **每個節點耗時**（預設關閉）：`Engine::set_node_timing(true)` 或 `Runtime::set_node_timing(true)` 開啟。量的是節點**自己的程式碼**（`compute`、`on_event`、`on_tick`、`on_external`），不含拉取上游的時間，所以各節點的 `last` 加起來不會超過這一拍的 `last`。這一拍沒執行的節點，保留上一次的數字。切換開關會清掉每個節點的數字。
- **開銷**：
  - 關閉時，每次節點呼叫只多一個判斷。
  - 開啟時，每次節點呼叫多兩次 `Instant::now()`，每拍再更新一次節點表；讀取端持有舊表時，會先複製一份。
  - 實測（`node_timing_overhead_is_small`，待機工作流 7 個節點、3,000 拍）：release 每拍平均從 3.6 µs 變成 3.9 µs，debug 從 48.7 µs 變成 50.4 µs。
- 效能顯示建議用 `average` 和 `max`，再搭配時脈頻率，例如「flow 30 Hz · 平均 0.004 ms · 最大 0.02 ms」。數字異常時再開每個節點耗時，找出是哪個節點。

## 節點

| 型別 | 名稱 | 參數 | 輸入 | 輸出 |
| --- | --- | --- | --- | --- |
| `clock` | 時脈 | `hz`：8 / 12 / 24 / 30 / 60（預設 30） | 無 | `tick`（事件） |
| `trigger.button` | 按鈕觸發 | `enabled` | 無（由介面按下） | `trigger`（事件） |
| `source.vrma` | 待機動作（VRMA） | `path`（相對工作流資料夾）、`speed` 0–4、`offset` 秒、`loop` | 無 | `motion`（Motion） |
| `value.float` | 數值 | `value` | 無 | `value`（Float） |
| `blend.motion` | 混合 | `weight` 0–1（預設 0.5） | `a`、`b`（Motion）、`weight`（Float，有接線時優先） | `motion`（Motion） |
| `apply.pose` | 套用姿勢 | `character` 0–15、`enabled` | `enter`（事件）、`motion` | `end`（事件） |
| `apply.expression` | 套用表情 | `character` 0–15、`enabled` | `enter`（事件）、`motion` | `end`（事件） |
| `input.key_bind` | Key Bind | 見下一節 | 無（鍵盤事件由視窗送進來） | `value`（Float）、`pressed`（事件） |
| `keybind.expressions` | Key Bind 表情 | 無 | `base`（Motion，可不接） | `motion`（Motion） |

- **Motion**：和 `vrma` crate 的 `Pose` 相同定義：VRM 1.0 正規化骨骼的區域旋轉（`BTreeMap<HumanBone, [x,y,z,w]>`）、臀部位置（模型空間、公尺，可能沒有）、表情權重（名稱 → 0..1）。見 `prototype/vrma/README.md`。
- `source.vrma` 依「拍的時間 × 速度 + 起始時間」取樣，預設循環。臀部位置是動作檔原本的值，還沒有依角色體型縮放；縮放交給之後的 rig 映射（`vrma::Clip::hips_scale`）。
- `blend.motion`：權重 0 = A、1 = B。旋轉 slerp，臀部位置和表情線性內插。只有一邊有的骨骼或表情，另一邊當作靜止姿勢（單位旋轉、權重 0）。只接一邊時直接輸出那一邊。
- `apply.*` 目前寫到記憶體裡的欄位（`Slot { character, channel: Pose | Expressions }`）。之後接 rig 與 `motion` 的映射時，由讀快照的一方把欄位轉成實際骨骼或 blendshape，不需要改執行核心。

## Key Bind（鍵盤快捷鍵）

規則照 Yugo Node 的「Legacy Key Bind compatibility」（Yugo 0.1.29），以及 `keybinds/logic.py`、`keybinds/runtime.py`。這裡是重新實作。

### 按鍵事件（視窗 → 工作流）

```rust
pub enum InputEvent { Key(KeyEvent), FocusLost }
pub struct KeyEvent { pub key: String, pub state: KeyState, pub repeat: bool, pub modifiers: Modifiers }
pub enum KeyState { Pressed, Released }
pub struct Modifiers { pub ctrl: bool, pub shift: bool, pub alt: bool, pub logo: bool }
```

- `key` 是**實體按鍵**的 W3C UI Events `code`：`KeyA`、`Digit1`、`F1`、`Space`、`ArrowLeft`、`Numpad1`…，和 winit `KeyCode` 的列舉名稱相同（`format!("{code:?}")`），不受鍵盤配置影響；比對時不分大小寫。
- `repeat` 是按住時的自動重複（winit `KeyEvent::repeat`）。
- macOS 上，介面如果把 Command 當成 Ctrl，就設 `ctrl = true`；否則設 `logo`。
- 視窗失去焦點時送 `InputEvent::FocusLost`。
- 送法：`Runtime::input(event)`（不等待，視窗執行緒不會被卡住）或 `Engine::input(event)`。工作流裡每個節點都會收到（`NodeImpl::on_input`，依檔案順序）。

### Key Bind 節點（`input.key_bind`）

| 參數 | 意思 |
| --- | --- |
| `key` | 按鍵（W3C `code`，例如 `Digit1`、`KeyA`、`F1`）。單一個數字或字母也可以：`1` 等於主鍵盤的 `Digit1`，`a` 等於 `KeyA`；數字鍵盤是另外的鍵（`Numpad1`）。比對前兩邊都會正規化（`flow::keybind::normalize_key`），所以視窗送 `Digit1` 或 `1` 都可以。預設空白 = 未指定，永遠不會觸發。 |
| `ctrl`、`shift`、`alt`、`meta` | **精確比對**：設定要哪個修飾鍵，就一定要按著；沒設定的，就一定不能按著。`alt` 是 Alt（Mac 的 Option），`meta` 是 Windows 鍵／Mac 的 Command（事件的 `Modifiers::logo`）。四個預設都關，所以沒設定時按著任何修飾鍵都不觸發（和 Yugo 相同）。 |
| `mode` | `hold`：按住時開；`trigger`：每按一次切換開／關；`solo`：切換，開著時同組其他 Key Bind 的輸出都是 0；按另一個 Solo 會換成那一個。 |
| `on_value` | 完全開啟時的輸出（0–1）。 |
| `binary` | 不緩動，直接跳到 0 或 1。 |
| `smooth` | 緩動時間：0 = 立刻，1 = 約一秒。公式和 Yugo 相同：`duration = 0.02 + smooth × 0.98`，`factor = 1 − exp(−dt × 5 / duration)`，離目標小於 0.0001 就直接到達。 |
| `exclusive` | 開著時只有它算數；有多個時，檔案裡排在前面的優先。Solo 比 Exclusive 優先。 |
| `eyes`、`mouth` | 開著時，鎖住原本的眼睛／嘴巴表情（見下面的「Key Bind 表情」）。 |
| `expression` | 這個快捷鍵要驅動的 VRM 表情名稱（例如 `happy`），給「Key Bind 表情」節點用。 |
| `enabled` | 預設 true。設成 false：不接受按鍵、按住中的立即放開並回到 0（不緩動）、不觸發 `pressed`、不參與 Solo／Exclusive。改回 true 時從乾淨狀態開始，關閉期間的按鍵不會補上。 |
| `group` | 快捷鍵群組（整數 0–1023，預設 0），例如角色序號。Solo、Exclusive、Eyes／Mouth 遮罩都**只在同一個群組內**作用；Solo 鍵按下時，也只會關掉同一群組的其他 Solo。 |

- 輸出 `value`（Float）：緩動後的值 × On Value；被 Solo 或 Exclusive 壓下時是 0。可以接到「混合」的權重，或任何吃 Float 的輸入。
- 輸出 `pressed`（事件）：這個快捷鍵**被按鍵開啟**的那一刻送出一次（Hold 按下、Trigger／Solo 切到開），而且會立刻開始一拍，不用等時脈。可以接到套用節點的 Enter，或之後的流程節點。
- **群組**：所有 Key Bind 節點共用一份狀態（透過 `Shared`），再依 `group` 分組，Solo 和 Exclusive 在每個群組內各自判斷。例如角色 1 的 Solo 不會讓角色 2 的快捷鍵靜音。沒有設定 `group` 的節點都是群組 0，所以舊的工作流（一個工作流一組）行為完全不變。被壓下的 Trigger 會保持開著，Solo／Exclusive 結束後自己恢復。
- **放開**：Hold 只看按鍵，不看修飾鍵，所以先放開 Ctrl／Shift／Alt／Meta 再放開字母或數字鍵，也能正確放開。自動重複的按下事件會被忽略。
- **建議的表情快捷鍵**：Alt+1 到 Alt+7、Hold：`{"key": "Digit1", "alt": true, "mode": "hold", "expression": "happy", "group": 0}`，其餘類推；角色 N 的那一組用 `"group": N`，配一個 `{"type": "keybind.expressions", "params": {"group": N}}` 接到角色 N 的 `apply.expression`。
- **失焦**：`FocusLost` 清除所有按住的鍵（Hold 回到關），Trigger／Solo 保持原狀。
- **停止**：工作流停止時整組狀態清空。只關掉某一個節點（`enabled = false`）時，只清那個快捷鍵（或那個表情節點的群組），不影響其他的。執行中修改參數時，該快捷鍵的開關狀態和目前的值會保留，新的設定立刻生效（例如換了按鍵之後，舊的按鍵就不再有作用）。
- 每一拍第一次被拉取時，整組更新一次（`dt` 是距離上次更新的時間，最多 0.1 秒）。同一個時間點的第二拍 `dt = 0`，值不變。這一點和 Yugo 不同：Yugo 的 `dt = 0` 會直接跳到目標值。

### Key Bind 表情節點（`keybind.expressions`）

參數 `group`（整數 0–1023，預設 0）：只套用**同一群組**的 Key Bind，也只用同一群組的 Eyes／Mouth 遮罩。每個角色各放一個，`group` 設成角色序號，接到那個角色的 `apply.expression`。

參數 `enabled`（預設 true）：設成 false 時，**整個群組**的快捷鍵都停用：不接受按鍵、按住中的立即放開並回到 0、Solo／Exclusive／遮罩都不作用，這個節點把 `base` 原樣輸出。改回 true 時，群組內所有快捷鍵從乾淨狀態開始，關閉期間的按鍵不會補上。用途：透明模式下隱藏的角色，只要關掉它的這一個節點，它的快捷鍵就完全不觸發。同一群組有多個 Key Bind 表情節點時，只要其中一個關閉，整個群組就停用。

把這一組 Key Bind 套到一個動作的表情上（Yugo 的寫入規則）：

1. 從 `base` 的表情開始（沒接就是空的）。
2. 如果有生效的快捷鍵開了 `eyes`，名稱屬於眼睛的表情（`eye*`、`blink*`、`look*`）歸零；開了 `mouth`，嘴巴的表情（`aa ih ou ee oh`、`a i u e o`、`mouth*`、`jaw*`）歸零。分類方式和 Yugo 相同，不分大小寫、忽略符號。
3. 每個生效且有 `expression` 的快捷鍵，把該表情提高到至少它的輸出值。名稱比對不分大小寫、忽略符號（`BLINK` 對到 `blink`）。原本沒有這個表情時就新增。
4. 骨骼和臀部位置原樣通過，所以可以串在待機動作或臉部追蹤後面：`來源 → keybind.expressions → apply.expression`。

Yugo 另有每個表情的遮罩權重（blendshape masks）和圖層權重，這裡還沒有做；需要時可以用「混合」節點調整權重。

## 新增節點

新增節點**不用改執行核心**：寫一個實作 `NodeImpl` 的結構，加上描述它的 `NodeType`，註冊到 `Registry`。`tests/flow.rs` 的 `test.recorder` 就是在 crate 外面註冊的。

```rust
struct Doubler;
impl NodeImpl for Doubler {
    fn compute(&mut self, cx: &ComputeCtx) -> Result<Vec<Data>, String> {
        let x = cx.inputs.float("x").ok_or("x is not connected")?;
        Ok(vec![Data::Float(x * 2.0)])
    }
}

registry.register(NodeType {
    kind: "math.double", label: "兩倍", category: "數值", description: "輸出輸入值的兩倍。",
    params: vec![],
    inputs: vec![PortSpec::data("x", "輸入", DataType::Float)],
    outputs: vec![PortSpec::data("y", "輸出", DataType::Float)],
    build: |_cx| Ok(Box::new(Doubler)),
})?;
```

`BuildCtx` 除了 `id`、`params`、`base_dir`，還有 `index`（節點在檔案裡的位置）和 `shared`：同一個工作流的節點共用的狀態，`cx.shared.get::<T>()` 拿到這個工作流唯一的一份 `T`（Key Bind 的群組就是這樣共用的）。修改參數而重建節點時，`shared` 保持不變。

`NodeImpl` 的方法都有預設實作，只要寫需要的部分：

| 方法 | 用途 |
| --- | --- |
| `compute` | 資料輸出的值（每拍最多被呼叫一次，有人拉取才會呼叫）。回傳順序和型別要和宣告的資料輸出相同，否則記為錯誤。 |
| `wants_inputs` | 事件到達時要不要先拉取資料輸入（停用的節點回傳 false）。 |
| `on_event` | 收到事件：可以 `cx.write(slot, value)` 寫輸出、`cx.fire("port")` 送出事件。回傳 `Err` 就不寫入也不送出。 |
| `clock_hz` / `on_tick` | 讓節點成為時脈。 |
| `on_external` | 讓節點可以被介面觸發（按鈕）。 |
| `on_input` | 收到視窗的輸入事件（按鍵、失焦）。在這裡 `cx.fire(...)` 會立刻開始一拍。 |
| `on_stop` | 停止或停用時的通知（輸出已由引擎還原）。 |

AI 之後要加功能，就是新增節點型別：`NodeType` 的 `label`、`category`、`description` 和參數規格，可以直接用來產生編輯器的選單和參數面板。

## 測試

`cargo test` 執行 `tests/flow.rs` 的 22 項、`tests/keybind.rs` 的 25 項，另有 `src/` 內的單元測試。需要待機動作的測試讀 `prototype/motion-assets/`，檔案不存在時跳過。

- **時脈頻率**：五種頻率在虛擬時間 10 秒內都剛好 `10 × Hz + 1` 拍，每拍時間誤差小於 1e-9 秒；兩個時脈依時間交錯；**實際執行緒**跑約 1 秒，60 Hz 得到 61 拍、24 Hz 得到 25 拍（連跑五次結果都一樣，沒有跳拍）；執行中把時脈從 8 Hz 改成 60 Hz。
- **每拍只算一次**：兩個套用節點、兩條線拉同一個混合與來源，24 Hz 跑 1 秒（25 拍），來源、數值、混合都剛好計算 25 次；停用的套用節點完全不拉取。
- **End 順序**：深度優先、依連線順序（A → A 的 End 接的 B → 才輪到 C）；姿勢寫入的序號早於接在 End 後面的表情寫入；第一個套用節點失敗時不送 End，後面的也不執行，錯誤有回報。
- **停止還原**：停止後欄位回到寫入前（原本是空的就清空）、節點收到通知、停止後不再執行；同一個角色有兩層套用時，停用上層會立刻露出下層的值。
- **JSON 存讀一致**：序列化、反序列化、存檔、讀檔後完全相同（包含 `ui` 欄位），輸出穩定；參數修改的 undo / redo 回到原狀；過時或超出範圍的修改被拒絕，工作流不變。
- **壞掉的工作流**：資料環、事件環、自己接自己、缺節點、未知型別、錯誤的埠、型別不合、重複 id、資料輸入接兩條線、參數超出範圍、不認得的參數、`.vrma` 讀不到或沒選，以及壞掉的 JSON、錯誤的 format 或版本，都回報錯誤不會當掉；多個問題會一次全部列出。執行中某個節點失敗，只影響那一拍的那條分支。
- **執行緒**：按鈕、非觸發節點被按、執行中修改、繪圖執行緒同時讀快照（序號不會倒退）、停止後的最後快照。
- **範例檔**：`examples/idle.flow.json` 可以直接讀取並執行。
- **Key Bind**（`tests/keybind.rs`）：
  - Ctrl／Shift 精確比對（少按、多按、加 Alt 或 Windows 鍵都不觸發；按鍵名稱不分大小寫）；沒指定按鍵時永遠不觸發。
  - `enabled`：關掉 Key Bind 時立即放開並歸零、期間按鍵無效、改回後從乾淨狀態開始；關掉某個角色的 Key Bind 表情節點時，只有那個群組停用（另一個角色照常），該角色的表情原樣輸出、遮罩也不作用；一開始就是 false 的 Key Bind 不送 `pressed`、不開始一拍。
  - 群組：兩個群組各自 Solo、互不影響（另一群組的 Solo 也不會關掉這一組的 Solo）；Exclusive 和 Eyes 遮罩只作用在自己的群組和角色；沒有 `group` 時與舊行為一致，群組 0 的表情節點不會套用群組 1 的表情。
  - Alt+1 到 Alt+7（Hold）：各自只開自己那一個，先放開 Alt 再放開數字鍵也能放開；Alt 和 Meta 精確比對（Alt+Ctrl、Alt+Shift、Alt+Meta 都不觸發 Alt+1，Alt 不等於 Meta）；沒設定修飾鍵的快捷鍵在按著 Alt 時不觸發；`1` 和 `Digit1` 互通、`Numpad1` 是另一個鍵。
  - Hold 跟著按鍵、忽略自動重複、先放開 Shift 也能放開；Trigger 切換；Solo 互相切換並壓下其他快捷鍵，被壓下的 Trigger 之後恢復；On Value。
  - Smooth 每拍的值和公式一致、會到達 1 再緩降；Binary 直接跳。
  - Exclusive 由前面的優先；Eyes／Mouth 遮罩、被驅動的表情保留、全部關掉後原樣恢復。
  - 失焦清除按住的鍵但保留切換；`pressed` 事件立刻開始一拍。
  - 停止時清空、修改參數時保留狀態、執行緒版的輸入不會卡住、錯誤的設定會被拒絕。
- **效能數字**：
  - 慢的一拍（睡 3 毫秒）在總時間、平均、最大值裡都看得到，滑出 N = 4 的視窗後就不再算進去。
  - 每個節點耗時預設關閉；開啟後，慢節點的時間記在它自己身上，其他節點每拍各被呼叫一次，所有節點加起來不超過整拍的時間；關閉後清空。
  - 執行緒版會發布這些數字，視窗大小和開關也會生效。
  - 開銷測試會印出開關兩種情況的平均每拍時間。

## 尚未包含

- 新增或刪除節點、連線的即時修改（目前要重建 `Engine`）。
- Yugo 的其他流程節點（If、Gate、Delay、Wait Until、Once、Flow Sequence、Every N）。依上面的介面可以直接加成新節點，Delay 類節點需要再加一個「排程下一次事件」的介面。
- 套用節點到實際 rig 與 `prototype/motion` 標準動作資料的映射。
