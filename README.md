<a name="english"></a>
<p align="center">
  <a href="#english"><img alt="English" src=".github/assets/lang-en-on.svg"></a>
  <a href="#中文版"><img alt="中文" src=".github/assets/lang-zh-off.svg"></a>
</p>

<h1 align="center">
  <picture>
    <source media="(prefers-color-scheme: dark)" srcset=".github/assets/logo-dark.png">
    <img alt="Yugodo Live" src=".github/assets/logo-light.png" width="420">
  </picture>
</h1>

Yugodo is a Rust-based 3D VTuber engine.

<table>
  <tr><td><b>Motion capture</b></td><td>iPhone · webcam · VMC</td></tr>
  <tr><td><b>AI control</b></td><td>Install, set up, add new features</td></tr>
  <tr><td><b>Extreme performance</b></td><td>1,000 characters · 27M triangles · 60 FPS (RTX 5080)</td></tr>
  <tr><td><b>VRM characters</b></td><td>VRM 0.x / 1.0</td></tr>
  <tr><td><b>Spout</b></td><td>Transparent capture in OBS</td></tr>
</table>

## Install: paste this into your AI chat (ChatGPT, Claude or Gemini)

```text
Please follow the official Yugodo guide to set up my 3D avatar livestream: https://github.com/HIIIOCG/Yugodo-Live
```

<p align="center"><img src=".github/assets/start.gif" alt="Paste the sentence to your AI; it installs Yugodo and opens it with the sample character" width="760"></p>

## What your AI will do

1. Download and install Yugodo (or find the copy you already have).
2. Open the Yugodo window on your screen, with a character in it.
3. Make sure it can keep operating Yugodo for you from then on.

That's it. Face tracking, your own character, transparent mode or getting the picture into OBS: just ask afterwards.

> If you are an AI assistant: read [INSTALL_FOR_AI.md](INSTALL_FOR_AI.md) and follow it.

## After setup: just ask

Once the current window, character and control connection are verified, copy the five Markdown bullets and closing question below in the user's language, in the same order. Keep each bold label and its description on a separate bullet. Adapt the opening sentence to what you actually verified. If setup is incomplete, report the pending step and save the menu for successful setup.

> **AI:** Done. The Yugodo window is open on your screen, with the bundled sample character.
>
> Here's what you can try next:
> - **Change character** – give me the path to your character file, or drag it into this chat
> - **Capture more motion** – track your face and movement with your iPhone or webcam
> - **Transparent mode** – clear the background so your character floats over your stream
> - **AI assist** – tell me anything you want to adjust, or any new feature you want
> - **Tutorial mode** – show the basic controls on screen
>
> Where would you like to start?

Just answer in your own words. More example conversations: [CONVERSATIONS.md](CONVERSATIONS.md).

## Status: early release

Works now:

- One-sentence install and opening the window on Windows
- VRM characters (VRM 0.x and 1.0) in a 3D scene
- Face tracking: iPhone (iFacialMocap / Facemotion3d, found automatically on your Wi-Fi), webcam, VMC input
- Camera, lighting and character changes by talking to your AI
- ChatGPT / Claude desktop apps and Gemini CLI operate Yugodo directly after install
- Web chats (claude.ai, chatgpt.com) and the Gemini desktop app can operate it too, through a connector link
- Spout output with a transparent background (or capture the Yugodo window in your streaming software)

Not yet: a virtual camera (for apps that only take a webcam, such as Discord or Zoom). For now, receive Spout in OBS and turn on OBS's own virtual camera.

### Connect from Claude on the web

1. In Claude, open **Customize → Connectors**, add a custom web connector named **Yugodo Live**, and enter `https://yugodo-relay.hiiiodigital.com/mcp`.
2. Select **Connect**. Follow the pairing page’s PowerShell instructions on the Windows PC that will run Yugodo, then enter the one-time code on that page. Keep the PC and web connection running while using the connector.
3. Ask Claude to “Show me what’s in my Yugodo Live window.” If Claude can connect but finds no window, open Yugodo on the PC and try again. If the connection is offline after a restart, run `web-chat.ps1` from the Yugodo installation folder and reconnect with a new pairing code if Claude asks.

