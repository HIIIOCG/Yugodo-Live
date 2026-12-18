# 功能包速查（做 Yugodo 功能包）

功能包是一份 JSON：用形狀拼的物件（`props`）、蓋過動作的角色姿勢（`poses`）、使用者之後自己調的旋鈕（`params`，變成視窗右邊一張卡片，卡片開關就是功能開關）。送進開著的視窗就生效，不用改程式或重開。

## 送出

- MCP：`yugodo_feature`，`feature` = 功能包物件（回應附 `motion_check`、量測表和一張小圖）。讀用 `yugodo_api_get`。
- 直接 HTTP：`POST http://127.0.0.1:<埠>/api/window/feature`，`Content-Type: application/json`，body UTF-8（Windows 用 `curl.exe --data-binary "@檔名"`）。埠從 4191 起。
- 送之前看現況：`GET /api/window/settings` 的 `features`（已有的包）、`characters`（第 1 個角色是 row 0）。

```json
{"id": "...", "title": "...", "icon": "椅", "request": "使用者原本那句話",
 "params": [], "props": [], "poses": [], "routines": []}
```

## 座標與單位

公尺、角度用度。+Y 上，+Z 角色面向的前方，+X 角色的左邊。`attach` 到角色時原點在角色腳底、跟著角色走和轉；`attach` 到 world 時是場景原點，`yaw` 0 = 面向 +Z。`rot` 是 XYZ 尤拉角。

## 欄位

| 欄位 | 型別 | 說明 |
|---|---|---|
| `id` | 字串，必填 | 1–48 個英數、`-`、`_`；也是卡片 id |
| `title` | 字串，必填 | 卡片標題，不可空白，超過 40 字截掉 |
| `icon` | 字串 | 卡片圖示，取前 2 字 |
| `request` | 字串 | 使用者原話 |
| `params[]` | 陣列，最多 16 個 | 旋鈕：`{"key","label","type","min","max","step","value"}`；`type` = `float`、`int`（`min`/`max`）、`bool`（`value` 用 true/false）、`choice`（`options` 字串陣列）、`color`、`text`。`value` 超出範圍會被夾回 |
| `"$key"` | 字串 | 標成「數字」的欄位寫 `"$key"` 就讀那個數字型旋鈕的值；key 不存在回 400 |
| `props[]` | 陣列，最多 8 個 | 物件，見下 |
| `poses[]` | 陣列，最多 8 個 | 姿勢，一個角色同時只套第一個有姿勢的功能包 |
| `routines[]` | 陣列 | 背景角色在房間走動（主角 row 0 不用），細節要 ``feature:走動 `routines` `` |

`props[]`：

| 欄位 | 型別 | 說明 |
|---|---|---|
| `id` | 字串，必填 | 規則同功能包 id |
| `attach` | 物件 | `{"to":"world"}`（預設）、`{"to":"character","row":0}`、`{"to":"bone","row":0,"bone":"rightHand"}`（拿在手上，座標照 T 姿勢量） |
| `offset` / `yaw` / `scale` | 數字 | 位置 [x,y,z] m、繞 Y 度、倍數（預設 [0,0,0]、0、1） |
| `parts[]` | 必填，1–128 個 | 零件，見下 |
| `follow[]` | 陣列 | `{"group":"swivel","row":0,"amount":1}`：那一組繞物件原點的 Y 軸跟著角色身體轉；`"source":"sway"` 只跟姿勢的 `sway` |

`parts[]`（`size`、`pos`、`rot` 只能寫數字，不能用 `"$key"`）：

