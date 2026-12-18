---
name: yugodo
description: 操作使用者電腦上的 Yugodo（VRM 角色即時視窗，主程式 yugodo.exe）：開啟、找到開著的視窗、換角色、調鏡頭與光、抓畫面回來確認、復原。Use when the user asks to open Yugodo, change the character, camera, light or scene in the Yugodo window, take a screenshot of it, or add a feature to it in one sentence.
---

# Yugodo 操作說明

Yugodo 是一個在使用者電腦上執行的視窗程式，同時在 `127.0.0.1` 開一個 HTTP 控制介面。你用這個介面操作它，不需要動使用者的滑鼠和鍵盤。

## 有 MCP 工具時先用工具

安裝時 `yugodo-mcp.exe register` 會把 Yugodo 登記成 MCP 伺服器（Claude 桌面 App、ChatGPT 桌面 App、Codex、Claude Code、Gemini CLI）。你看得到 `yugodo_*` 工具時，直接用它們，不用自己下 HTTP 指令；工具會自己找視窗、登記身分：

| 工具 | 做什麼 |
|---|---|
| `yugodo_windows` | 列出開著的視窗（埠、pid、角色）；只開一個視窗時不用先叫它，直接用要用的工具 |
| `yugodo_open` | 開視窗（不搶焦點），已經開著就不重開 |
| `yugodo_status` | 舞台卡，動手前先讀：台上有什麼（量到的姿勢、鏡頭拍到什麼、光、`!` 開頭的問題）、可以載入的角色和身高、每個值現在多少。`full: true` 是含效能數字的原始狀態 |
| `yugodo_models` | 角色清單，每個附身高（公尺） |
| `yugodo_find`、`yugodo_set` | 找參數：`q` 給一個詞或使用者的整句話，回路徑、現在的值、範圍、往上調會怎樣。設值：`values` 是 `{"路徑": 值, …}`，一次設多個算一步復原 |
| `yugodo_suggestions` | 讀視窗現在給使用者的建議（自動介面：連手機做臉部追蹤、用 webcam 捕捉身體動作、換角色、換場景、預覽構圖…），每個附一句使用者可以說的話；`menu` 是使用者看到的泡泡（首次收在主角肩側圓球，點開後顯示操作及返回最近操作者的「與 AI 對話」文字連結）。使用者問「接下來可以做什麼」時用。只讀 |
| `yugodo_bubbles` | 根據使用者剛才說的話更新舞台選項。先讀建議取得 revision，再送兩至三個含 label 和 round 或 prompt 的選項 |
| `yugodo_set_character`、`yugodo_camera`、`yugodo_light`、`yugodo_animation` | 換角色、鏡頭、光（方向、冷暖 `warmth`、亮度 `brightness`）、動作定住／繼續 |
| `yugodo_screenshot` | 抓 3D 畫面回來看（預設 768 寬）。會改畫面的工具改完都回量測表（台上現在的樣子寫成數字，`!` 開頭的是問題），拿數字對照使用者要的就好；要看細節或使用者要圖時才用 |
| `yugodo_undo` | 復原（`redo: true` 重做） |
| `yugodo_feature` | 送出或取代功能包（家具、物件、姿勢、動作），附小圖和穿模檢查結果 |
| `yugodo_help` | 內建說明：topic `api` 是所有控制介面路徑，`feature` 是功能包精簡說明，`feature:<標題>` 是完整說明的一節 |
| `yugodo_api_get`、`yugodo_api` | 其他控制介面指令：讀的用 `yugodo_api_get`（GET，例如 `motion-check`、`history`），改的用 `yugodo_api`（POST，例如 `motion-fit`）；路徑清單在 `yugodo_help` |

會改東西的工具都可以帶 `say`：用使用者的語言一句話說你在做什麼，會顯示在 Yugodo 視窗右上角你的標籤上。

好幾個視窗開著時，工具會回錯誤並列出來；問使用者要哪一個，之後每次帶 `port`。沒有工具時照下面的 HTTP 指令做，效果一樣。

## 有新版時：先問再更新

`yugodo_windows`、`yugodo_open` 的回應裡有 `update` 欄位，或這次對話第一個工具的回應多一段「A newer Yugodo is out」，就表示 GitHub 上有比使用者裝的更新的版本（MCP 一天最多查一次）。這時：