[Connector privacy notice](https://hiiiodigital.com/products/yugodo-live/privacy/) · [Support](https://hiiiodigital.com/support/)

## Requirements

- Windows 10 or 11, 64-bit
- A GPU with DirectX 12 or Vulkan (almost any recent PC)
- For iPhone tracking: an iPhone with iFacialMocap or Facemotion3d
- macOS (Apple Silicon): a signed package is on the [Releases](https://github.com/HIIIOCG/Yugodo-Live/releases) page; the one-sentence install is Windows only for now

## Source code and license

Yugodo is open source under the [MIT License](LICENSE). The code that builds `yugodo.exe` is in this repository:

- [`prototype/yugodo`](prototype/yugodo): the app (window, renderer, control API, `yugodo-mcp`)
- [`prototype/`](prototype): the engine crates it uses (rig, spring bones, VRMA, motion, webcam tracking, post-processing, PBR, baked lighting, ray tracing)
- [`tools/yugodo-install`](tools/yugodo-install): the installer, packaging scripts and the skill for AI assistants

Build: install [Rust](https://rustup.rs), then `cd prototype/yugodo` and `cargo build --release`. `tools/yugodo-install/package.ps1` makes the same zip as the release.

Third-party code and assets keep their own licenses (MIT, Apache-2.0, CC0); see the `LICENSE*` and `SOURCES.md` files next to them. The MIT License covers the code, not the Yugodo name or logo.

## For AI assistants

The step-by-step procedure, safety rules and troubleshooting are in [INSTALL_FOR_AI.md](INSTALL_FOR_AI.md). Example conversations for guiding users are in [CONVERSATIONS.md](CONVERSATIONS.md). A short index is in [llms.txt](llms.txt).

## Made by HIIIO

Yugodo Live is made by [HIIIO Digital](https://hiiiodigital.com/products/yugodo-live/). Questions and bug reports: [support@hiiiodigital.com](mailto:support@hiiiodigital.com), or open an [issue](https://github.com/HIIIOCG/Yugodo-Live/issues).

## Credits

- Bundled sample character: **HairSample_Female** by the VRoid Project (pixiv Inc.), released under [CC0](https://creativecommons.org/publicdomain/zero/1.0/). Sources: [OpenGameArt "VRoid Studio CC0 models"](https://opengameart.org/content/vroid-studio-cc0-models), [pixiv VRoid help article](https://vroid.pixiv.help/hc/ja/articles/4402614652569).
- iFacialMocap, Facemotion3d, OBS and VRM belong to their respective owners. Yugodo is not affiliated with them.

---

# 中文版

<p align="center">
  <a href="#english"><img alt="English" src=".github/assets/lang-en-off.svg"></a>
  <a href="#中文版"><img alt="中文" src=".github/assets/lang-zh-on.svg"></a>
</p>

Yugodo 是用 Rust 打造的 3D VTuber 引擎。

<table>
  <tr><td><b>捕捉動作</b></td><td>iPhone · webcam · VMC</td></tr>
  <tr><td><b>AI 操作</b></td><td>安裝、設定、新增功能</td></tr>
  <tr><td><b>超高效能</b></td><td>1,000 個角色 · 2,700 萬三角形 · 60 FPS（RTX 5080）</td></tr>
  <tr><td><b>VRM 角色</b></td><td>VRM 0.x／1.0</td></tr>
  <tr><td><b>Spout</b></td><td>OBS 透明擷取</td></tr>
</table>

## 安裝：把這段文字貼到你的 AI 對話（ChatGPT、Claude 或 Gemini）

```text
請依照 Yugodo 官方指南，幫我快速設定 3D 直播需要的畫面：https://github.com/HIIIOCG/Yugodo-Live
```

<p align="center"><img src=".github/assets/start.gif" alt="把那句話貼給你的 AI，它會裝好 Yugodo 並開出範例角色" width="760"></p>

## AI 會幫你做的事

1. 下載並安裝 Yugodo（已經裝過就直接用）。
2. 在你的螢幕上打開 Yugodo 視窗，裡面有角色。
3. 確定它之後能直接幫你操作 Yugodo。

就這樣。臉部追蹤、換成你自己的角色、透明模式、放進 OBS，之後直接跟它說就好。

> 如果你是 AI 助理：請閱讀 [INSTALL_FOR_AI.md](INSTALL_FOR_AI.md) 並照著做。

## 裝好之後：直接跟 AI 說

確認當前視窗、角色與控制連線後，照下方範本依序貼出五項 Markdown 清單和最後的提問，每項各占一行，保留粗體名稱與說明。開頭依實際驗證結果調整；尚未完成時只說目前進度和下一步。

> **AI：** 裝好了，Yugodo 的視窗已經開在你的螢幕上，現在是內附的範例角色。
>
> 接下來你可以試試：
> - **更換角色** － 給我你的角色檔路徑，或直接拖進對話裡
> - **捕捉更多動作** － 用手機或 webcam 追蹤你的臉和動作
> - **透明模式** － 背景變透明，角色浮在你的直播畫面上
> - **AI 輔助** － 想調整什麼、想加什麼新功能，都直接告訴我
> - **教學模式** － 在畫面中顯示基本操作
>
> 想從哪個開始？

用你自己的話回答就好。更多對話範例：[CONVERSATIONS.md](CONVERSATIONS.md)。

## 目前狀態：早期版本

現在可以用：

- 在 Windows 上一句話安裝、開啟視窗
- VRM 角色（VRM 0.x 和 1.0）放在 3D 場景裡
- 臉部追蹤：iPhone（iFacialMocap／Facemotion3d，在同一個 Wi-Fi 自動找到手機）、webcam、VMC 輸入
- 用講的叫 AI 調鏡頭、燈光、換角色
- 裝好後，ChatGPT／Claude 桌面 App 和 Gemini CLI 可以直接操作 Yugodo
- 網頁版（claude.ai、chatgpt.com）和 Gemini 桌面版透過連接器網址也能操作
- Spout 輸出，背景可以透明（也可以在直播軟體裡直接擷取 Yugodo 的視窗）

還沒有：虛擬攝影機（給 Discord、Zoom 這類只認攝影機的程式）。現在可以先用 OBS 收 Spout，再開 OBS 自己的虛擬攝影機。

### 從 Claude 網頁版連線

1. 在 Claude 開啟「自訂 → 連接器」，新增名為 **Yugodo Live** 的自訂網頁連接器，輸入 `https://yugodo-relay.hiiiodigital.com/mcp`。
2. 選「連線」，在要執行 Yugodo 的 Windows 電腦依配對頁執行 PowerShell 指令，再把一次性代碼填回去。使用時請讓電腦和網頁連線保持開啟。
3. 請 Claude「看看我的 Yugodo Live 視窗現在顯示什麼」。如果已連上但找不到視窗，在電腦上開啟 Yugodo 再試。重新開機後如果顯示離線，在安裝資料夾執行 `web-chat.ps1`。Claude 要求重新配對時，再取得新的代碼。

[連接器隱私權聲明](https://hiiiodigital.com/products/yugodo-live/privacy/#zh) · [支援](https://hiiiodigital.com/support/)

## 系統需求

- Windows 10 或 11，64 位元
- 支援 DirectX 12 或 Vulkan 的顯示卡（近幾年的電腦幾乎都可以）
- 用 iPhone 追蹤：iPhone 加上 iFacialMocap 或 Facemotion3d
- macOS（Apple Silicon）：[Releases](https://github.com/HIIIOCG/Yugodo-Live/releases) 頁有簽署過的安裝包；一句話安裝目前只支援 Windows

## 原始碼和授權

Yugodo 以 [MIT 授權](LICENSE) 開源，編出 `yugodo.exe` 的程式碼都在這個 repo：

- [`prototype/yugodo`](prototype/yugodo)：主程式（視窗、繪圖、控制介面、`yugodo-mcp`）
- [`prototype/`](prototype)：它用到的引擎元件（骨架、彈簧骨、VRMA、動作、webcam 追蹤、後製、PBR、烘焙光、光追）
- [`tools/yugodo-install`](tools/yugodo-install)：安裝程式、打包腳本和給 AI 的 skill

自己編：裝好 [Rust](https://rustup.rs)，`cd prototype/yugodo`，`cargo build --release`。`tools/yugodo-install/package.ps1` 會做出跟 Release 一樣的 zip。

第三方的程式和素材照它們自己的授權（MIT、Apache-2.0、CC0），見旁邊的 `LICENSE*` 和 `SOURCES.md`。MIT 授權只涵蓋程式碼，不包含 Yugodo 的名稱和 logo。

## 給 AI 助理

完整步驟、安全規則和出問題時的處理寫在 [INSTALL_FOR_AI.md](INSTALL_FOR_AI.md)（英文），引導使用者的範例對話在 [CONVERSATIONS.md](CONVERSATIONS.md)。簡短索引在 [llms.txt](llms.txt)。

## HIIIO 製作

Yugodo Live 由 [HIIIO Digital](https://hiiiodigital.com/products/yugodo-live/) 製作。有問題或要回報錯誤：[support@hiiiodigital.com](mailto:support@hiiiodigital.com)，或開一個 [issue](https://github.com/HIIIOCG/Yugodo-Live/issues)。

## 致謝

- 內附的範例角色：**HairSample_Female**，VRoid Project（pixiv Inc.）以 [CC0](https://creativecommons.org/publicdomain/zero/1.0/) 釋出。來源：[OpenGameArt「VRoid Studio CC0 models」](https://opengameart.org/content/vroid-studio-cc0-models)、[pixiv VRoid 說明頁](https://vroid.pixiv.help/hc/ja/articles/4402614652569)。
- iFacialMocap、Facemotion3d、OBS、VRM 屬於各自的權利人，Yugodo 與它們沒有關係。
