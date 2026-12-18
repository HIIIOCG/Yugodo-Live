# Yugodo 控制介面路徑索引（給 AI）

視窗的控制介面在 `http://127.0.0.1:4191`（多開時 4192 起依序往後；這是正式版，開發版用 4250–4265、測試版 4270–4285，`GET /api/window` 的 `label`／`channel`／`version` 說是哪一版）。路由以 `src/server.rs` 的 `route_body` 為準；細節見 `docs/api.md`。

## 怎麼呼叫

- 有專用工具的功能（標「→」）直接用那個工具。其他路徑：讀取用 `yugodo_api_get(path)`（GET），修改用 `yugodo_api(path, body)`（POST）。`path` 含 query，從 `/api/` 開始。
- 讀取的路徑用 GET，會改視窗的路徑用 POST。方法用錯回 405。兩種都收的：`settings`、`objects`、`texture-stream`、`output`、`tracking/iphone/pair`（GET 讀、POST 改）。`suggestions` 用 GET 讀，要點泡泡是另一條 `suggestions/action`（POST）。
- body 一律 JSON（`Content-Type: application/json`，上限 256 KB）。MCP 會自動帶上。
- 身分：MCP 第一次呼叫時自動 `POST /api/agents/join`，之後每個請求帶 `X-Agent`，遇到 401 自動重新登記。用 MCP 時 AI 只管路徑和參數。
- 會改畫面的工具（`yugodo_set_character`、`yugodo_camera`、`yugodo_light`、`yugodo_set`、`yugodo_feature`、`yugodo_undo`、`yugodo_api` 的 POST）回覆都附「量測表」（`measured after the change`）：舞台現在的樣子寫成幾行數字，`!` 開頭的是問題。`yugodo_feature`、`yugodo_set_character` 另附一張小圖；其他工具要圖傳 `preview: true`，或用 `yugodo_screenshot`（縮成 JPEG，較省）。
- 使用者想自己按按鈕操作（要面板、遙控器，或用手機）時用 `yugodo_panel`：在對話裡顯示控制面板；不能顯示面板的 app 會回視窗狀態和一張圖。
- 出錯回 `{"error": "..."}`（英文）。視窗沒開回 409，視窗沒回應回 504。

## 視窗與狀態

- `GET /api/window/stage` → `yugodo_status`：舞台卡，動手前先讀這張。單位和方向的約定、量測表（台上有什麼、姿勢、鏡頭拍到什麼、光、`!` 開頭的問題）、可以載入的角色（含身高）和場景檔、每個節點現在的值。
- `GET /api/window` → `yugodo_status(full=true)`：視窗的原始狀態（JSON）。角色、鏡頭 `view`、光 `light`、`features`、`workspace`、`agents`、`grade`（測光的色溫與曝光）、`crowd`、`traffic`、`pet`、`undo`/`redo` 步數、`last_error`、效能、`views`（視角書籤）。
- `GET /api/window/frame.png` → `yugodo_screenshot`：3D 區畫面，不含介面。
- `GET /api/window/suggestions` → `yugodo_suggestions`：視窗現在給使用者的建議（自動介面，最多五個：連手機做臉部追蹤、用 webcam 捕捉身體動作、換角色、換場景、預覽構圖…），每個有 `id`、`title`／`hint`／`prompt`（`zh-TW` 和 `en`）和點下去做什麼（`action`）；`menu` 是使用者實際看到的樣子：首頁有四個設定操作和一個返回最近操作者聊天的文字連結，後續每輪最多四項（`rounds`，第一輪最後一顆永遠是「與 AI 對話」），`path` 是視窗現在在哪一輪。使用者問「接下來可以做什麼」時讀它。只讀；沒開視窗時工具回 `open: false`、空清單和空的 `menu.rounds`。
- `POST /api/window/bubbles` → `yugodo_bubbles`：讀取當前 revision 後，提交兩至三顆含 round 或 prompt 的建議泡泡。空選項恢復自動建議。
- `POST /api/window/suggestions/action?do=run|dismiss&id=&revision=[&choice=]`：替使用者做最後一層泡泡的事（`choice` 是角色清單或場景清單裡的名稱，或 `body`／`face`／`keep`）或關掉一個建議；`do=enter&round=&revision=`／`do=back` 讓視窗的泡泡換到另一輪，`do=collapse`／`expand` 收合；`do=reset` 重新顯示關掉和做完的，`do=enable`／`disable` 是自動介面的開關。`revision` 過期回 409 並附最新清單。平常換角色、換鏡頭直接用專用工具，條件滿足泡泡會自己收起來。
- `GET /api/window/measure?things=all|names|<功能 id>&brief=1&check=1`：量測表。每個角色的姿勢（站、坐、躺、跪、蹲、彎腰）和坐或站在什麼上面、手上拿什麼；每個功能包物件的大小、放在哪、離角色多遠；鏡頭景別、頭在畫面哪裡、被什麼擋住；光從角色的哪一側來；畫面亮度（0–1）、冷暖（紅減藍）、跟你上次量的時候比變了多少。`table` 是同樣內容的幾行字，`flags` 是問題。`check=1` 把穿模驗證（快速版）的結果也併進問題；`brief=1` 只回 `table`。
- `GET /api/window/frame.pfm`：上一張未後製的線性浮點畫面（量測用）。
- `GET /api/window/perf`：效能數字。`GET /api/window/frames`：最近 1200 張畫面的時間與狀態。
- `POST /api/window/vsync?on=1|0`：垂直同步。
- `POST /api/window/overlay?mode=off|brief|detailed`：效能顯示。
- `POST /api/window/transparent?on=1|0`、`POST /api/window/pin?on=1|0`：透明模式、釘選在最上層。
- `POST /api/window/reload`：重新建置並換成新版視窗。
- `POST /api/window/close?save=0`：關視窗（不帶 `save=0` 會問使用者要不要存）。
- `POST /api/window/tutorial?on=1|0&step=N&lang=en|zh-TW`：教學卡片（8 步）。