1. 先不做使用者要的事，用使用者的語言、一兩句話說新版多了什麼（從 `update.notes` 挑重點，不要整段貼），問「要現在更新嗎？」。
2. 使用者說好，才照 `update.how` 做：請他在 Yugodo 視窗按 Ctrl+S 存檔並關掉視窗（他同意的話可以送 `POST /api/window/close`，視窗會自己問要不要存），再跑 `update.how` 第二步的指令，讀它印出的 `YUGODO_RESULT`。跑完請他把 AI App 完全關掉再開（新的 Yugodo 工具要重開才會載入），然後重新開 Yugodo。
3. 使用者說不要，或正在直播：照舊版繼續做他要的事，這次對話不要再問。
4. 不要自己決定更新，也不要在使用者沒同意時關視窗。

沒有 MCP 工具時自己比：

```powershell
$cur = (Get-Content "$yh\VERSION.txt" | Where-Object { $_ -like 'version *' }) -replace '^version\s+', ''
$rel = Invoke-RestMethod -UseBasicParsing -Headers @{ 'User-Agent' = 'yugodo' } https://api.github.com/repos/HIIIOCG/Yugodo-Live/releases/latest
"installed: $cur  latest: $($rel.tag_name)"; $rel.body
```

`VERSION.txt` 沒有 `version` 那行，就是 0.1.1 或更舊的版本。更新的指令是 `irm https://raw.githubusercontent.com/HIIIOCG/Yugodo-Live/main/install.ps1 | iex`（不用管理員權限，使用者的角色和設定會保留）。

## 安裝位置

- 預設在 `%LOCALAPPDATA%\Yugodo`；有 `%USERPROFILE%\Yugodo` 時是那裡（在會虛擬化 AppData 的 App 裡安裝時會裝到這裡）；安裝時設了 `YUGODO_HOME` 就是那裡。下面的指令用 `$yh` 代表安裝資料夾：
  `$yh = @($env:YUGODO_HOME, "$env:USERPROFILE\Yugodo", "$env:LOCALAPPDATA\Yugodo") | Where-Object { $_ -and (Test-Path "$_\yugodo.exe") } | Select-Object -First 1`