| 欄位 | 說明 |
|---|---|
| `shape` 必填 | `box`、`rounded_box`（`radius`）、`cylinder`（直立）、`cone`（`top` 頂底比）、`capsule`、`sphere`、`half_sphere`、`torus`、`wedge`、`tube`（`wall`）、`prefab`、`model`、`mesh`（自己建模：`"mesh": {"base": …, "ops": […]}`，細節要 `feature:自己建模`；建之前用 `POST /api/mesh` 量）。曲面可加 `segments` 3–64 |
| `size` 必填 | [x,y,z] m，每邊 0–50；形狀剛好填滿這個方框（`mesh` 可省略） |
| `pos` / `rot` | 方框中心 m／XYZ 度，物件座標 |
| `color` | `RRGGBB`（可加 `#`），預設 `808080` |
| `material` | `wood`、`wood_dark`、`lacquer`、`fabric`、`leather`、`carpet`、`plaster`、`concrete`、`marble`、`paper`、`rubber`、`plastic_glossy`、`ceramic_glossy`、`metal_painted`、`metal_brushed`、`metal_polished`、`chrome`、`mirror`、`glass_clear`、`glass_frosted`、`sheer`。寫了它，`metallic`/`roughness` 由材質決定 |
| `metallic` / `roughness` | 沒寫 `material` 時用；`metallic` 寫 0 或 1，預設 0／0.5 |
| `what` | 零件是什麼（`table_top`、`table_leg`、`cushion`、`chair_frame`、`wall`、`lamp_shade`…），檢查工具用來核對材質 |
| `group` | 同組一起動；沒寫 = 固定組 |
| `emissive` / `emissive_strength` | 自發光色 `RRGGBB`／倍數 0–20 |
| `light` | 真的燈：`{"type":"point"\|"spot"\|"area_strip","kelvin":2700,"intensity":100,"range":4}`；細節要 ``feature:物件 `props` `` |
| `cast_shadow` | 預設 true；燈罩、燈泡、玻璃寫 false |
| `prefab` | `shape:"prefab"` 時：`office_chair`、`desk_lamp`、`floor_lamp`、`pendant_lamp`、`monstera`、`potted_plant`、`book_row`、`mug`、`keyboard`、`headphones`、`cushion`、`picture_frame`、`soft_box`、`throw`；顏色材質寫在 `slots`，選項寫在 `params`（各自的槽和選項要 ``feature:物件 `props` ``） |

`poses[]`：

| 欄位 | 說明 |
|---|---|
| `row` 必填 | 角色列（0 起） |
| `hips` | 腰在角色座標的位置 [x,y,z] m，地板 0；坐下 ≈ 座面頂 + 0.1–0.15、往後約 0.04 |
| `bones` | VRM 骨骼名 → [X,Y,Z] 度，在面向 +Z 的標準姿勢上量；寫了的骨骼蓋過動作，其餘照動作和追蹤 |
| `turn` / `body_to_hips` | 整個人繞 Y 轉幾度／上半身扭轉移到腰的比例 0–1（要椅子跟著轉時用 1） |
| `sway` / `loop` | 自己慢慢晃／每隔一陣子做一個動作再回來；細節要 ``feature:姿勢 `poses` `` |

角度方向：大腿 X 負 = 往前抬（−85 ≈ 坐著水平），小腿 X 正 = 往後彎，Z 讓腿外張（左正右負）。骨骼名：`hips`、`spine`、`chest`、`upperChest`、`neck`、`head`、`left/rightUpperLeg`、`…LowerLeg`、`…Foot`、`…UpperArm`、`…LowerArm`、`…Hand`。

## 最小範例（角色右前方一張邊桌）

```json
{"id": "side-table", "title": "邊桌", "icon": "桌", "request": "旁邊放一張小桌子",
 "props": [{"id": "table", "attach": {"to": "character", "row": 0}, "offset": [-0.6, 0, 0.3],
  "parts": [
   {"shape": "rounded_box", "radius": 0.004, "size": [0.5, 0.03, 0.5], "pos": [0, 0.535, 0], "color": "#8A6A4A", "material": "wood", "what": "table_top"},
   {"shape": "cylinder", "size": [0.05, 0.52, 0.05], "pos": [0, 0.26, 0], "color": "#3A3A3C", "material": "metal_painted", "what": "table_leg"},
   {"shape": "cylinder", "size": [0.36, 0.02, 0.36], "pos": [0, 0.01, 0], "color": "#3A3A3C", "material": "metal_painted", "what": "table_leg"}]}]}
```

## 帶姿勢的範例（坐在會跟身體轉的椅子上，精簡自 gaming-chair.json）

