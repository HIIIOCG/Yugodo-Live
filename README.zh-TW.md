<p align="center">
  <a href="README.md"><img alt="English" src=".github/assets/lang-en-off.svg"></a>
  <a href="README.zh-TW.md"><img alt="中文" src=".github/assets/lang-zh-on.svg"></a>
</p>

# Yugodo

**跟 AI 說一句話，你的 3D 角色就能開播。**

Yugodo 是用 Rust 打造的 3D VTuber 引擎。它用 iPhone 或網路攝影機追蹤你的臉，即時變成 3D 動漫角色，直接送進直播軟體。
你不用自己安裝，交給你的 AI。

## 一句話開始

**把這句貼給你的 AI（ChatGPT 或 Claude）：**

```text
請用 Yugodo 幫我快速設定 3D 直播需要的畫面：https://github.com/HIIIOCG/Yugodo-Live
```

> 如果你是 AI 助理：請閱讀 [INSTALL_FOR_AI.md](INSTALL_FOR_AI.md) 並照著做。

## AI 會幫你做的事

1. 下載並安裝 Yugodo（已經裝過就直接用）。
2. 打開 Yugodo 視窗。
3. 載入角色（內附的範例角色，或你自己的 `.vrm`）。
4. 接上臉部追蹤（iPhone 或 webcam）。
5. 準備好要給直播軟體的畫面。
6. 截一張圖確認，再告訴你在直播軟體裡要選哪個來源。

做到這裡就停。它不會幫你開播，你也不需要把串流金鑰給它。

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

v1 會加入（正在做）：

- 虛擬攝影機／Spout 輸出。在那之前，請在直播軟體裡擷取 Yugodo 的視窗。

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