- 讀這份說明或安裝資料夾裡的 `.md`、`.json` 時用 `Get-Content -Raw -Encoding UTF8`：都是沒有 BOM 的 UTF-8，Windows PowerShell 5.1 不加會讀成亂碼。
- 裡面有 `yugodo.exe`、`start.ps1`、`models\`、`scenes\`、`workspaces\`、`motion-assets\`、`logs\`。
- 使用者自己的角色檔放 `models\private\`（不要上傳、不要貼到別處）。

## 開啟

```powershell
powershell -NoProfile -ExecutionPolicy Bypass -File "$yh\start.ps1" -Hidden
```

- `-Hidden`：在背景開啟，只有系統匣圖示；接著在聊天裡用 `yugodo_panel` 開面板給使用者看。使用者說要看視窗、或這個 App 不會顯示面板時才顯示（`POST /api/window/show`，或 `yugodo_open` 帶 `show=true`）。
- 預設 `--focus off`：開視窗但不搶鍵盤焦點。要切到別的工作資料夾加 `-Workspace <名稱>`。
- 它會等到控制介面回應，印出一行 JSON：`{"ok":true,"pid":…,"port":4191,"url":"http://127.0.0.1:4191/",…}`。之後的指令都用這個 `port`。
- 失敗時 `ok` 是 `false`，`error` 和 `log_tail` 說明原因，完整記錄在 `logs\`。
- 有 `yugodo_open` 工具時優先用它（不帶 `show`，收在系統匣），再呼叫 `yugodo_panel`：MCP 伺服器在 App 的沙箱外執行。你的指令在沙箱裡（例如 ChatGPT 的「Work with ChatGPT」、Codex 預設權限）時，可能連不到 `127.0.0.1`，你開的程式也可能在指令結束時被關掉。
- 視窗有沒有開，以這次 `yugodo_windows` 或 `GET /api/window` 的結果為準；`logs\` 裡的舊紀錄不算。
- 真的要請使用者自己開時，請他「連按兩下 `<安裝資料夾>\yugodo.exe`」，不要叫他在 PowerShell 跑 `& "...\start.ps1"`（新電腦預設不准執行指令碼）。

## 找到開著的視窗

可以同時開好幾個視窗，各自用 4191 到 4206 其中一個埠。不知道有沒有開、開在哪個埠時，對 4191 到 4206 逐一 `GET /api/window`，有回應的就是一個視窗；回傳的 `pid` 與 `port` 用來分辨。有好幾個時問使用者要操作哪一個（可以用 `title`、`model` 描述給他聽）。

```powershell
4191..4206 | ForEach-Object {
  try { $w = Invoke-RestMethod -TimeoutSec 1 "http://127.0.0.1:$_/api/window"; "$_ pid=$($w.pid) model=$($w.model) label=$($w.label)" } catch {}
}
```

**先比對版本和管道。** 每個視窗回報 `version`、`channel`（`release` 正式版／`dev` 開發版／`test` 測試版）、`commit` 和一句 `label`（例如「Yugodo v0.1.4 正式版」），視窗標題也寫著。使用者裝的是正式版：`channel` 是 `release`、`version` 跟安裝資料夾 `VERSION.txt` 的 `version` 一樣，才是這一份。沒有 `channel` 的是 v0.1.3 或更早的舊版，問使用者要不要更新，不要拿來用。開發版（埠 4250–4265）、測試版（4270–4285）是開發者自己開的，不要動，也不要說那是使用者裝好的 Yugodo。`yugodo_*` 工具會自己做這個比對，結果裡有 `other_yugodo` 時照那幾句話告訴使用者。

## 控制指令

以下 `$p` 是埠號。會改變畫面的只接受 `POST`；帶 body 的要 `Content-Type: application/json`。錯誤回 `{"error":"..."}`（英文）。

| 要做的事 | 指令 |
|---|---|
| 舞台卡（台上有什麼、可載入的角色和身高、每個值現在多少） | `GET /api/window/stage` |
| 原始狀態（模型、視角、光、工作資料夾、錯誤、效能） | `GET /api/window` |
| 模型清單 | `GET /api/models`（`name` 是 `models` 底下的相對路徑，`height` 是身高） |
| 換模型 | `POST /api/window/model?name=vroid-hairsample-female/HairSample_Female.vrm` |
| 加入使用者給的 `.vrm` | `POST /api/window/model/import?path=<完整路徑>&row=<行>` |
| 鏡頭 | `POST /api/window/view?preset=body\|face&yaw=&pitch=&dist=&panx=&pany=&panz=&reset=1` |
| 光：方向（度）、冷暖（−1 到 +1，正的偏暖）、亮度（級數，正的變亮） | `POST /api/window/light?az=&el=&warmth=&brightness=&reset=1` |
| 找參數 | `GET /api/window/find?q=<一個詞或整句話>`：回 `路徑 = 現在的值 (範圍) — 往上調會怎樣` |
| 一次設多個值（一步復原） | `POST /api/window/set`，body `{"display/quality.contrast": 1.3, "character/0/model.yaw": 30}` |
| 動作定住／繼續 | `POST /api/window/animation?run=0\|1` |
| 全部設定的原始 JSON | `GET /api/window/settings`；改用 JSON merge patch：`POST /api/window/settings`，例如 `{"camera":{"yaw":30}}` |
| 改一個節點參數 | `POST /api/window/node?id=&param=`（body 是 JSON 值） |
| 復原／重做 | `POST /api/window/undo`、`POST /api/window/redo`；紀錄 `GET /api/window/history` |
| 切工作資料夾 | `POST /api/window/workspace?name=` |
| 抓畫面（只有 3D 區，不含介面） | `GET /api/window/frame.png` |
| 接 iPhone 臉部追蹤（畫面出現 QR code，自動找手機） | `POST /api/window/tracking/iphone/pair?row=0`；看有沒有接上 `GET` 同一個網址；中斷 `?stop=1`；QR code 圖 `GET /api/window/tracking/iphone/qr.svg` |
| 透明模式（只留角色，浮在桌面上） | `POST /api/window/transparent?on=1\|0`；狀態看 `GET /api/window` 的 `ui.transparent` |
| 關閉 | `POST /api/window/close`（有未存的修改會問使用者）；`?save=0` 不存直接關 |

```powershell
$p = 4191
Invoke-RestMethod -Method Post "http://127.0.0.1:$p/api/window/view?preset=face&yaw=20"
Invoke-RestMethod -Method Post "http://127.0.0.1:$p/api/window/light?az=-60&el=30"
Invoke-WebRequest -UseBasicParsing "http://127.0.0.1:$p/api/window/frame.png" -OutFile "$env:TEMP\yugodo-frame.png"
```

## 先報上你是誰

改畫面之前先登記，之後每個請求加 `X-Agent` 標頭。這樣使用者在視窗右上角看得到是哪個 AI、哪個對話在改，復原紀錄也記下每一步是誰做的。不要送帳號或 email。

```powershell
$join = @{ name = 'Claude Code'; agent = $env:AI_AGENT; session = $env:CLAUDE_CODE_SESSION_ID;
           host_session = $env:CLAUDE_CODE_HOST_SESSION_ID; title = '<這次在做什麼>' } | ConvertTo-Json
