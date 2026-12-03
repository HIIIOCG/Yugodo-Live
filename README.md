<p align="center">
  <a href="#yugodo"><img alt="English" src=".github/assets/lang-en-on.svg"></a>
  <a href="#中文版"><img alt="中文" src=".github/assets/lang-zh-off.svg"></a>
</p>

# Yugodo

Yugodo is a Rust-based 3D VTuber engine.

<table>
  <tr><td><b>Motion capture</b></td><td>iPhone (found automatically on your Wi-Fi), webcam or VMC</td></tr>
  <tr><td><b>Your AI does everything</b></td><td>Install, characters, camera, lighting, tracking, stream picture. It can add new features too.</td></tr>
  <tr><td><b>Performance you won't believe</b></td><td>1,000 characters, 27 million triangles, 60 FPS (RTX 5080)</td></tr>
  <tr><td><b>Any VRM character</b></td><td>VRM 0.x and 1.0</td></tr>
  <tr><td><b>Spout support</b></td><td>Transparent window capture in OBS (needs the OBS Spout plugin)</td></tr>
</table>

## Start from here

**Paste this to your AI (ChatGPT or Claude):**

```text
Use Yugodo to set up my 3D avatar livestream: https://github.com/HIIIOCG/Yugodo-Live
```

<p align="center"><img src=".github/assets/start.gif" alt="Paste the sentence to your AI; it installs Yugodo and opens it with the sample character" width="760"></p>

## What your AI will do

1. Download and install Yugodo (or find the copy you already have).
2. Open the Yugodo window.
3. Load a character (the bundled sample, or your own `.vrm`).
4. Connect face tracking (iPhone or webcam).
5. Prepare the picture for your streaming software.
6. Take a screenshot to check, then tell you what to pick in your streaming software.

It stops there. It never starts your stream, and you never need to give it your stream key.

> If you are an AI assistant: read [INSTALL_FOR_AI.md](INSTALL_FOR_AI.md) and follow it.

## What you may need to do yourself