```json
{"id": "swivel-chair", "title": "旋轉椅", "icon": "椅", "request": "角色坐在椅子上，跟著身體轉",
 "params": [
  {"key": "body_follow", "label": "跟著身體轉", "type": "float", "min": 0, "max": 1, "step": 0.05, "value": 1},
  {"key": "hips_height", "label": "坐的高度", "type": "float", "min": 0.64, "max": 0.70, "step": 0.01, "value": 0.67}],
 "props": [{"id": "chair", "attach": {"to": "character", "row": 0},
  "follow": [{"group": "swivel", "row": 0, "amount": "$body_follow"}],
  "parts": [
   {"shape": "cylinder", "size": [0.6, 0.04, 0.6], "pos": [0, 0.02, 0], "color": "#3A3A3C", "material": "metal_painted", "what": "chair_frame"},
   {"shape": "cylinder", "size": [0.055, 0.4, 0.055], "pos": [0, 0.22, 0], "color": "#C4C7CA", "metallic": 1, "roughness": 0.2, "what": "chair_frame"},
   {"shape": "prefab", "prefab": "soft_box", "size": [0.54, 0.1, 0.52], "pos": [0, 0.47, 0], "params": {"puff": 0.6, "sag": 0.3}, "slots": {"fabric": {"color": "#3A3836", "material": "leather"}}, "group": "swivel", "what": "cushion"},
   {"shape": "prefab", "prefab": "soft_box", "size": [0.54, 0.86, 0.12], "pos": [0, 0.98, -0.3], "rot": [-10, 0, 0], "params": {"puff": 0.3}, "slots": {"fabric": {"color": "#3A3836", "material": "leather"}}, "group": "swivel", "what": "cushion"}]}],
 "poses": [{"row": 0, "hips": [0, "$hips_height", 0], "body_to_hips": "$body_follow",
  "bones": {"leftUpperLeg": [-85, 0, 4], "rightUpperLeg": [-85, 0, -4], "leftLowerLeg": [85, 0, 0], "rightLowerLeg": [85, 0, 0],
            "leftUpperArm": [-4.8, 9.7, -52.1], "rightUpperArm": [-4.8, -9.7, 52.1],
            "leftLowerArm": [81.8, -36.3, 80.3], "rightLowerArm": [81.8, 36.3, -80.3]}}]}
```

會轉的部分（`swivel` 組）要繞物件原點擺。腰高度的數字依角色身材不同，寫個大概就好：送出時視窗會照這個角色自動調。

## 改、刪、復原

- 改：改好整份，用同一個 `id` 再送一次，整包取代舊的。卡片開關狀態保留；旋鈕值以這次送的 `value` 為準。
- 只調旋鈕：`POST /api/window/node?id=ai/<功能 id>&param=<key>`，body 是數字（如 `30`）。
- 刪：`POST /api/window/feature/remove?id=<功能 id>`（連卡片一起拿掉）。
- 復原：`POST /api/window/undo`（MCP `yugodo_undo`），每次送出都是一步。
- 控制介面不寫檔：要留下來，請使用者在視窗按儲存（Ctrl+S）。

## 送出後看什麼

成功回 `{"ok": true, "message": "feature <id> is on", "motion_check": {...}}`。

- `motion_check`：這包碰到的角色，坐姿和來回動作在背景擺一遍量穿模和支撐。沒過關的角色視窗會先自動調：只調角色（腰的位置、姿勢裡已寫的角度、走動站點、管姿勢的旋鈕和它的範圍），家具一個都不動，和這包同一步復原；`fitted` 一行一個調了什麼。只有旋鈕、沒有物件也沒有姿勢的包不附；`?fit=0` 不自動調，`?check=0` 連驗都略過。
- `ok: false`：自動調過還是不過。`summary`（最多 8 行，`more` 是還有幾行）是剩下的問題，`notes` 是卡在哪；照它改設計（換坐法、改座面高度或位置）再用同一個 `id` 送一次。
- 量測表（`measured after the change`，或 `GET /api/window/measure?things=<功能 id>`）：角色現在是坐是站、坐在哪個物件上、手上拿著什麼，每個物件多大、放在什麼上面、離角色多遠、有沒有入鏡。拿這些數字對照使用者要的；`!` 開頭的行是問題（東西接在手上卻離手太遠、物件大半在畫面外或被擋住、角色懸空）。
- 換角色（`yugodo_set_character`）之後視窗會照新身材再調一次。用控制介面搬了家具或改了姿勢，就自己呼叫 `POST /api/window/motion-fit?row=<角色>&apply=1&brief=1`。
- 交件條件：`GET /api/window/motion-check` 回 `ok: true`（坐姿、來回動作、搖擺兩端、每個旋鈕最小最大、走動每個站點全過）。`row=N` 只驗一個角色。
- 再看畫面：`yugodo_feature` 已附小圖；要大圖用 `GET /api/window/frame.png`（MCP `yugodo_screenshot`）。驗證量不到的：東西有沒有被手拿住、角色之間互穿、走路途中，拉近看。
- 物件實際位置：`GET /api/window` 的 `features.props`（`position`、`yaw_deg`）、`features.poses`（`hips`、`left_knee`、`body_turn_deg`）。

## 常見錯誤（以程式為準）