$me = Invoke-RestMethod -Method Post "http://127.0.0.1:$p/api/agents/join" -ContentType 'application/json; charset=utf-8' -Body ([Text.Encoding]::UTF8.GetBytes($join))
$h = @{ 'X-Agent' = $me.id }
Invoke-RestMethod -Method Post -Headers $h "http://127.0.0.1:$p/api/window/view?yaw=30"
```

- 不是 Claude Code 就把 `name` 換成自己的名字；沒有對話 id 就不給 `session`。
- 回 401 表示視窗不認得這個 id（重開過），重新 join。同一個 `session` 重新 join 拿回同一個 id。
- 做完 `POST /api/agents/leave`（帶 `X-Agent`）。

## 使用者不知道要做什麼時：開場選單

確認當前視窗、角色與控制連線後，照下方範本依序貼出五項 Markdown 清單和最後的提問，每項各占一行，保留粗體名稱與說明。開頭依實際驗證結果調整；尚未完成時只說目前進度和下一步。 使用者之後問「可以做什麼」時也可以再次顯示選單。

> 裝好了，Yugodo 的視窗已經開在你的螢幕上，現在是內附的範例角色。
>
> 接下來你可以試試：
> - **更換角色** － 給我你的角色檔路徑，或直接拖進對話裡
> - **捕捉更多動作** － 用手機或 webcam 追蹤你的臉和動作
> - **透明模式** － 背景變透明，角色浮在你的直播畫面上
> - **AI 輔助** － 想調整什麼、想加什麼新功能，都直接告訴我
> - **教學模式** － 在畫面中顯示基本操作
>
> 想從哪個開始？

第一句照實況改（不是剛裝好就說「Yugodo 已經開著，現在是 ○○ 角色」）。使用者選了之後：

- **更換角色**：`model/import` 或 `model`（上面的表）。
- **捕捉更多動作**：先問「iPhone 還是 Webcam？」，各一句：iPhone 追得最細，眨眼、嘴型、表情都抓得到，手機要裝 iFacialMocap 並和電腦連同一個 Wi-Fi；Webcam 不用裝東西，接上電腦就能用。選 iPhone 就照下面「接 iPhone 臉部追蹤」，跟使用者只講三步（裝 App、連同一個 Wi-Fi、打開 App 就好，我會自動找到你的手機）、防火牆勾「私人網路」再按「允許」，最後「連上之後跟我說一聲」。
- **透明模式**：`POST /api/window/transparent?on=1`，抓圖確認；要在直播軟體裡也透明，看「直播軟體拿畫面」。
- **AI 輔助**：這份說明和 `features\README.md` 做得到的都可以；動到位置、姿勢的要自己驗不穿模。
- **教學模式**：`POST /api/window/tutorial?on=1` 在 3D 區下方打開一步一步的教學（3D 視窗、專案資料夾、釘選和透明模式，共 8 步），跟使用者說照卡片做、做到會打勾。教學一開始用使用者安裝時的語言（安裝時寫的 `install-language.txt`），卡片右上角可以換語言；介面本身還是英文開始。`step=N` 從第 N 步開始、`lang=en|zh-TW` 指定語言、`on=0` 關掉；狀態的 `ui.tutorial` 看到第幾步、做到沒。其他功能不在教學裡，使用者直接跟你說就好。

## 接 iPhone 臉部追蹤

使用者說「用 iPhone 追蹤臉」之類的話時，一個指令就把畫面準備好：

```powershell
$r = Invoke-RestMethod -Method Post -Headers $h "http://127.0.0.1:$p/api/window/tracking/iphone/pair?row=0"
$r.pc_address      # 這台電腦在區網的 IP（App 要手動填時用）
$r.user_steps      # 要使用者自己做的步驟（英文，照意思轉述）
```

視窗會打開第 1 行角色的「臉部」卡片，顯示 QR code 和大字的電腦 IP，並開始找手機：把 iFacialMocap 的握手廣播到這個網路，哪支手機先送來臉部資料就用它，不用填手機 IP。

- **QR code 只能打開 App Store 的 iFacialMocap 頁**（裝好的話按「打開」）。iFacialMocap 和 Facemotion3d 都沒有能帶入 IP 的網址或 QR 配對功能，所以掃了不會自動開始送；開始送是靠電腦這邊自動找手機。
- 一定要**使用者自己做**的（你不能代做）：
  1. 在 iPhone 上安裝 iFacialMocap（付費 App，或免費試用版 iFacialMocapTr），iOS 問「區域網路」權限時按允許。
  2. 手機和電腦連**同一個 Wi‑Fi**，打開 App 停在主畫面。
  3. Windows 防火牆第一次跳出詢問時按允許（私人網路）。Wi‑Fi 被設成「公用網路」時收不到，要使用者到 Windows 設定改成「私人」。
- 每隔幾秒用 `GET /api/window/tracking/iphone/pair?row=0` 看 `face.phone`：有值、`face.waiting` 是 `false` 就是接上了，告訴使用者「已接上 iPhone（IP）」。
- 20 秒還沒接上：請使用者在 App 的設定把傳送目的地 IP 填成 `pc_address`（畫面上大字那個），或確認上面三步。
- 用 Facemotion3d 的人：在 App 裡選「iFacialMocap 相容」模式，其餘一樣。

## 做事的習慣

- 改完畫面就抓 `frame.png` 回來自己看一次，再告訴使用者結果。
- 每個指令都會進復原紀錄，做錯了用 `undo`，不要自己猜原來的數值。
- 存檔只能由使用者在視窗裡按（Ctrl+S）；控制介面不寫檔案。
- 不要用 PowerShell 或其他程式去綁定 4191–4206 的埠來「檢查」；直接 `GET /api/window` 就好。
- 關視窗只關你自己開的那個 `pid`，不要關使用者原本開著的。

## 直播軟體拿畫面（畫面輸出）

使用者要「直播軟體裡選得到 Yugodo 的畫面」時才做，安裝時不用主動設定。打開畫面輸出後，Yugodo 自己送出角色畫面（不含介面），不用 OBS 的視窗擷取。輸出預設是關的：**沒送 `spout=1` 就沒有「Yugodo」這個 Spout 來源**，不要只叫使用者去 OBS 選 Spout2 Capture。

| 要做的事 | 指令 |
|---|---|
| 打開 Spout 輸出（1920×1080、60 fps） | `POST /api/window/output?spout=1` |
| 背景透明（沒畫到東西的地方 alpha 0） | `POST /api/window/output?transparent=1` |
| 改解析度、幀率 | `POST /api/window/output?width=1280&height=720&fps=30`（也可以用 JSON body：`{"spout":true,"fps":30}`） |
| 關掉 | `POST /api/window/output?spout=0` |
| 狀態（送出的名字、實際幀率、錯誤） | `GET /api/window/output` |

```powershell
$p = 4191
Invoke-RestMethod -Method Post -Headers $h "http://127.0.0.1:$p/api/window/output?spout=1&transparent=1"
Start-Sleep 1
Invoke-RestMethod "http://127.0.0.1:$p/api/window/output"   # sending=true、spout_name="Yugodo"、fps_measured≈60、error=null 才算好
```

- **送出的名字**是回應裡的 `spout_name`（通常是 `Yugodo`；同一台電腦已經有別的視窗在送時是 `Yugodo 2`）。
- **解析度固定**：輸出開著時，視窗的 3D 區保持輸出的比例（旁邊留邊），畫面永遠是設定的大小，跟視窗大小無關。幀率是「最多」這麼多，視窗本身畫得比較慢時會跟著慢（`fps_measured` 看實際值）。
- **視窗不要縮到最小**：縮到最小時視窗不畫，輸出會停在最後一張。可以被別的視窗蓋住。
- 透明模式（只顯示角色的浮動視窗）裡輸出的大小跟著那個視窗走，不固定；要固定大小就用一般視窗加 `transparent=1`。
- **直播軟體這邊**：
  - OBS：要先裝 Spout2 外掛（Off World Live 的 obs-spout2-plugin，GitHub releases）。**版本要對 OBS**：OBS 33 以上用 1.14 以後的版本；OBS 32 以下只能用 1.13.0（1.14 起 OBS 32 載入會失敗）。OBS 版本看 `obs64.exe --version` 或「說明 → 關於」。之後「來源 → 新增 → Spout2 Capture」，Spout Senders 選 `Yugodo`；背景透明時 Composite mode 選「Default」。裝外掛需要使用者同意下載。
  - 其他能收 Spout 的程式（Streamlabs Desktop 的 Spout 來源、TouchDesigner、Resolume 等）一樣選 `Yugodo`。
  - Discord、YouTube 網頁直播、Zoom 這類只認「攝影機」的程式：虛擬攝影機「Yugodo Camera」還沒做好（`virtual_camera=1` 會回錯），先告訴使用者用 OBS 收 Spout，再開 OBS 的虛擬攝影機。
- 驗收：`GET /api/window/output` 的 `frames_sent` 會一直增加、`error` 是 `null`。

## 一句話加功能

使用者用一句話要一個新功能（例如「我要直播的時候有一把電競椅，角色坐在上面，跟著身體轉」）時，不用改程式、不用重開視窗：你寫一份**功能包**（JSON：用方塊／圓柱／球拼的物件、蓋過動作的姿勢、讓使用者之後自己調的旋鈕），送進正在執行的視窗。

**格式先看精簡說明**：有 Yugodo 的 MCP 工具時用 `yugodo_help`（topic `feature`）拿精簡說明，送出用 `yugodo_feature`；沒有 MCP 時讀安裝資料夾的 `features\QUICK.md`（`$yh\features\QUICK.md`）。精簡說明最後列了完整說明 `features\README.md` 的各節標題，需要哪一節再拿那一節（`yugodo_help` topic `feature:<標題>`）。範例是 `features\gaming-chair.json`（電競椅），新的功能先照它的結構改。

重點：

| 要做的事 | 指令 |
|---|---|
| 送出或取代一個功能包（同一個 `id` 會取代） | `POST /api/window/feature`，body 是功能包 JSON；格式錯回 400 和原因 |
| 拿掉 | `POST /api/window/feature/remove?id=<功能 id>` |
| 看結果（物件位置、角色姿勢、身體轉了多少） | `GET /api/window` 的 `features` |
| 已有的功能包 | `GET /api/window/settings` 的 `features` |
| 動作驗證（交件條件） | `GET /api/window/motion-check`（`row=N` 一個角色、`all=1` 連過關的狀態也列） |
| 只動角色修到過關 | `POST /api/window/motion-fit?row=N&apply=1` |
| 只量畫面上這一格 | `GET /api/window/clipping`（`frames=30&every_ms=200` 連量幾秒） |
| 調旋鈕 | `POST /api/window/node?id=ai/<功能 id>&param=<key>`，body 是數字 |

```powershell
$p = 4191
$pack = Get-Content -Raw -Encoding UTF8 "$yh\features\gaming-chair.json"
Invoke-RestMethod -Method Post -ContentType 'application/json; charset=utf-8' -Body ([Text.Encoding]::UTF8.GetBytes($pack)) "http://127.0.0.1:$p/api/window/feature"
(Invoke-RestMethod "http://127.0.0.1:$p/api/window").features | ConvertTo-Json -Depth 6
```

- 送出後看回來的畫面確認比例（`yugodo_feature` 會附一張小圖；用 HTTP 時抓 `frame.png`），不對就改數字、重送同一個 `id`。
- **穿模要自己驗，不要等客戶說**：引擎沒有碰撞。送出功能包的回應裡就有 `motion_check`（這包碰到的角色在背景擺一遍量過）；`ok: false` 就還沒做完。修：`POST /api/window/motion-fit?row=<角色>&apply=1`（只調角色的骨架和站位，家具不動；旋鈕的安全範圍在回傳的 `knob_ranges`，加 `ranges=1` 才寫回去），修不掉的看它的 `notes` 改設計。交件條件：`GET /api/window/motion-check` 回 `ok: true`（坐姿、來回動作、旋鈕兩端、走動站點全部過）。它量不到的（東西沒拿住、角色互穿、走路途中）拉近抓圖看；細節在 `features\README.md` 的「穿模：每次都要自己檢查」。
- 告訴使用者：做了什麼、右邊卡片上有哪些旋鈕，要留下來請在視窗按「儲存」（控制介面不寫檔，沒存關掉就沒了）。
- 每一步都能 `POST /api/window/undo` 復原。
