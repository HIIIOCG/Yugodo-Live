[English](README.md) | **繁體中文**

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

裝好以後，繼續用平常說話的方式跟 AI 講就好。例如：

| 你說 | 會發生什麼 |
|---|---|
| 「換成我的角色，檔案在桌面上叫 mia.vrm」 | 你的 VRM 角色取代範例角色。 |
| 「鏡頭拉近到臉」／「拍全身」 | 鏡頭重新取景。 |
| 「光從左邊打，高一點」 | 光的方向改變，AI 截圖給你確認。 |
| 「讓她先定住」／「讓她繼續動」 | 角色停住，或回到待機動作。 |
| 「放一張電競椅，讓她坐上去，椅子跟著身體轉」 | AI 做出椅子、讓角色坐上去，並自己檢查身體沒有陷進椅子裡。 |
| 「在她旁邊放一盞桌燈」 | 場景裡多一個新物件。 |
| 「給我看現在的畫面」 | AI 截一張 Yugodo 視窗的圖。 |
| 「復原」 | 剛才的改動退回去。 |
| 「開 Yugodo，我要開播了」 | 視窗打開，是你上次存檔（在 Yugodo 視窗按 Ctrl+S）的樣子。 |

不知道要說什麼？問 AI **「Yugodo 可以做什麼？」**，它會提幾個點子給你。
更多對話範例：[CONVERSATIONS.md](CONVERSATIONS.md)。

## 目前狀態：早期版本

現在可以用：

- 在 Windows 上一句話安裝、開啟視窗
- VRM 角色（VRM 0.x 和 1.0）放在 3D 場景裡
- 臉部追蹤：iPhone（iFacialMocap／Facemotion3d）、webcam、VMC 輸入
- 用講的叫 AI 調鏡頭、燈光、換角色
- 裝好後，ChatGPT／Claude 桌面 App 可以直接操作 Yugodo
- 網頁版（claude.ai、chatgpt.com）透過連接器網址也能操作

v1 會加入（正在做）：

- 虛擬攝影機／Spout 輸出。在那之前，請在直播軟體裡擷取 Yugodo 的視窗。
- 用 QR code 配對 iPhone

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
