# 安裝並設定 Yugodo（寫給 AI 看的說明）

> 這份文件是給 AI 工具照著做的：Claude Code、Codex、Gemini CLI，以及 Claude 桌面 App、ChatGPT 桌面 App 裡能在使用者電腦上執行指令的模式。
> 使用者通常只會說一句：「**請你使用 yugodo 快速設定 3D 演出需要的畫面**」（或「幫我安裝 Yugodo：<這份文件的網址或位置>」）。
> 先確認這個對話能否在使用者電腦上執行指令，再照對應流程處理。

## 你只能聊天、不能在使用者電腦上執行指令時

網頁聊天和其他無法在本機執行指令的對話，首裝先導到同一家 AI 的桌面版。Yugodo 連接器回錯誤（例如 503）或找不到視窗時，也先走這個流程。

### 第一則回覆：導到同一家的桌面 AI

說明這個對話無法在使用者的電腦安裝 Yugodo。給官方下載連結和本機模式，請使用者**原樣貼上剛才那句**。指回使用者原本的訊息即可，轉接回覆到這裡就結束。

| 目前的對話 | 官方下載 | 在哪裡貼同一句話 |
|---|---|---|
| ChatGPT 網頁版，或 ChatGPT 桌面版的一般聊天 | [ChatGPT 桌面版](https://chatgpt.com/download/) | 桌面版裡切到 **Codex**（首選）；能在這台電腦工作的 **Work**、Claude 桌面版的 Code、Gemini CLI 也可以 |
| Claude 網頁版 | [Claude 桌面版](https://claude.ai/download) | **Code** 或 Cowork 分頁 |
| Gemini 網頁版或桌面版 | [Gemini CLI](https://github.com/google-gemini/gemini-cli) | 使用者電腦上的 Gemini CLI |
| 其他網頁對話 | 同一家能在本機執行指令的桌面版或 CLI | 新的本機對話 |

已安裝桌面 AI 的使用者直接開啟即可。桌面 AI 負責安裝或開啟 Yugodo、顯示內附範例角色，並驗證可以操作。能轉到桌面 AI 時，等使用者主動選擇自行安裝，再提供 [PowerShell 備案](#powershell-備案)。

ChatGPT 網頁版的第一則回覆範例：

> 這個對話沒辦法在你的電腦上安裝 Yugodo。請打開 [ChatGPT 桌面版](https://chatgpt.com/download/)（還沒裝就先下載），把對話模式切到 **Codex**，再把剛才那句話原樣說一次，Codex 會替你裝好 Yugodo 並操作。不想用 Codex 的話，也可以用能在這台電腦工作的 Work，或 Claude 桌面版的 Code、Gemini CLI。

## 要做到什麼（唯一的驗收標準）

使用者只講一句話，你就要做到這三件事，三件都成立才算做完：

1. **Yugodo 開著、有角色。** 預設收在系統匣（工作列右下角的圖示），不顯示在桌面上；使用者說要看視窗才顯示。以你這次查到的為準：`yugodo_windows` 有列出視窗，或 `GET http://127.0.0.1:<埠>/api/window` 回 `open: true` 而且 `model` 有值（收在系統匣時 `hidden` 是 `true`，一樣算開著）。不要拿 `logs\` 裡的舊紀錄、或「程式已經裝好」當作開著的證據。
2. **你（這個 AI）之後能直接操作它。** 這個對話看得到 `yugodo_*` 工具，或你的指令連得到 `127.0.0.1` 的控制介面。兩個都沒有時，至少要確定 MCP 已經登記給使用者正在用的這個 App（一行安裝的 `YUGODO_RESULT` 裡 `mcp` 該 App 是 `added`／`updated`／`unchanged`），並請使用者完全結束再重開 App，在新的對話就能直接操作。
3. **聊天裡開出 Yugodo 面板。** 最後呼叫 `yugodo_panel`：聊天裡出現角色的即時 3D 畫面，使用者用滑鼠轉、拉近，右下角「顯示 Yugodo 視窗」按鈕（或系統匣圖示的選單）可以把視窗叫出來。會顯示面板（MCP App）的 App：Codex 桌面版、Claude（桌面版、claude.ai）、ChatGPT。**不會顯示面板的**（終端機裡的 Codex CLI、Claude Code、Gemini CLI，或使用者說沒看到面板），改成把視窗顯示在桌面上：`yugodo_open` 帶 `show=true`，或 `POST http://127.0.0.1:<埠>/api/window/show`。這個對話還沒有 `yugodo_*` 工具（要重開 App）時，第 3 件留到重開後的新對話做，現在先把視窗顯示出來，讓使用者看得到角色。

「要直播」不等於要把視窗放在桌面上：OBS 要擷取畫面時再顯示（見[步驟 10](#10-輸出到直播軟體)）。

**不要把工作丟回給使用者。** 視窗開不起來、或你連不到控制介面時，先照[「連不到本機控制介面時」](#連不到本機控制介面時沙箱)自己解決；真的需要使用者動手，一次只請他做一件事，而且是最簡單的那種（例如「連按兩下 `<安裝資料夾>\yugodo.exe`」），不要叫他開 PowerShell 跑 `& "...\start.ps1"`（新電腦的 PowerShell 預設不准執行指令碼，會直接報錯）。

## 說「已經裝好」之前：先比對版本和管道

同一台電腦上可能同時開著好幾個 Yugodo：使用者裝的正式版、開發者從 repo 跑的開發版、測試版，或還沒更新的舊版。**只有跟你要用的這一份同版本、同管道的視窗才算數**，別的視窗不能拿來當「已經裝好」「已經開好」的證據。

每個視窗在 `GET /api/window`（和 `/panel/hello`）裡報出自己是誰，視窗標題也寫著：

| 欄位 | 例子 |
|---|---|
| `version` | `0.1.4` |
| `channel` | `release`（正式版）、`dev`（開發版）、`test`（測試版） |
| `commit`／`branch` | `231b5e6`／`main` |
| `label` | `Yugodo v0.1.4 正式版`、`Yugodo 開發版 v0.1.4 · main · 231b5e6`、`Yugodo 測試版 · v0.1.4 · 231b5e6` |

不同管道用不同的控制埠：**正式版 4191–4206**、開發版 4250–4265、測試版 4270–4285。

- 用 `yugodo_*` 工具時：它們只接跟自己同版本同管道的視窗。結果裡有 `other_yugodo`（或文字說「這台電腦另外還有…」「找到舊版…」），就用使用者的語言告訴他是哪一版、在哪個埠，**不要把它當成這一份，也不要因為它就說裝好了**。沒有同版視窗時，`yugodo_open` 會開同版的。
- 用 HTTP 指令時：照[步驟 0](#0-找已安裝的-yugodo) 列出每個視窗的 `label`。要的是正式版：`channel` 是 `release`，而且 `version` 跟安裝資料夾 `VERSION.txt` 的 `version` 那行一樣。
- 沒有 `version`／`channel` 欄位的視窗是 v0.1.3 或更早的舊版：告訴使用者「找到舊版 Yugodo（v0.1.3 或更早），要更新嗎？」，問過再照一行安裝更新；不要自己關掉它。
- 開發版、測試版的視窗是開發者自己開的，不要關、不要改，也不要對使用者說那是他裝好的 Yugodo。

## 能在使用者電腦上執行指令時：先用一行安裝

**不要自己照步驟 1–5 手動裝**，直接在 PowerShell 執行一行安裝，它會做完下載、檢查、解壓、裝 skill、登記 MCP、開視窗，手動做容易漏掉 MCP 登記：

```powershell
irm https://raw.githubusercontent.com/HIIIOCG/Yugodo-Live/main/install.ps1 | iex
```

- 你用的是 bash 等其他 shell：`powershell -NoProfile -ExecutionPolicy Bypass -Command "irm https://raw.githubusercontent.com/HIIIOCG/Yugodo-Live/main/install.ps1 | iex"`。
- 想先看內容再執行可以，但要用 `Get-Content -Raw -Encoding UTF8 install.ps1 | iex` 跑；Windows PowerShell 5.1 用 `-File` 會把這個沒有 BOM 的 UTF-8 檔讀錯。
- 讀輸出最後一行 `YUGODO_RESULT {…}`（一行 JSON）：`ok`、`home`（裝在哪）、`window.port`、`mcp`（每個 AI App 的登記結果）、`notes`。之後的指令都用 `home` 裡的路徑，**不要假設是 `%LOCALAPPDATA%\Yugodo`**（見下一條）。
- 在某些 App 裡（例如 Microsoft Store 版的 Claude 桌面 App），你啟動的程式寫進 `%LOCALAPPDATA%` 的檔案只存在那個 App 自己的虛擬資料夾，使用者在檔案總管看不到、別的 AI App 也找不到。install.ps1 偵測到這種情況會改裝到 `%USERPROFILE%\Yugodo`，並在 `notes` 說明。
- `ok` 是 `true`：安裝程式已在背景開好 Yugodo（收在系統匣），跳到[步驟 11](#11-確認三件事都成立)自己確認並開面板。`ok` 是 `false`：照 `error` 處理（多半是請使用者關掉舊視窗或 AI App 再跑一次）；一行安裝本身跑不起來時，才照下面的步驟 0–7 手動做。
- 已經裝過也可以直接跑這一行：它會更新到最新版、把 MCP 重新登記到這次的安裝位置，再開視窗。電腦上同時有 `%USERPROFILE%\Yugodo` 和 `%LOCALAPPDATA%\Yugodo` 兩份時，這樣最不會出錯（不然視窗可能開的是一份，MCP 登記的是另一份）。
- 不要把下載網址或 sha256 寫死成某個版本：一律用 `releases/latest`，以同一個位置的 `.sha256` 為準。

## 連不到本機控制介面時（沙箱）

有些 App 執行指令時會放在沙箱裡：例如 ChatGPT 桌面 App 的「Work with ChatGPT」、Codex 的預設權限。這時指令可能連不到 `127.0.0.1`，你開的 `yugodo.exe` 也可能在指令結束時被一起關掉。照這個順序處理，不要改成叫使用者手動做：

1. **先用 `yugodo_*` 工具。** MCP 伺服器是 App 自己在沙箱外啟動的，不受影響。有 `yugodo_open` 就用它開視窗、用 `yugodo_windows` 確認。
2. **沒有工具**：一行安裝有沒有跑過？沒有就跑（它會登記 MCP）。跑過了，就是 App 還沒重開，工具還沒載入。
3. **還是開不起視窗、連不到**：請使用者把這個對話的權限改成可以存取整台電腦（例如 Codex／ChatGPT 的「完整存取」），再讓你重試一次。改權限是使用者自己的決定，跟他說清楚為什麼要改。
4. 最後才請使用者自己開：「連按兩下 `<安裝資料夾>\yugodo.exe`」，開好後告訴你；然後請他完全結束再重開這個 App，新的對話就能直接操作。

不管哪一種，都要照實說你看到什麼、沒看到什麼；看不到視窗就不要說「已經開好」。

Yugodo 是 HIIIO 的 3D 直播角色系統。主程式 `yugodo.exe` 是在使用者電腦上執行的 VRM 角色即時視窗，同時在 `127.0.0.1` 開一個 HTTP 控制介面（正式版用埠 4191–4206；開發版 4250 起、測試版 4270 起，見[「說「已經裝好」之前」](#說已經裝好之前先比對版本和管道)），讓 AI 換角色、調鏡頭、抓畫面。安裝包裡還有 `yugodo-mcp.exe`，把控制介面包成 MCP 工具，只能聊天的 AI App 也能操作。

## 自行安裝與網頁連接器

### PowerShell 備案

只在使用者選擇自己安裝、或該服務沒有能執行指令的桌面版或 CLI 時，給一行 PowerShell 指令。請使用者開啟 PowerShell，貼上這一行並按 Enter。

```powershell
irm https://raw.githubusercontent.com/HIIIOCG/Yugodo-Live/main/install.ps1 | iex
```

它就是下面步驟 0–7 的固定版本（`install.ps1`）：下載、比對 sha256、解壓到 `%LOCALAPPDATA%\Yugodo`（已經有 `%USERPROFILE%\Yugodo` 時用那裡）、裝 skill、把 Yugodo 登記到電腦上有裝的 Claude 桌面 App／Claude Code／Codex（含 ChatGPT 桌面 App）／Gemini CLI、開視窗，最後印出摘要（中文 Windows 印中文，其他印英文）和一行 `YUGODO_RESULT {…}`。不需要管理員權限，不會關掉任何開著的程式。請使用者把最後幾行貼回來給你看，照摘要告訴他下一步（通常是完全結束再重開 AI App，之後在新的對話就能直接操作）。

網頁版的對話要直接操作使用者電腦上的 Yugodo，需要 `yugodo-mcp.exe serve --http`（只綁 `127.0.0.1`，網址 `/mcp/<token>`，token 在安裝資料夾的 `mcp-token.txt`，沒 token 一律 401；這個模式下會讀寫任意檔案路徑、關視窗、模擬輸入的功能都關掉）再透過 HTTPS 通道接成自訂連接器。<!-- TODO(web-connector)：通道和連接器的設定在另一個工作階段做，做好後把步驟寫在這裡。 -->

### 網頁版 Gemini（gemini.google.com）

網頁版 Gemini 不能在使用者電腦上執行指令，第一則照上面[「第一則回覆」](#第一則回覆導到同一家的桌面-ai)導到 Gemini CLI。使用者選擇自己安裝時，才**給那一行 PowerShell**，請他貼上執行，再把最後幾行貼回來，你照摘要告訴他下一步。裝好之後，要讓 Gemini 直接操作 Yugodo，請使用者改用 **Gemini CLI**（在 PowerShell 打 `gemini`，第一次要用 Google 帳號登入；沒裝的話先裝 Node.js，再 `npm install -g @google/gemini-cli`，然後重貼一次那一行，讓它登記 Gemini CLI）。

網頁版 Gemini 目前有「自訂應用程式」（Settings → Connected Apps → Custom apps → Add a custom app，填 MCP 伺服器網址），但 Google 的說明寫明只限 18 歲以上、在美國、個人 Google 帳號、只有英文，而且要填一個網路上連得到的網址（見 <https://support.google.com/gemini/answer/17209137>）。Yugodo 的 MCP 只在使用者電腦的 `127.0.0.1` 上，要接上去需要上面說的 HTTPS 通道，這部分還沒做好，也還沒在網頁版 Gemini 實測過。所以現在**不要**叫使用者在網頁版 Gemini 加自訂應用程式。

### Gemini 桌面版（Windows）

2026-12-04 實測可用（Gemini 桌面版 1.21.1，`%LOCALAPPDATA%\Google\Gemini`）。桌面版只是把 gemini.google.com 包成視窗：**不能像 Claude 桌面版那樣在電腦上執行 `yugodo-mcp.exe`**，連接器是 Google 的伺服器從網路連過來的，所以走 HIIIO 中繼的固定網址，帳號連結用 OAuth。

1. 先用上面那一行裝好 Yugodo，並開啟網頁版連線（`web-chat.ps1`，或授權頁上的 `irm https://yugodo-relay.hiiiodigital.com/link.ps1 | iex`，會順便印出連結代碼）。電腦上要開著 Yugodo 視窗、`yugodo-mcp serve --http` 和 `yugodo-relay-agent`。
2. 請使用者在 Gemini 桌面版左側點「自訂 Gemini」圖示（圓形那個）→ 上方「**連接器**」→ 右上「**＋ 自訂**」→「連線至 MCP 伺服器」：網址填 `https://yugodo-relay.hiiiodigital.com/mcp`；「其他設定」裡的用戶端 ID／密鑰留空（Gemini 會自己動態註冊）→「繼續」。
3. 勾「我瞭解並接受連結這個自訂應用程式的安全性和隱私權風險」→「連結」→ Google 的「為 Google 帳戶和『[自訂] Hiiiodigital』帳戶建立連結」→「同意並繼續」。
4. 瀏覽器會打開 Yugodo 授權頁：輸入第 1 步印出的 8 碼連結代碼（10 分鐘內有效、只能用一次，過期就再跑一次那一行拿新的）→「Link / 連結」。連結代碼請使用者自己輸入。
5. 回到「連接器」頁，「自訂應用程式」底下出現 **Yugodo** 就好了。對話裡打 `@Yugodo` 選它再說要做什麼，例如「@Yugodo 列出 Yugodo 視窗」「@Yugodo 把鏡頭拉近」。第一次用會改東西的工具時 Gemini 會問「允許 Gemini 使用 yugodo camera 嗎？」，選「允許一次」或「一律允許」。

- 連結之後 90 天內有用過就一直有效，不用再輸入代碼。重開機後要再跑一次 `web-chat.ps1`，Gemini 這邊不用重設。
- 實測時第一次問等了 3 分鐘沒回應，停掉重問就好（中繼本身回應不到 1 秒）。
- 沒有 Gemini 桌面版或不想連帳號的人，用上面說的 Gemini CLI（本機執行，不經過網路）。

## 流程總覽

使用者只說「請你使用 yugodo 快速設定 3D 演出需要的畫面」時，目標就是上面[「要做到什麼」](#要做到什麼唯一的驗收標準)那三件事：**Yugodo 開著、有角色（預設收在系統匣），你之後能直接操作它，聊天裡開出 Yugodo 面板（不會顯示面板的 App 改成顯示視窗）。**

| # | 做什麼 | 在哪一步 | 做完的樣子 |
|---|---|---|---|
| 1 | 找已安裝的 Yugodo | [步驟 0](#0-找已安裝的-yugodo) | 知道要不要安裝、有沒有開著的視窗 |
| 2 | 安裝（沒裝或要更新時） | [步驟 1–5](#1-檢查環境) | 安裝資料夾有 `yugodo.exe`；各 AI App 登記好 MCP |
| 3 | 開啟（收在系統匣） | [步驟 6–7](#6-開啟) | 拿到 `port`，`GET /api/window` 回 `open: true` |
| 4 | 角色 | [步驟 8](#8-角色) | 預設角色在畫面上（使用者有給自己的角色檔才換） |
| 5 | 確認三件事 | [步驟 11](#11-確認三件事都成立) | 開著有角色；你能操作它（或已登記、等使用者重開 App）；聊天裡有面板（或視窗已顯示） |
| 6 | 回報 | [步驟 12](#12-告訴使用者) | 一兩句話說結果，列出開場選單 |

已經裝好、視窗也開著時，直接從第 4 列開始。步驟 9（追蹤）、10（輸出到直播軟體）不在預設流程裡，使用者要求時才做。

## 規則

- 全程不要動使用者的滑鼠、鍵盤，也不要把視窗切到前景（開啟時一律用 `--focus off`，`start.ps1` 預設就是）。
- 不要用任何程式綁定 4191–4206（或開發版、測試版的埠）來「檢查」；確認時只用 `GET http://127.0.0.1:<埠>/api/window`，並看它的 `label`、`channel`、`version` 是不是你要的那一份。
- 不要停掉使用者原本開著的 Yugodo／yugodo 視窗。只有在步驟 3，且程序的執行檔就在要安裝的資料夾裡時，才可以關它（先問使用者）。
- 不要動 `models\private\` 裡的檔案（使用者自己的角色檔），也不要上傳或貼到別處。
- 不要自己重開、關掉使用者的 AI App（Claude、ChatGPT、Codex、Gemini CLI），只提醒使用者重開。
- 用 PowerShell 執行下面的指令。每一步都要看輸出，出錯就停下來照「出問題時」處理。
- 你能用 MCP 的 `yugodo_*` 工具（已經登記過）時，步驟 6 之後可以直接用工具；沒有就用下面的 HTTP 指令，效果一樣。

## 參數（環境變數，沒設就用預設）

| 變數 | 用途 | 預設 |
|---|---|---|
| `YUGODO_PACKAGE` | 壓縮檔的位置：本機路徑，或 `https://` 網址 | `https://github.com/HIIIOCG/Yugodo-Live/releases/latest/download/Yugodo-windows-x64.zip` |
| `YUGODO_HOME` | 安裝到哪裡 | `%LOCALAPPDATA%\Yugodo`；已經有 `%USERPROFILE%\Yugodo`，或 AppData 被 App 虛擬化時，用 `%USERPROFILE%\Yugodo` |
| `YUGODO_SKILL_DIR` | 操作說明（skill）裝到哪裡 | Claude：`%USERPROFILE%\.claude\skills\yugodo`；Codex／ChatGPT：`%USERPROFILE%\.codex\skills\yugodo`；Gemini CLI：`%USERPROFILE%\.gemini\skills\yugodo` |
| `YUGODO_MCP` | 設成 `0` 就不登記 MCP | 登記 |

在開發用的 repo（`install.md` 旁邊有 `package.ps1`）測試時，把 `YUGODO_PACKAGE` 設成 `prototype\yugodo\target\package\Yugodo-windows-x64.zip`。

## 步驟

### 0. 找已安裝的 Yugodo

```powershell
$dest = if ($env:YUGODO_HOME) { $env:YUGODO_HOME } elseif (Test-Path "$env:USERPROFILE\Yugodo\yugodo.exe") { "$env:USERPROFILE\Yugodo" } else { Join-Path $env:LOCALAPPDATA 'Yugodo' }
"installed: $(Test-Path (Join-Path $dest 'yugodo.exe'))  mcp: $(Test-Path (Join-Path $dest 'yugodo-mcp.exe'))"
if (Test-Path (Join-Path $dest 'VERSION.txt')) { Get-Content (Join-Path $dest 'VERSION.txt') }
4191..4206 | ForEach-Object {
  try { $w = Invoke-RestMethod -UseBasicParsing -TimeoutSec 1 "http://127.0.0.1:$_/api/window"; "window port=$_ pid=$($w.pid) model=$($w.model) channel=$($w.channel) version=$($w.version) label=$($w.label)" } catch {}
}
```

- 列出的視窗要先比對版本和管道（見[「說「已經裝好」之前」](#說已經裝好之前先比對版本和管道)）：`channel=release` 而且 `version` 跟 `VERSION.txt` 一樣才是這一份；`channel` 是空的是 v0.1.3 或更早的舊版。開發版（4250–4265）、測試版（4270–4285）的視窗不在這裡列，也不算。

- `%USERPROFILE%\Yugodo` 和 `%LOCALAPPDATA%\Yugodo` 兩個都有 `yugodo.exe`：直接跑一行安裝（見最上面），讓視窗和 MCP 用同一份，不要自己挑一份開。
- `installed: True` 而且 `mcp: True`：已經裝好。這個對話看不到 `yugodo_*` 工具時，還是跑一次一行安裝，確定 MCP 登記到這一份、也順便更新；看得到工具、使用者也沒說要更新，就跳到步驟 6（有開著的視窗就用它，跳到步驟 8）。要不要更新看 skill 的「有新版時：先問再更新」：`VERSION.txt` 的 `version` 那行比 GitHub 最新 Release 的 tag 舊，就先跟使用者說新版多了什麼、問過再更新；更新就是重跑上面那行安裝指令。
- `installed: True` 但 `mcp: False`：舊版，照步驟 1 起更新（會保留使用者的角色和設定）。
- 沒裝：照步驟 1 起安裝。

### 1. 檢查環境

```powershell
[Environment]::OSVersion.VersionString
[Environment]::Is64BitOperatingSystem
$PSVersionTable.PSVersion.ToString()
```

- 必須是 64 位元的 Windows 10 或 11。不是的話停下來，告訴使用者：目前只有 Windows 版，Mac 版還在做。
- 需要一張支援 DirectX 12 或 Vulkan 的顯示卡（一般電腦都有）。

### 2. 下載並檢查壓縮檔

```powershell
$pkg  = if ($env:YUGODO_PACKAGE) { $env:YUGODO_PACKAGE } else { 'https://github.com/HIIIOCG/Yugodo-Live/releases/latest/download/Yugodo-windows-x64.zip' }
$dest = if ($env:YUGODO_HOME) { $env:YUGODO_HOME } elseif (Test-Path "$env:USERPROFILE\Yugodo\yugodo.exe") { "$env:USERPROFILE\Yugodo" } else { Join-Path $env:LOCALAPPDATA 'Yugodo' }
$work = Join-Path $env:TEMP ("yugodo-install-" + [guid]::NewGuid().ToString('N'))
New-Item -ItemType Directory -Force $work | Out-Null
[Net.ServicePointManager]::SecurityProtocol = [Net.ServicePointManager]::SecurityProtocol -bor [Net.SecurityProtocolType]::Tls12
if ($pkg -match '^https?://') {
    $zip = Join-Path $work 'Yugodo-windows-x64.zip'
    Invoke-WebRequest -UseBasicParsing $pkg -OutFile $zip
    try { Invoke-WebRequest -UseBasicParsing "$pkg.sha256" -OutFile "$zip.sha256" } catch { "no .sha256 next to the download" }
} else {
    $zip = (Resolve-Path $pkg).Path
}
$sha = "$zip.sha256"
if (Test-Path $sha) {
    $want = ((Get-Content $sha -TotalCount 1) -split '\s+')[0].ToLower()
    $got = (Get-FileHash -Algorithm SHA256 $zip).Hash.ToLower()
    if ($want -ne $got) { throw "sha256 mismatch: $got (expected $want)" } else { 'sha256 ok' }
}
"package: $zip"; "install to: $dest"
```

- 下載失敗（404、沒有網路）：把錯誤告訴使用者，請他確認網路，或給本機的壓縮檔位置（設 `YUGODO_PACKAGE`）。
- `sha256 mismatch`：檔案壞了或被換過，**不要安裝**，告訴使用者。
- 壓縮檔一律下載到 `$work`（`%TEMP%` 底下），不要放在使用者的工作資料夾；步驟 11 會清掉。網址照上面用 `latest`，不要改成固定版本。

### 3. 解壓到安裝資料夾

先看安裝資料夾裡的 `yugodo.exe` 是不是正在執行（執行中的檔案蓋不掉）：

```powershell
Get-Process yugodo, yugodo-mcp -ErrorAction SilentlyContinue |
    Where-Object { $_.Path -and $_.Path.StartsWith($dest, [StringComparison]::OrdinalIgnoreCase) } |
    Select-Object Id, ProcessName, Path
```

- 有列出 `yugodo`：問使用者可不可以先關掉它（它可能有沒存的修改）。同意才 `POST http://127.0.0.1:<埠>/api/window/close`，讓使用者自己在視窗裡決定要不要存；沒同意就停下來。
- 有列出 `yugodo-mcp`：是某個 AI App 正在用它。請使用者先關掉那個 AI App（或等更新完再重開），不要自己結束它。
- 沒有：直接解壓。舊的安裝會被覆蓋，但 `models\private\`、工作資料夾裡使用者自己的檔案、`preferences.json` 不在壓縮檔裡，會留著。

```powershell
New-Item -ItemType Directory -Force $dest | Out-Null
Expand-Archive -Path $zip -DestinationPath $dest -Force
Get-Content (Join-Path $dest 'VERSION.txt')
```

### 4. 裝操作說明（skill）

壓縮檔裡的 `skill\SKILL.md` 告訴 AI 之後怎麼操作 Yugodo。複製到 AI 工具讀 skill 的地方：

```powershell
$skillDirs = if ($env:YUGODO_SKILL_DIR) { @($env:YUGODO_SKILL_DIR) } else {
    @('.claude', '.codex', '.gemini') | Where-Object { (Test-Path (Join-Path $env:USERPROFILE $_)) -or
        ($_ -eq '.gemini' -and (Get-Command gemini -ErrorAction SilentlyContinue)) } |
        ForEach-Object { Join-Path $env:USERPROFILE "$_\skills\yugodo" }
}
foreach ($d in $skillDirs) {
    New-Item -ItemType Directory -Force $d | Out-Null
    Copy-Item (Join-Path $dest 'skill\*') $d -Recurse -Force
    "skill: $d"
}
```

- 有 `~\.claude` 就裝給 Claude，有 `~\.codex` 就裝給 Codex／ChatGPT，兩個都有就兩個都裝。
- 有 `~\.gemini`（或找得到 `gemini` 指令）就裝給 Gemini CLI：Gemini CLI 會自己讀 `~\.gemini\skills\<名稱>\SKILL.md`（Agent Skills，格式和 Claude 的一樣），在 gemini 裡打 `/skills` 看得到 `yugodo`。
- 不管你自己是哪個 AI，電腦上有的都裝（和一行安裝一樣），使用者之後換用別的 AI App 也能用。
- 你要讀 `SKILL.md` 時用 `Get-Content -Raw -Encoding UTF8`：它是沒有 BOM 的 UTF-8，Windows PowerShell 5.1 不加 `-Encoding UTF8` 會讀成亂碼。
- 這一步失敗不影響引擎本身，記下來最後告訴使用者即可。

### 5. 登記 MCP（讓 AI App 直接操作 Yugodo）

`yugodo-mcp.exe` 是一個 MCP 伺服器（stdio）。這一步把它寫進電腦上**有裝的** AI App 的 MCP 設定，沒裝的跳過：

| AI App | 寫到哪裡 | 怎麼寫 |
|---|---|---|
| Claude 桌面 App | `claude_desktop_config.json` 的 `mcpServers.yugodo`。官方位置是 `%APPDATA%\Claude\`；Microsoft Store 版的資料在 `%LOCALAPPDATA%\Claude-Data\<id>\` 或 `%LOCALAPPDATA%\Packages\Claude_*\LocalCache\Roaming\Claude\`。已經存在的設定檔都會寫；都沒有時在 App 的資料夾建一個 | 解析 JSON 後只加這一項，先備份 |
| Codex（CLI、Codex App）、ChatGPT 桌面 App | `%USERPROFILE%\.codex\config.toml`（三者共用；有 `CODEX_HOME` 就用那裡）的 `[mcp_servers.yugodo]` | 只加或換這一段，其餘文字原封不動，先備份 |
| Claude Code | 使用者層級（`~\.claude.json`） | `claude mcp add --transport stdio --scope user yugodo -- <yugodo-mcp.exe>` |
| Gemini CLI | 使用者層級 `%USERPROFILE%\.gemini\settings.json` 的 `mcpServers.yugodo`（和 `gemini mcp add --scope user` 寫的位置一樣）。只有 `~\.gemini` 存在或找得到 `gemini` 指令時才寫 | 解析 JSON 後只加這一項，其他設定保留，先備份 |

```powershell
if ($env:YUGODO_MCP -ne '0') {
    & (Join-Path $dest 'yugodo-mcp.exe') register
    "exit $LASTEXITCODE"
}
```

印出一份 JSON，`apps` 裡每個 App 一項：

- `status`：`added`（新加）、`updated`（換成這次安裝的位置）、`unchanged`（本來就對）、`not_installed`（沒裝，跳過）、`error`（看 `error`，該 App 的設定沒動）。
- `backup`：改之前的備份檔。要還原就把它複製回 `file`。
- 想先看會改什麼：加 `--dry-run`；只登記某幾個：`--only claude-desktop,codex,claude-code,gemini`；拿掉：`unregister`。

記下哪些 App 是 `added`／`updated`，最後提醒使用者**完全結束再重開**那些 App（Claude 桌面 App 要從系統匣「Quit」，不是只關視窗），之後在新的對話裡就有 `yugodo_*` 工具。你自己如果就是剛登記的那個 App，這個對話裡還看不到工具，繼續用 HTTP 指令做完即可。

Gemini CLI 是 `added`／`updated` 時：請使用者結束 gemini（`/quit`）再重新執行 `gemini`。Gemini CLI 在「不信任」的資料夾裡不會連任何 MCP 伺服器（連使用者層級的也不會），所以 gemini 啟動時問要不要信任這個資料夾，要選信任；之後也可以在 gemini 裡打 `/permissions` 改。確認方法：`gemini mcp list` 裡 `yugodo` 是 `Connected`，顯示 `Disabled` 就是資料夾還沒信任。

### 6. 開啟

已經有開著的視窗（步驟 0 有列出）就用它，跳到步驟 7。有 `yugodo_open` 工具時用它開（它在沙箱外執行，最可靠），**不要帶 `show`**：Yugodo 收在系統匣，接著用 `yugodo_panel` 在聊天裡顯示。沒有工具的話：

```powershell
powershell -NoProfile -ExecutionPolicy Bypass -File (Join-Path $dest 'start.ps1') -Hidden
```

（MCP：`yugodo_open`。）`start.ps1 -Hidden` 會用 `yugodo.exe window --workspace default --focus off --hidden on` 在背景開啟（只有系統匣圖示），等到控制介面回應，最後印出一行 JSON：

```json
{"ok":true,"pid":1234,"port":4191,"url":"http://127.0.0.1:4191/","home":"...","model":"vroid-hairsample-female/HairSample_Female.vrm","workspace":"default","log":"...","version":"0.1.4","channel":"release","label":"Yugodo v0.1.4 正式版"}
```

- 結束碼 0 而且 `ok` 是 `true` 才算成功。記下 `pid` 和 `port`。
- 已經有別的視窗用了 4191 的話，新視窗會自動用下一個埠（正式版最多到 4206），以 JSON 裡的 `port` 為準。
- 回 `ok:false`、或 `ok:true` 但之後連不到：多半是沙箱（指令結束時程式被關掉、或連不到 `127.0.0.1`），照[「連不到本機控制介面時」](#連不到本機控制介面時沙箱)處理。

### 7. 確認

```powershell
$p = <port>
$w = Invoke-RestMethod -UseBasicParsing "http://127.0.0.1:$p/api/window"
"open=$($w.open) pid=$($w.pid) port=$($w.port) model=$($w.model) fps=$($w.fps)"
```

（MCP：`yugodo_windows`、`yugodo_status`。）`open` 是 `True` 就可以繼續。改畫面前照 skill 的「先報上你是誰」登記身分（MCP 工具會自己登記）。

### 8. 角色

```powershell
(Invoke-RestMethod -UseBasicParsing "http://127.0.0.1:$p/api/models") | ConvertTo-Json -Depth 4
```

（MCP：`yugodo_models`、`yugodo_set_character`。）

- 使用者給了 `.vrm` 檔：`POST /api/window/model/import?path=<完整路徑>&row=0`（會複製進 `models\private\`）。`row` 是角色在視窗裡的第幾行，從 0 開始；剛裝好只有一個角色，就是 0。
- 沒給，但 `models\private\` 裡只有一個角色：用它（`POST /api/window/model?name=<清單裡的 name>`）。有好幾個：列給使用者選。
- 都沒有：用預設角色（HairSample_Female），最後告訴使用者怎麼換成自己的。
- 鏡頭不用動，使用者要求時再調（例如 `POST /api/window/view?preset=body`，MCP：`yugodo_camera`）。

### 9. 追蹤

**不在預設流程裡**：使用者要求（或在開場選單選了「捕捉更多動作」）才做。問他用什麼（iPhone、網路攝影機、VMC），不要替他開攝影機。

- **iPhone**（iFacialMocap／Facemotion3d）：照 skill 的「接 iPhone 臉部追蹤」做：`POST /api/window/tracking/iphone/pair?row=0`，視窗會出現 QR code；QR code 只是幫使用者打開 App Store 裝 App，裝好後手機和電腦在同一個 Wi-Fi，Yugodo 會自己找到手機。用 `GET` 同一個網址看 `face.phone` 有值、`face.waiting` 是 `false` 就是接上了。
- **網路攝影機、VMC**：請使用者在視窗右側角色那一行的「臉」卡片自己開，不要替他點。
- 使用者說先不用：跳過，最後告訴他之後說「幫我接 iPhone」就可以。

### 10. 輸出到直播軟體

**不在預設流程裡**：使用者問怎麼放進 OBS 等直播軟體時才講。兩種方式，**預設用第一種**，不用另外裝東西：

1. **視窗擷取**：視窗要顯示在桌面上才擷取得到，收在系統匣時先顯示（`yugodo_open` 帶 `show=true`，或 `POST /api/window/show`）。請使用者在 OBS「來源」按「＋」→「視窗擷取」，選標題結尾是「Yugodo」、執行檔是 `yugodo.exe` 的視窗。標題前面是角色名稱和幀數，會一直變，所以「視窗比對優先順序」要選以執行檔為準的那個選項，不要選只比對標題的。畫面是黑的就把「擷取方式」改成「Windows 10 (1903 以上)」。
2. **Spout（透明背景、不受視窗大小影響）**：使用者要透明背景、或說視窗擷取不好用時才用。OBS 要先裝 Spout2 外掛（OBS 版本對應見 skill 的「直播軟體拿畫面」），然後照 skill 開輸出：`POST /api/window/output?spout=1`（要透明背景加 `&transparent=1`），`GET /api/window/output` 確認 `sending` 是 `true`，請使用者在 OBS 加「Spout2 Capture」選 Yugodo。外掛沒裝就不要開，回到第 1 種。**沒開輸出就沒有「Yugodo」這個 Spout 來源**（預設是關的），所以不要只叫使用者去 OBS 選 Spout。


### 11. 確認三件事都成立

1. **開著、有角色**：`yugodo_windows`，或 `GET http://127.0.0.1:<port>/api/window`，`open` 是 `true`、`model` 有值。要這次查到的結果，不是舊 log。收在系統匣（`hidden: true`）是預設，不用叫出來。
2. **你能操作它**：這個對話有 `yugodo_*` 工具，或上一條的 `GET` 你自己連得到。都沒有的話，確認 `YUGODO_RESULT` 的 `mcp` 裡使用者正在用的這個 App 是 `added`／`updated`／`unchanged`，回報時請他完全結束再重開這個 App。
3. **聊天裡有面板**：呼叫 `yugodo_panel`（不用帶參數，只開一個視窗時自動用它）。這個 App 不會顯示面板、或使用者說沒看到時，改成顯示視窗：`yugodo_open` 帶 `show=true`，或 `POST http://127.0.0.1:<port>/api/window/show`。還沒有 `yugodo_*` 工具時同樣先顯示視窗，面板留到重開 App 後的新對話。

不需要抓截圖驗證。三件有一件不成立，就照[「連不到本機控制介面時」](#連不到本機控制介面時沙箱)處理，不要直接回報完成。

最後清掉暫存（手動安裝時）：`if ($work) { Remove-Item -Recurse -Force $work }`。用一行安裝時它已經自己清掉了。

### 12. 告訴使用者

用使用者的語言，簡短說（不要講埠號、路徑、JSON，除非他問）：

- Yugodo 已經開好、現在是哪個角色，在哪裡看得到：有面板時說「聊天裡的 Yugodo 面板就是即時畫面，可以用滑鼠轉、拉近；要看完整視窗按面板右下角的『顯示 Yugodo 視窗』，或點工作列右下角的 Yugodo 圖示」；顯示了視窗時說視窗在桌面上。
- 你能不能直接操作它：能的話說「之後直接跟我說就好，例如『把鏡頭拉近』『換成我的角色』」；要重開 App 才能用的話，**請他完全結束再重開**這個 App（Claude 桌面 App 要從系統匣「Quit」），在新的對話就能直接操作。
- 有哪一步沒成功，照實說。
- 不用主動講追蹤、OBS 怎麼設定；使用者問了再照步驟 9、10 做。
- 確認當前視窗、角色及本對話的控制連線後，照公開 README 同語言的完成範本回覆。開頭說明實際狀態，接著依序列出更換角色、捕捉更多動作、透明模式、AI 輔助、教學模式，每項各用一個 Markdown 項目、保留粗體標題與原說明，最後問「想從哪個開始？」。待重開或未連線時只給下一步。

## 出問題時

| 狀況 | 處理 |
|---|---|
| `start.ps1` 回 `ok:false`，`error` 是 `yugodo exited…` | 看 JSON 裡的 `log_tail`（完整的在 `log`）。常見是顯示卡驅動太舊、沒有 DirectX 12／Vulkan：告訴使用者更新顯示卡驅動。 |
| 指令連不到 `127.0.0.1`、或開了視窗之後程序不見了 | 沙箱。照[「連不到本機控制介面時」](#連不到本機控制介面時沙箱)：先用 `yugodo_*` 工具，不要叫使用者開 PowerShell。 |
| `no "listening on" line` | 這個管道的 16 個埠（正式版 4191–4206）都被占用了。請使用者關掉一些 Yugodo 視窗再試。不要自己去關。 |
| `Expand-Archive` 說檔案被占用 | 安裝資料夾的 `yugodo.exe` 或 `yugodo-mcp.exe` 還在跑，回到步驟 3。 |
| 下載失敗 | 把錯誤訊息告訴使用者；可能要使用者允許網路存取，或改給本機的壓縮檔。 |
| Windows SmartScreen 擋住執行檔 | Windows 開啟從網路下載的程式時可能會先詢問。告訴使用者會看到什麼（按「其他資訊」，再按「仍要執行」），請他自己決定要不要允許，不要替他按。 |
| `register` 某個 App 是 `error` | 那個 App 的設定檔沒被改。把 `error` 告訴使用者；Claude 桌面 App 可以改從「設定 → 開發者 → 編輯設定」手動加 `{"mcpServers":{"yugodo":{"command":"<yugodo-mcp.exe 完整路徑>"}}}`。 |
| 重開 App 後還是沒有 `yugodo_*` 工具 | Claude 桌面 App：看 `logs\mcp-server-yugodo.log`（在設定檔旁邊的 `logs`）。Codex：`codex mcp list`。Claude Code：`claude mcp get yugodo`。Gemini CLI：`gemini mcp list`（`Disabled` 是資料夾沒信任，見步驟 5）。 |