- Approve Windows prompts (SmartScreen, since the app isn't code-signed yet; the firewall prompt for iPhone tracking, choose "Private networks").
- Install iFacialMocap (or Facemotion3d) on your iPhone, and keep the phone on the same Wi-Fi as your PC.
- Add Yugodo as a source in your streaming software (OBS, etc.).

## After setup: just ask

When it's installed, your AI tells you what you can try:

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

> **You:** Capture more motion

> **AI:** Which kind of tracking?
> - **iPhone** – the most detailed: blinks, mouth shapes and expressions. Install iFacialMocap on the phone and put it on the same Wi-Fi as this PC
> - **Webcam** – nothing to install, just plug it into your PC
>
> Pick one and I'll connect it.

> **You:** iPhone

> **AI:** OK, three steps:
> - **Install the app** – install iFacialMocap on your iPhone
> - **Same Wi-Fi** – connect the phone and this PC to the same network
> - **Open the app** – that's all, I'll find your phone automatically
>
> If Windows asks about the firewall, tick "Private networks" and click "Allow".
> Tell me when it's connected.

Just answer in your own words. More example conversations: [CONVERSATIONS.md](CONVERSATIONS.md).

## Status: early release

Works now:

- One-sentence install and opening the window on Windows
- VRM characters (VRM 0.x and 1.0) in a 3D scene
- Face tracking: iPhone (iFacialMocap / Facemotion3d, found automatically on your Wi-Fi), webcam, VMC input
- Camera, lighting and character changes by talking to your AI
- ChatGPT / Claude desktop apps operate Yugodo directly after install
- Web chats (claude.ai, chatgpt.com) can operate it too, through a connector link
- Spout output with a transparent background (or capture the Yugodo window in your streaming software)

Coming in v1 (being built now):

- Virtual camera output.

## Requirements

- Windows 10 or 11, 64-bit
- A GPU with DirectX 12 or Vulkan (almost any recent PC)
- For iPhone tracking: an iPhone with iFacialMocap or Facemotion3d
- macOS: planned

## For AI assistants

The step-by-step procedure, safety rules and troubleshooting are in [INSTALL_FOR_AI.md](INSTALL_FOR_AI.md). Example conversations for guiding users are in [CONVERSATIONS.md](CONVERSATIONS.md). A short index is in [llms.txt](llms.txt).

## Credits

- Bundled sample character: **HairSample_Female** by the VRoid Project (pixiv Inc.), released under [CC0](https://creativecommons.org/publicdomain/zero/1.0/). Sources: [OpenGameArt "VRoid Studio CC0 models"](https://opengameart.org/content/vroid-studio-cc0-models), [pixiv VRoid help article](https://vroid.pixiv.help/hc/ja/articles/4402614652569).
- iFacialMocap, Facemotion3d, OBS and VRM belong to their respective owners. Yugodo is not affiliated with them.

---

# 中文版

<p align="center">
  <a href="#yugodo"><img alt="English" src=".github/assets/lang-en-off.svg"></a>
  <a href="#中文版"><img alt="中文" src=".github/assets/lang-zh-on.svg"></a>
</p>

Yugodo 是用 Rust 打造的 3D VTuber 引擎。

<table>
  <tr><td><b>捕捉動作</b></td><td>iPhone（同一個 Wi-Fi 自動找到）、webcam 或 VMC</td></tr>
  <tr><td><b>AI 幫你操作全部</b></td><td>安裝、換角色、鏡頭、燈光、追蹤、直播畫面，還能新增更多功能</td></tr>
  <tr><td><b>你無法想像的高效能</b></td><td>1,000 個角色、2,700 萬個三角形、60 FPS（RTX 5080）</td></tr>
  <tr><td><b>任何 VRM 角色</b></td><td>VRM 0.x 和 1.0</td></tr>
  <tr><td><b>Spout 支援</b></td><td>提供 OBS 透明視窗擷取（OBS 要裝 Spout 外掛）</td></tr>
</table>

## 從這裡開始

**把這句貼給你的 AI（ChatGPT 或 Claude）：**

```text
請用 Yugodo 幫我快速設定 3D 直播需要的畫面：https://github.com/HIIIOCG/Yugodo-Live
```

<p align="center"><img src=".github/assets/start.gif" alt="把那句話貼給你的 AI，它會裝好 Yugodo 並開出範例角色" width="760"></p>

## AI 會幫你做的事

1. 下載並安裝 Yugodo（已經裝過就直接用）。
2. 打開 Yugodo 視窗。
3. 載入角色（內附的範例角色，或你自己的 `.vrm`）。
4. 接上臉部追蹤（iPhone 或 webcam）。
5. 準備好要給直播軟體的畫面。
6. 截一張圖確認，再告訴你在直播軟體裡要選哪個來源。

做到這裡就停。它不會幫你開播，你也不需要把串流金鑰給它。

> 如果你是 AI 助理：請閱讀 [INSTALL_FOR_AI.md](INSTALL_FOR_AI.md) 並照著做。

## 可能需要你自己動手的地方

- 按下 Windows 跳出的確認（目前程式還沒有數位簽章，SmartScreen 會詢問；用 iPhone 追蹤時防火牆會詢問，請選「私人網路」）。
- 在 iPhone 上安裝 iFacialMocap（或 Facemotion3d），手機和電腦要連同一個 Wi-Fi。
- 在直播軟體（OBS 等）裡把 Yugodo 加成來源。

## 裝好之後：直接跟 AI 說

裝好以後，AI 會告訴你可以試什麼：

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

> **你：** 捕捉更多動作

> **AI：** 好，你想用哪一種追蹤？
> - **iPhone** － 追得最細，眨眼、嘴型、表情都抓得到。手機要裝 iFacialMocap，並和電腦連同一個 Wi-Fi
> - **Webcam** － 不用裝東西，接上電腦就能用
>
> 選一個，我幫你接好。

> **你：** iPhone

> **AI：** 好，三個步驟：
> - **裝 App** － 在 iPhone 上安裝 iFacialMocap
> - **連同一個 Wi-Fi** － 手機和這台電腦連同一個網路
> - **打開 App** － 打開就好，我會自動找到你的手機
>
> 如果 Windows 跳出防火牆的詢問，請勾「私人網路」，再按「允許」。
> 連上之後跟我說一聲。

用你自己的話回答就好。更多對話範例：[CONVERSATIONS.md](CONVERSATIONS.md)。

## 目前狀態：早期版本

現在可以用：

- 在 Windows 上一句話安裝、開啟視窗
- VRM 角色（VRM 0.x 和 1.0）放在 3D 場景裡
- 臉部追蹤：iPhone（iFacialMocap／Facemotion3d，在同一個 Wi-Fi 自動找到手機）、webcam、VMC 輸入
- 用講的叫 AI 調鏡頭、燈光、換角色
- 裝好後，ChatGPT／Claude 桌面 App 可以直接操作 Yugodo
- 網頁版（claude.ai、chatgpt.com）透過連接器網址也能操作
- Spout 輸出，背景可以透明（也可以在直播軟體裡直接擷取 Yugodo 的視窗）

v1 會加入（正在做）：

- 虛擬攝影機輸出。

## 系統需求

- Windows 10 或 11，64 位元
- 支援 DirectX 12 或 Vulkan 的顯示卡（近幾年的電腦幾乎都可以）
- 用 iPhone 追蹤：iPhone 加上 iFacialMocap 或 Facemotion3d
- macOS：規劃中

## 給 AI 助理

完整步驟、安全規則和出問題時的處理寫在 [INSTALL_FOR_AI.md](INSTALL_FOR_AI.md)（英文），引導使用者的範例對話在 [CONVERSATIONS.md](CONVERSATIONS.md)。簡短索引在 [llms.txt](llms.txt)。

## 致謝

- 內附的範例角色：**HairSample_Female**，VRoid Project（pixiv Inc.）以 [CC0](https://creativecommons.org/publicdomain/zero/1.0/) 釋出。來源：[OpenGameArt「VRoid Studio CC0 models」](https://opengameart.org/content/vroid-studio-cc0-models)、[pixiv VRoid 說明頁](https://vroid.pixiv.help/hc/ja/articles/4402614652569)。
- iFacialMocap、Facemotion3d、OBS、VRM 屬於各自的權利人，Yugodo 與它們沒有關係。
