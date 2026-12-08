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

If you are using ChatGPT on the web, open the [Windows desktop app](https://chatgpt.com/download/) and paste this into a local Work or Codex conversation. The desktop AI will handle the Yugodo installation.

> **For AI assistants:** Follow the [AI installation guide](INSTALL_FOR_AI.md) for the request below. First-time setup ends when the Yugodo window shows the bundled sample character and you have verified that you can control it. If this chat cannot install programs on the user's PC (any web chat, including claude.ai with a Yugodo connector that returns an error such as 503), assume Yugodo is not installed yet and use the guide's [desktop handoff](INSTALL_FOR_AI.md#first-reply-send-the-user-to-their-desktop-ai): your first reply only says this chat cannot install it, gives the same AI's desktop app (Claude: https://claude.ai/download, then the Code tab; ChatGPT: https://chatgpt.com/download/, then Work or Codex; Gemini: Gemini CLI) and asks the user to paste the same request there. No feature list, no OBS.

```text
Please follow the official Yugodo guide to set up my 3D avatar performance: https://github.com/HIIIOCG/Yugodo-Live
```

<p align="center"><img src=".github/assets/start.gif" alt="Paste the sentence to your AI; it installs Yugodo and opens it with the sample character" width="760"></p>

## What your AI will do

1. Download and install Yugodo (or find the copy you already have).
2. Open the Yugodo window on your screen, with a character in it.
3. Make sure it can keep operating Yugodo for you from then on.

That's it. Face tracking, your own character, transparent mode or getting the picture into OBS: just ask afterwards.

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

Download v0.1.3 for [Windows x64](https://github.com/HIIIOCG/Yugodo-Live/releases/download/v0.1.3/Yugodo-windows-x64.zip) or [macOS Apple Silicon](https://github.com/HIIIOCG/Yugodo-Live/releases/download/v0.1.3/Yugodo-macos-arm64.zip). Both SHA-256 checksums are on the [release page](https://github.com/HIIIOCG/Yugodo-Live/releases/tag/v0.1.3).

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

Follow the [Windows download and pairing guide](CLAUDE_CONNECTOR.md) to connect Claude to your Yugodo window.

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

## Try it on Glama

[![HIIIOCG/Yugodo-Live MCP server](https://glama.ai/mcp/servers/HIIIOCG/Yugodo-Live/badges/card.svg)](https://glama.ai/mcp/servers/HIIIOCG/Yugodo-Live)

On [Glama](https://glama.ai/mcp/servers/HIIIOCG/Yugodo-Live) you can browse Yugodo's MCP tools, check their quality score and try the server online with the [MCP Inspector](https://glama.ai/mcp/inspector).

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

如果你用的是 ChatGPT 網頁版，先開啟 [Windows 桌面版](https://chatgpt.com/download/)，到能在本機執行指令的 Work 或 Codex 對話貼下面這句，讓 AI 安裝 Yugodo。

> **給 AI 助理**　收到下方原句時，請照 [AI 安裝指南](INSTALL_FOR_AI.md) 處理。首次設定到 Yugodo 視窗顯示內附範例角色、且你確認能操作為止。這個對話無法在使用者電腦安裝程式時（所有網頁聊天都是，包括 claude.ai 的 Yugodo 連接器回錯誤、例如 503 的情況），當成還沒安裝，照指南[轉到桌面 AI](INSTALL_FOR_AI.md#first-reply-send-the-user-to-their-desktop-ai)：第一則只說這個對話沒辦法裝，給同一家的桌面版（Claude：https://claude.ai/download ，用 Code 分頁；ChatGPT：https://chatgpt.com/download/ ，用 Work 或 Codex；Gemini：Gemini CLI），請使用者把同一句話貼過去。不要列功能、不要提 OBS。

```text
請依照 Yugodo 官方指南，幫我快速設定 3D 演出需要的畫面：https://github.com/HIIIOCG/Yugodo-Live
```

<p align="center"><img src=".github/assets/start.gif" alt="把那句話貼給你的 AI，它會裝好 Yugodo 並開出範例角色" width="760"></p>

## AI 會幫你做的事

1. 下載並安裝 Yugodo（已經裝過就直接用）。
2. 在你的螢幕上打開 Yugodo 視窗，裡面有角色。
3. 確定它之後能直接幫你操作 Yugodo。

就這樣。臉部追蹤、換成你自己的角色、透明模式、放進 OBS，之後直接跟它說就好。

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

下載 v0.1.3 的 [Windows x64 版](https://github.com/HIIIOCG/Yugodo-Live/releases/download/v0.1.3/Yugodo-windows-x64.zip) 或 [macOS Apple Silicon 版](https://github.com/HIIIOCG/Yugodo-Live/releases/download/v0.1.3/Yugodo-macos-arm64.zip)。兩個下載檔的 SHA-256 都在[發布頁](https://github.com/HIIIOCG/Yugodo-Live/releases/tag/v0.1.3)。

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

依照 [Windows 下載與配對指南](CLAUDE_CONNECTOR.md#繁體中文)，讓 Claude 連上你的 Yugodo 視窗。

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

## 在 Glama 上看看

[![HIIIOCG/Yugodo-Live MCP server](https://glama.ai/mcp/servers/HIIIOCG/Yugodo-Live/badges/card.svg)](https://glama.ai/mcp/servers/HIIIOCG/Yugodo-Live)

在 [Glama](https://glama.ai/mcp/servers/HIIIOCG/Yugodo-Live) 可以看 Yugodo 的 MCP 工具和品質分數，也能用 [MCP Inspector](https://glama.ai/mcp/inspector) 線上試用。

## HIIIO 製作

Yugodo Live 由 [HIIIO Digital](https://hiiiodigital.com/products/yugodo-live/) 製作。有問題或要回報錯誤：[support@hiiiodigital.com](mailto:support@hiiiodigital.com)，或開一個 [issue](https://github.com/HIIIOCG/Yugodo-Live/issues)。

## 致謝

- 內附的範例角色：**HairSample_Female**，VRoid Project（pixiv Inc.）以 [CC0](https://creativecommons.org/publicdomain/zero/1.0/) 釋出。來源：[OpenGameArt「VRoid Studio CC0 models」](https://opengameart.org/content/vroid-studio-cc0-models)、[pixiv VRoid 說明頁](https://vroid.pixiv.help/hc/ja/articles/4402614652569)。
- iFacialMocap、Facemotion3d、OBS、VRM 屬於各自的權利人，Yugodo 與它們沒有關係。