## 角色

- `GET /api/models` → `yugodo_models`：可載入的角色清單，每個附身高（公尺）。
- `GET /api/model?name=`：單一模型的完整資料。
- `POST /api/window/model?name=` → `yugodo_set_character(name)`：換角色。
- `POST /api/window/model/import?path=&row=` → `yugodo_set_character(path,row)`：把 .vrm 複製進工作資料夾並放到第 `row` 行。
- `GET /api/window/objects?row=`：角色的物件清單。`POST /api/window/objects?row=&key=&visible=1|0`：顯示／隱藏一個物件。
- `GET /api/render.png?name=&preset=&yaw=&pitch=&dist=&w=&h=&bg=&light_az=&light_el=`：在背景單獨畫一個模型（不是視窗畫面）。

## 鏡頭

- `POST /api/window/view?preset=body|face&yaw=&pitch=&dist=&panx=&pany=&panz=&reset=1` → `yugodo_camera`。
- `POST /api/window/view?fixed=1&eye=x,y,z&target=x,y,z&fov=`：固定鏡頭（世界座標，公尺）；`fixed=0` 回到跟隨。
- `POST /api/window/view?save=名稱`／`recall=名稱`／`forget=名稱`：視角書籤（存、切換、刪除）。`save` 可加 `rig=1|0`，或 body `{"rig":{...}}`／`{"lights":[...]}` 設這個視角的燈組。書籤清單在 `GET /api/window` 的 `views`。

## 光與畫面

- `POST /api/window/light?az=&el=&warmth=&brightness=&reset=1` → `yugodo_light`：主光方向（度）、冷暖（−1 到 +1，正的偏暖）、亮度（級數，正的變亮）。
- 其他調色、特效的值（對比、飽和、暗角、光暈、背景色…）：`yugodo_find` 用一個詞或整句話找路徑，`yugodo_set` 改。測光結果在 `GET /api/window` 的 `grade`。
- `POST /api/window/bake?do=rebake|cancel|clear_cache`：場景光照烘焙。
- `GET /api/window/texture-stream?measure=1`、`POST /api/window/texture-stream?auto=1|0&budget_mb=&reset=1&apply=1`：貼圖自動大小。
- `GET /api/window/output`、`POST /api/window/output?spout=1|0&width=&height=&fps=&transparent=1|0`：Spout2 畫面輸出給直播軟體（也收 JSON body）。

## 設定與卡片

- `GET /api/window/find?q=&limit=` → `yugodo_find(q)`：找參數。`q` 是一個詞或使用者的整句話（中英文）；回幾行 `<節點 id>.<參數> = 現在的值 (範圍或選項) — 往上調會怎樣`，最對得上的在前。不帶 `q` 列出每個節點現在的值。
- `POST /api/window/set` → `yugodo_set(values)`：一次設多個值，算一步復原。body `{"<節點 id>.<參數>": 值, …}`，例如 `{"display/quality.contrast": 1.3, "character/0/model.yaw": 30}`。有一個不對就整批不做，錯誤訊息列出最接近的路徑。
- 路徑長這樣：`display/quality.<調色或特效>`、`light.azimuth`、`camera.yaw`、`character/0/model.x`（0 是第一個角色）、`character/0/expressions.expression`、`character/0/idle.speed`、`scene.file`。
- `GET /api/window/settings`：全部設定的原始 JSON（`characters`、`scene`、`camera`、`light`、`ai_cards`、`features`、`fx`…）。`POST /api/window/settings`：JSON merge patch，例如 `{"camera":{"yaw":30}}`。
- `GET /api/window/nodes`：每張卡片的節點與參數描述，18 KB；要找一個值用 `find`。`POST /api/window/node?id=&param=`：改一個節點參數，body 是 JSON 值（例如 `30`）。
- `POST /api/window/card`：新增或替換 AI 卡片，body `{"id","title","icon","enabled","params":[...]}`。`POST /api/window/card/remove?id=`：移除。
- `POST /api/window/workspace?name=`：切到左選單清單裡的工作資料夾。目前的工作資料夾在 `GET /api/window` 的 `workspace`。

## 動畫與動作