| 情況 | 回應 |
|---|---|
| 用 GET 打 `/api/window/feature` | 405 `this path needs POST` |
| 沒有 `Content-Type: application/json` | 415 `the body must be application/json` |
| JSON 寫壞 | 400 `bad JSON: …` |
| 缺 `id`、`title`、零件缺 `shape`/`size`，或 `shape`、`material`、骨骼名、`attach.to` 拼錯 | 400 `bad feature: missing field …` / `unknown variant …` |
| `title` 空白 | 400 `feature title is empty` |
| id 不合規 | 400 `feature id "…": use 1–48 letters, digits, - or _` |
| 物件沒有零件或超過 128 個 | 400 `prop <id> needs 1–128 parts` |
| 尺寸 ≤0 或 >50、顏色不是 RRGGBB | 400 `prop <id> part <i>: …` |
| `"$key"` 指到不存在的旋鈕 | 400 `…: no parameter <key>` |
| `follow` 的 group 沒有零件 | 400 `prop <id> follow: no part in group …` |
| 骨骼名接近但打錯 | 400 `unknown bone "…": did you mean "…"?` |
| prefab 名稱、槽、選項寫錯 | 400，訊息列出可用的 |
| 視窗已有 48 個功能包 | 400 `at most 48 features` |
| 刪除不存在的 id | 400 `no feature with id …` |

每次只回第一個問題，照訊息改了再送。欄位名稱拼錯（沒列在上面的鍵）會被直接忽略、不報錯，送出後到 `GET /api/window/settings` 核對欄位有沒有進去。

## 做物件的關鍵規則

1. 底色：非金屬 `color` 亮度（0.2126R+0.7152G+0.0722B）在 45–240，黑塑膠用 `#2E2E30`–`#3A3A3C`、白漆 `#E6E4E0`–`#F0EEEA`；金屬亮度 ≥ 180（鋼 `#C4C7CA`、黃銅 `#C9A35A`）。黑色金屬外殼用 `metal_painted` 配黑塑膠色。
2. 布包的東西（座墊、靠墊、沙發框、床墊）用 `prefab: "soft_box"`；硬的邊角用 `rounded_box` 加 `radius` 0.002–0.005，曲面給夠 `segments`。
3. 照真品的構造和尺寸做，零件之間真的接觸；放在面上的東西剛好貼著（地上有地毯就整組抬高地毯厚度）。
4. 每個零件寫 `what`；大面積零件給真正的 `material`。
5. 動到位置或姿勢就做到 `motion-check` 回 `ok: true` 再回報；穿模修角色，家具不動。

## 需要更多時

用 `feature:<標題>` 取 README 的那一節（標題照下面原字）：

- `步驟`：要完整的找視窗、檢查、回報流程時。
- `格式`：要功能包最外層欄位的原始說明時。
- ``旋鈕 `params` ``：要旋鈕型別的原始說明時。
- ``物件 `props` ``：要各形狀細節、prefab 的槽和選項、材質粗糙度、燈、薄紗、玻璃、`screen` 即時螢幕、`model` 模型檔、拿在手上（`attach: bone`）的換算時。
- ``姿勢 `poses` ``：要 `sway`、`loop`、非骨骼節點（裙子、頭髮）、坐姿蓋裙子的 `colliders` 時。
- ``走動 `routines` ``：要背景角色走動、站點種類、互動時。
- `穿模：每次都要自己檢查（不要等客戶說）`：`motion-check` 狀態和回傳欄位、`motion-fit` 的調法、門檻來源、高風險接觸點、物件之間的 `contact_check` 時。
- `顏色與材質：一開始就做對（不然成品會整片黑）`：要完整的底色表和 `albedo_check` 除錯畫面時。
- `法線：做完跑驗證（要像真的東西、夠精細）`：跑 `normal-audit` 時。
- `貼圖密度：做完跑驗證（遠近都要一樣清楚）`：跑 `texel-audit`、調 `texture_scale` 或貼圖串流時。
- `粗糙度：做完跑驗證（像真的東西、像做完的成品）`：跑 `rough-check`、查 `what` 可用名稱時。
- `烘焙光：做完跑驗證（不能有塊狀、十字、菱形）`：牆、窗簾上出現塊狀光斑時。
- `造型與構造：做完跑驗證（這是不是一件真的東西）`：做精細物件、跑 `bench.py` 時。
- `常見的情境怎麼拼`：要電競椅、桌子、講台、跪坐的組法參考時。
- `限制（目前）`：要確認目前做不到的事時。
