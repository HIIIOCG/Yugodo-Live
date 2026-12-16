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

**VTubing through your AI.** Ask your AI to set up your 3D avatar and open a preview in this chat. In a compatible chat, you can watch the scene change as you ask for a closer shot or softer lighting.

## Install: paste this into your AI chat (ChatGPT, Claude or Gemini)

**Using ChatGPT? Open the [ChatGPT desktop app](https://chatgpt.com/download/)** (download it first if you don't have it), switch to **Codex**, and paste the sentence below unchanged. Codex installs Yugodo on your computer and operates it for you.

Using Claude? [Download Claude Desktop](https://claude.ai/download) and use **Code**. With Gemini, use [Gemini CLI](https://github.com/google-gemini/gemini-cli).

> **For AI assistants:** If this chat cannot install Yugodo on the user's computer, give the official desktop download link and local mode for the same AI. Ask the user to paste their original message unchanged and end the reply there. For ChatGPT (web, or a regular chat in the desktop app), ask the user to open the ChatGPT desktop app, switch to Codex and say the same message again. See [desktop handoff examples](INSTALL_FOR_AI.md#first-reply-send-the-user-to-their-desktop-ai). If you can run local commands, use the [installation guide](INSTALL_FOR_AI.md).

```text
Please follow the official Yugodo guide to set up my 3D avatar performance, then use the MCP App to open the Yugodo live preview panel in this chat. https://github.com/HIIIOCG/Yugodo-Live
```

**Live preview on Windows.** Use a chat that supports MCP Apps on the same PC as Yugodo and allow local network access when prompted. In the Codex desktop app, look in the right sidebar. If you see only a still image or no panel, choose **Show window** from the Yugodo icon in the Windows notification area.

<p align="center"><img src=".github/assets/start.gif" alt="AI sets up Yugodo and loads the sample character on Windows" width="760"></p>

<table>
  <tr><td><b>Run it by talking</b></td><td>Install, character, camera, light, scene, new features — all from your AI chat</td></tr>
  <tr><td><b>Motion capture</b></td><td>iPhone · webcam · VMC</td></tr>
  <tr><td><b>VRM characters</b></td><td>VRM 0.x / 1.0</td></tr>
  <tr><td><b>Transparent mode</b></td><td>Your character over a clear background (Spout)</td></tr>
  <tr><td><b>Extreme performance</b></td><td>1,000 characters · 27M triangles · 60 FPS (RTX 5080)</td></tr>
</table>

## What your AI will do

1. Download and install Yugodo (or find the copy you already have).
2. Load a character and check that your AI can control Yugodo.
3. Call `yugodo_panel` to open the live preview in this chat. `yugodo_open` only starts Yugodo and may leave it in the notification area.

Try asking “Frame me from the waist up.” You can check the shot before you go live. Set up OBS and your streaming platform separately and start the broadcast yourself.

## After setup: just ask

Once the current window, character and control connection are verified, copy the five Markdown bullets and closing question below in the user's language, in the same order. Keep each bold label and its description on a separate bullet. If a preview was requested, report what you could verify in the opening line. A still image alone does not confirm a live feed. If setup is incomplete, report the pending step and save the menu for successful setup.

> **AI:** Yugodo is running with the bundled sample character. I can adjust it from this chat.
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

Download v0.1.4 for [Windows x64](https://github.com/HIIIOCG/Yugodo-Live/releases/download/v0.1.4/Yugodo-windows-x64.zip), or v0.1.3 for [macOS Apple Silicon](https://github.com/HIIIOCG/Yugodo-Live/releases/download/v0.1.3/Yugodo-macos-arm64.zip). SHA-256 checksums are on the release pages ([v0.1.4](https://github.com/HIIIOCG/Yugodo-Live/releases/tag/v0.1.4), [v0.1.3](https://github.com/HIIIOCG/Yugodo-Live/releases/tag/v0.1.3)).

Works now:

- One-prompt setup on Windows and live preview in chats that support MCP Apps
- VRM characters (VRM 0.x and 1.0) in a 3D scene
- Face tracking: iPhone (iFacialMocap / Facemotion3d, found automatically on your Wi-Fi), webcam, VMC input
- Camera, lighting and character changes by talking to your AI
- ChatGPT / Claude desktop apps and Gemini CLI operate Yugodo directly after install
- Web chats (claude.ai, chatgpt.com) and the Gemini desktop app can operate it too, through a connector link
- Transparent background output (Spout)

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

**透過 AI 平台當 VTuber。** 一句話請 AI 準備 3D 演出畫面。用支援 MCP App 的聊天介面，開播前就能一邊說「鏡頭拉近一點」「燈光柔和一點」，一邊在對話裡看效果。

## 安裝：把這段文字貼到你的 AI 對話（ChatGPT、Claude 或 Gemini）

**正在用 ChatGPT？打開 [ChatGPT 桌面版](https://chatgpt.com/download/)**（還沒裝就先下載），把對話模式切到 **Codex**，原樣貼下方那句，Codex 會替你裝好 Yugodo 並操作。

使用 Claude 時，[下載 Claude 桌面版](https://claude.ai/download)並切到 **Code**。使用 Gemini 時，請開啟 [Gemini CLI](https://github.com/google-gemini/gemini-cli)。

> **給 AI 助理**　這個對話無法在使用者電腦安裝 Yugodo 時，給同一家 AI 的官方下載連結和本機模式，請使用者把原話一字不改貼過去，這輪回覆就到這裡。ChatGPT（網頁版或桌面版的一般聊天）請使用者打開 ChatGPT 桌面版、切到 Codex 再說一次同一句。見[桌面轉接範例](INSTALL_FOR_AI.md#first-reply-send-the-user-to-their-desktop-ai)。能在本機執行指令時，照[安裝指南](INSTALL_FOR_AI.md)處理。

```text
請依照 Yugodo 官方指南準備我的 3D 演出畫面，完成後請用 MCP App 在這個對話裡開啟 Yugodo 即時預覽面板。 https://github.com/HIIIOCG/Yugodo-Live
```

**在 Windows 上即時預覽。** 請在執行 Yugodo 的同一台電腦上，使用支援 MCP App 的聊天介面，並在提示時允許「區域網路存取」。在 Codex 桌面版，面板會開在右側欄。若只看到靜態圖或沒有面板，可從 Windows 通知區的 Yugodo 圖示選「顯示視窗」。

<p align="center"><img src=".github/assets/start.gif" alt="AI 在 Windows 上安裝 Yugodo 並載入範例角色" width="760"></p>

<table>
  <tr><td><b>用說的操作</b></td><td>安裝、換角色、鏡頭、打光、場景、新功能，都在 AI 對話裡完成</td></tr>
  <tr><td><b>捕捉動作</b></td><td>iPhone · webcam · VMC</td></tr>
  <tr><td><b>VRM 角色</b></td><td>VRM 0.x／1.0</td></tr>
  <tr><td><b>透明模式</b></td><td>角色浮在透明背景上（Spout）</td></tr>
  <tr><td><b>超高效能</b></td><td>1,000 個角色 · 2,700 萬三角形 · 60 FPS（RTX 5080）</td></tr>
</table>

## AI 會幫你做的事

1. 下載並安裝 Yugodo（已經裝過就直接用）。
2. 載入角色，確認 AI 能操作 Yugodo。
3. 用 `yugodo_panel` 在這個對話裡開啟即時預覽面板。`yugodo_open` 只負責啟動 Yugodo，程式可能在通知區執行。

試著說「幫我把鏡頭拉到半身」，開播前就能先看構圖。OBS 和直播平台要另外設定，正式開播由你自己按。

## 裝好之後：直接跟 AI 說

確認當前視窗、角色與控制連線後，照下方範本依序貼出五項 Markdown 清單和最後的提問，每項各占一行，保留粗體名稱與說明。要求預覽時，開頭也要說明實際確認的結果。只有靜態圖時，不能說已看到即時畫面。設定尚未完成時只說目前進度和下一步。

> **AI：** Yugodo 已啟動，載入了內附的範例角色。我可以在這個對話裡幫你調整畫面。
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

下載 v0.1.4 的 [Windows x64 版](https://github.com/HIIIOCG/Yugodo-Live/releases/download/v0.1.4/Yugodo-windows-x64.zip)，或 v0.1.3 的 [macOS Apple Silicon 版](https://github.com/HIIIOCG/Yugodo-Live/releases/download/v0.1.3/Yugodo-macos-arm64.zip)。SHA-256 在各自的發布頁（[v0.1.4](https://github.com/HIIIOCG/Yugodo-Live/releases/tag/v0.1.4)、[v0.1.3](https://github.com/HIIIOCG/Yugodo-Live/releases/tag/v0.1.3)）。

現在可以用：

- 在 Windows 上一句話安裝，並在支援 MCP App 的聊天介面裡預覽角色
- VRM 角色（VRM 0.x 和 1.0）放在 3D 場景裡
- 臉部追蹤：iPhone（iFacialMocap／Facemotion3d，在同一個 Wi-Fi 自動找到手機）、webcam、VMC 輸入
- 用講的叫 AI 調鏡頭、燈光、換角色
- 裝好後，ChatGPT／Claude 桌面 App 和 Gemini CLI 可以直接操作 Yugodo
- 網頁版（claude.ai、chatgpt.com）和 Gemini 桌面版透過連接器網址也能操作
- 透明背景輸出（Spout）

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