- `POST /api/window/animation?run=1|0` → `yugodo_animation`：動作播放／定住。
- `POST /api/window/crowd?count=&model=&springs=1|0&near=&layout=grid|city&models=a.vrm,b.vrm|all&weights=&style=1|0`：人群（`count=0` 移除，最多 5000）。
- `POST /api/window/traffic?on=1|0&density=0~3&riders=1|0&model=`：窗外車流。
- `POST /api/window/pet?on=1|0&kind=cat&seed=`：房間裡的貓。
- `POST /api/window/input`：虛擬滑鼠／鍵盤，body 是事件陣列或 `{"events":[...]}`。

## 功能包與穿模

- `POST /api/window/feature?check=0&fit=0` → `yugodo_feature(feature)`：新增或替換功能包（家具、道具、姿勢、旋鈕卡片），格式用 `yugodo_help` topic `feature`。回應自動附 `motion_check`（`check=0` 略過）；穿模或懸空的角色會先自動調到合身（只動角色，和這包同一步復原，`motion_check.fitted` 列出調了什麼；`fit=0` 不調）。
- `POST /api/window/feature/remove?id=`：移除功能包和它的卡片。
- `POST /api/mesh`（用 `yugodo_api`）：只建不放，量一份 `shape: "mesh"` 的建模食譜（或帶 `mesh` 的零件）：大小、外框、三角形數、有沒有破洞（`closed`）、體積、每個標籤的面數和朝向、每一步之後的面數、`problems`。不用開視窗。寫法用 `yugodo_help` topic `feature:自己建模`。
- 功能包清單：`GET /api/window` 的 `features.features`（id、標題），每個物件的位置在 `features.props`、套了姿勢的角色在 `features.poses`；完整內容在 `GET /api/window/settings` 的 `features`。
- `GET /api/window/motion-check?row=&quick=1&all=1`：整段動作的穿模驗證，回 `ok: true` 才算完成。
- `POST /api/window/motion-fit?row=N&apply=1&ranges=1&merge=1&brief=1&budget_s=`：只調角色把穿模修到過關（`apply=1` 寫回，一步可復原；`merge=1` 併進你上一步，`brief=1` 只回調了什麼和還剩什麼）。送功能包和 `yugodo_set_character` 已經自動做過；用控制介面搬了家具或改了姿勢之後才需要自己呼叫。
- `GET /api/window/motion-scenario?row=N&state=&part=glb|meta|states`：一個狀態匯出成 Blender 示範用的情境。
- `GET /api/window/clipping?frames=&every_ms=&all=1`：只量目前這一格畫面的穿模。

## 復原與紀錄

- `POST /api/window/undo`、`POST /api/window/redo` → `yugodo_undo(redo)`。
- `GET /api/window/history`：復原紀錄（每步說明、來源、`author`、改了哪些參數）。

## AI 身分

- `POST /api/agents/join`（body `name`、`session`、`title`…）、`POST /api/agents/leave`、`GET /api/agents`。MCP 自動處理；`say` 參數會更新視窗裡顯示的標題。
- `POST /api/panel/ticket` 和 `/panel/...`：聊天面板在同一台電腦直連視窗（票＋Origin 白名單、即時畫面串流），見 api.md「聊天面板直連」。`yugodo_panel` 自動處理。面板上的建議泡泡走 `/panel/suggestions` 和 `/panel/suggestions/action`（同一份清單和選單）。

## 其他

- `GET /api/lan`：這台電腦的區網位址。
- `GET /api/window/tracking/iphone/pair?row=`、`POST /api/window/tracking/iphone/pair?row=&stop=1`：iPhone 臉部追蹤配對。`GET /api/window/tracking/iphone/qr.svg`：配對 QR code。

## 常見猜測的對應

| 猜的路徑 | 正確用法 |
| --- | --- |
| `/status`、`/api/status` | `GET /api/window` → `yugodo_status` |
| `/api/window/features`、`GET /api/window/feature` | 清單在 `GET /api/window` 的 `features`；完整內容在 `GET /api/window/settings` 的 `features`；`/api/window/feature` 只收 POST |
| `/props` | `GET /api/window` 的 `features.props` |
| `/grade` | 測光在 `GET /api/window` 的 `grade`；調色值用 `yugodo_find` 找、`yugodo_set` 改 |
| `/api/window/params`、`/api/window/search`、`/api/window/tree` | `yugodo_find`（`GET /api/window/find?q=`） |
| `/shots`、`/views` | 視角書籤在 `GET /api/window` 的 `views`（`yugodo_status(full=true)`）；用 `POST /api/window/view?save=`／`recall=` |
| `/workspaces` | 目前的在 `GET /api/window` 的 `workspace`；切換用 `POST /api/window/workspace?name=` |
| `/screenshot`、`/api/window/frame` | `yugodo_screenshot`（`GET /api/window/frame.png`） |
| `/api/window/camera` | `yugodo_camera`（`POST /api/window/view`） |
| `/api/window/cards` | `GET /api/window/settings` 的 `ai_cards`；每個節點現在的值用 `yugodo_find` 不帶 `q` |
| `/help`、`/api/` | 就是這份索引 |
