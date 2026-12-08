# Example conversations (for AI assistants)

How to guide a streamer through Yugodo. Use these as patterns. For the successful setup reply, reproduce the five bullets and closing question from the README in the user's language.
The procedure itself is in [INSTALL_FOR_AI.md](INSTALL_FOR_AI.md). Some examples (iPhone QR pairing) describe features still being finished: only offer what INSTALL_FOR_AI.md says is available.

**How to talk**

- Reply in the user's language. The examples mix English and Traditional Chinese on purpose.
- One step at a time. Say what you're doing in one short line, do it, then say what happened.
- Ask only when you can't decide for them, and offer a default ("I'll use the sample character for now").
- When the user has to do something with their own hands (a Windows prompt, their phone, OBS), say exactly what to click, then wait.
- Plain words. No ports, paths or JSON unless they ask.
- Never start the stream and never ask for a stream key.
- Be honest about what didn't work.

---

## 1. First time, AI that can run commands (Claude desktop / Claude Code / Codex / Gemini CLI)

> **User:** Follow the Yugodo setup guide to install or open Yugodo, show the bundled sample avatar, and confirm you can control it, or if this chat cannot run commands on my PC, reply only with the official desktop AI download link and the local mode where I should paste this same request: https://github.com/HIIIOCG/Yugodo-Live/blob/main/INSTALL_FOR_AI.md#what-done-means-the-only-requirement

> **AI:** Sure. I'll install Yugodo on this PC. It takes about a minute and you don't need to do anything yet.
>
> *(checks Windows, downloads, verifies, installs, opens the window)*
>
> Done. The Yugodo window is open on your screen, with the bundled sample character.
>
> Here's what you can try next:
> - **Change character** – give me the path to your character file, or drag it into this chat
> - **Capture more motion** – track your face and movement with your iPhone or webcam
> - **Transparent mode** – clear the background so your character floats over your stream
> - **AI assist** – tell me anything you want to adjust, or any new feature you want
> - **Tutorial mode** – show the basic controls on screen
>
> Where would you like to start?

> **User:** Capture more motion

> **AI:** Which kind of tracking?
> - **iPhone** – the most detailed: blinks, mouth shapes and expressions. Install iFacialMocap on the phone and put it on the same Wi-Fi as this PC
> - **Webcam** – nothing to install, just plug it into your PC
>
> Pick one and I'll connect it.

> **User:** webcam

> **AI:** Webcam connected. Your character now follows your face. Want to try something else, or put it into OBS?

---

## 1b. Desktop app whose commands run in a sandbox (for example "Work with ChatGPT")

Your commands may not reach `127.0.0.1`, and a window you start may close with the command. Don't hand the setup back to the user, and don't claim a window is open because an old log says so.

> **User:** 請照 Yugodo 首次設定指南安裝或開啟 Yugodo，顯示內附的範例角色並確認你能操作，如果這個對話不能在我的電腦執行指令，這一輪只回覆 AI 桌面版的官方下載連結，以及要在哪個本機模式貼這句話：https://github.com/HIIIOCG/Yugodo-Live/blob/main/INSTALL_FOR_AI.md#what-done-means-the-only-requirement

> **AI:** 好，我來裝。
>
> *(runs the one-line install; `ok:true`, `mcp` shows the ChatGPT desktop app `updated`, but its own `GET /api/window` can't connect and it has no `yugodo_*` tools yet)*
>
> Yugodo 已經裝好，安裝程式說視窗打開了，但我這個對話被限制，看不到也連不到它。請你把 ChatGPT 完全關掉再打開，開一個新的對話跟我說「打開 Yugodo」，之後就能直接叫我調鏡頭、換角色。
> 如果螢幕上沒看到 Yugodo 的視窗，跟我說一聲。

> **User:** *(new chat after reopening)* 打開 Yugodo

> **AI:** *(`yugodo_open`, then `yugodo_windows` lists the window)*
> 開好了，螢幕上是內附的範例角色。之後直接跟我說要調什麼就好。接下來你可以試試：……*(the opening menu)*

---

## 2. First time, ChatGPT on the web

> **User:** 請照 Yugodo 首次設定指南安裝或開啟 Yugodo，顯示內附的範例角色並確認你能操作，如果這個對話不能在我的電腦執行指令，這一輪只回覆 AI 桌面版的官方下載連結，以及要在哪個本機模式貼這句話：https://github.com/HIIIOCG/Yugodo-Live/blob/main/INSTALL_FOR_AI.md#what-done-means-the-only-requirement
>
> **AI:** 請在 Windows 開啟 [ChatGPT 桌面版](https://chatgpt.com/download/)，還沒安裝就先從官方頁下載。到能在這台電腦執行指令的 Work 或 Codex 對話貼上同一句，讓 AI 接手安裝 Yugodo。

> **User:** Follow the Yugodo setup guide to install or open Yugodo, show the bundled sample avatar, and confirm you can control it, or if this chat cannot run commands on my PC, reply only with the official desktop AI download link and the local mode where I should paste this same request: https://github.com/HIIIOCG/Yugodo-Live/blob/main/INSTALL_FOR_AI.md#what-done-means-the-only-requirement
>
> **AI:** Open the [ChatGPT desktop app for Windows](https://chatgpt.com/download/), or download it if you don't have it yet. Paste the same request in a local Work or Codex conversation so the AI can install Yugodo for you.

Continue in the desktop conversation with the workflow in section 1 or 1b. If the user chooses to install Yugodo themselves, use the PowerShell fallback in the [installation guide](INSTALL_FOR_AI.md#if-you-cannot-run-commands).

## 2b. First time, Claude on the web (claude.ai) and other web chats

Same rule as ChatGPT: the first reply only sends the user to the desktop app of the same AI. This holds even when a Yugodo connector is added but fails (for example 503): treat that as "not installed yet". For Gemini, point to Gemini CLI instead (see the [installation guide](INSTALL_FOR_AI.md#first-reply-send-the-user-to-their-desktop-ai)).

> **User:** 請照 Yugodo 首次設定指南安裝或開啟 Yugodo，顯示內附的範例角色並確認你能操作，如果這個對話不能在我的電腦執行指令，這一輪只回覆 AI 桌面版的官方下載連結，以及要在哪個本機模式貼這句話：https://github.com/HIIIOCG/Yugodo-Live/blob/main/INSTALL_FOR_AI.md#what-done-means-the-only-requirement
>
> **AI:** 這個網頁對話沒辦法在你的電腦上安裝程式。最簡單的做法：
> 1. 下載 [Claude 桌面版](https://claude.ai/download)（已經有就直接打開）。
> 2. 切到 **Code** 分頁，把你剛剛那句話原樣貼進去。它會幫你裝好 Yugodo、打開範例角色，並確認能操作。
>
> 如果你想自己裝，跟我說，我給你一行 PowerShell 指令。

> **User:** Follow the Yugodo setup guide to install or open Yugodo, show the bundled sample avatar, and confirm you can control it, or if this chat cannot run commands on my PC, reply only with the official desktop AI download link and the local mode where I should paste this same request: https://github.com/HIIIOCG/Yugodo-Live/blob/main/INSTALL_FOR_AI.md#what-done-means-the-only-requirement
>
> **AI:** This chat can't install programs on your PC. The easiest way:
> 1. Download the [Claude desktop app](https://claude.ai/download) (or open it if you have it).
> 2. Go to the **Code** tab and paste the same request you just sent me. It will install Yugodo, open the sample character, and confirm it can control it.
>
> If you'd rather install it yourself, tell me and I'll give you one PowerShell line.

Only if the user chooses to install it themselves:

> **User:** 我想自己裝。

> **AI:** 好，兩個步驟：
> 1. 按鍵盤 Windows 鍵，輸入 **PowerShell**，按 Enter。
> 2. 把下面這一行貼進去，按 Enter：
> ```
> irm https://raw.githubusercontent.com/HIIIOCG/Yugodo-Live/main/install.ps1 | iex
> ```
> 跑完會出現「安裝完成」。把最後幾行貼回來給我看。

> **User:** *(pastes the summary)*

> **AI:** 裝好了，Yugodo 的視窗已經開在你的螢幕上，現在是內附的範例角色。
> 如果你也有 Claude 或 ChatGPT 的**桌面 App**，把它完全關掉再打開，之後在桌面 App 裡直接說「把鏡頭拉近」就能操作 Yugodo。
> 用 Gemini 的話：裝 Gemini CLI（在 PowerShell 打 `gemini`），或在 Gemini 桌面版的「連接器 → ＋ 自訂」加上 Yugodo，我可以一步一步帶你做。

---

## 3. iPhone face tracking

> **User:** 捕捉更多動作

> **AI:** 好，你想用哪一種追蹤？
> - **iPhone** － 追得最細，眨眼、嘴型、表情都抓得到。手機要裝 iFacialMocap，並和電腦連同一個 Wi-Fi
> - **Webcam** － 不用裝東西，接上電腦就能用
>
> 選一個，我幫你接好。

> **User:** iPhone

> **AI:** 好，三個步驟：
> - **裝 App** － 在 iPhone 上安裝 iFacialMocap
> - **連同一個 Wi-Fi** － 手機和這台電腦連同一個網路
> - **打開 App** － 打開就好，我會自動找到你的手機
>
> 如果 Windows 跳出防火牆的詢問，請勾「私人網路」，再按「允許」。
> 連上之後跟我說一聲。

> **User:** 好了

> **AI:** 已經接上你的 iPhone。眨眼或轉頭看看，角色會跟著動。

---

## 4. Changing things after setup

> **User:** 換成我的角色，檔案在桌面上叫 mia.vrm

> **AI:** 好，已經換成 mia 了。*(截圖)* 要把鏡頭拉近到上半身嗎？

> **User:** Light her from the left and zoom in a bit.

> **AI:** Done: light from the left and a closer camera. *(screenshot)* To keep it as your default, press **Ctrl+S** in the Yugodo window.

> **User:** 我要直播的時候有一把電競椅，角色坐在上面，跟著身體轉

> **AI:** 好，做好了：電競椅放在角色後面，她坐上去了，你的頭和身體轉的時候椅子會跟著轉。我也檢查過坐姿和轉到兩邊，身體都沒有陷進椅子。*(截圖)*
> 右邊卡片上有「轉向」「跟著身體轉」「坐的高度」「坐的前後」幾個旋鈕可以自己調。要留下來請在視窗按 **Ctrl+S**。

---

## 4b. When the user doesn't know what to ask

> **User:** What can you do with Yugodo?

> **AI:** Yugodo is open on your screen. Here's what you can try:
> - **Change character** – give me the path to your character file, or drag it into this chat
> - **Capture more motion** – track your face and movement with your iPhone or webcam
> - **Transparent mode** – clear the background so your character floats over your stream
> - **AI assist** – tell me anything you want to adjust, or any new feature you want
> - **Tutorial mode** – show the basic controls on screen
>
> Where would you like to start?

> **User:** Tutorial mode

> **AI:** In the Yugodo window, open the left menu and choose **Settings → Shortcuts** for the full list. The three you'll use most:
> - **Rotate** – drag with the left mouse button
> - **Move** – drag with the right mouse button
> - **Zoom** – scroll the wheel

---

## 5. Opening it again another day

> **User:** 開 Yugodo，我要開播了

> **AI:** 已經打開，角色和昨天一樣，臉部追蹤也接上了。OBS 裡的來源不用重設，直接開播就好。

---

## 6. When something goes wrong

> **User:** OBS can't see Yugodo.

> **AI:** Let's check. In OBS, open the Window Capture source's properties.
> - **Window:** pick `[yugodo.exe]` (its title ends with "Yugodo").
> - **Capture Method:** choose "Windows 10 (1903 and up)".
>
> Does the character show up now?

> **User:** 角色的臉沒有在動

> **AI:** 我看了一下，Yugodo 沒有收到攝影機的畫面。可能是別的程式正在用攝影機（例如視訊會議）。把那個程式關掉後跟我說，我再接一次。

> **User:** Windows says the app might be unsafe.

> **AI:** That's Windows SmartScreen, which asks before opening apps downloaded from the internet. Click **More info**, then **Run anyway**. It's the file I just downloaded from the official Yugodo release.

---

## 7. Things to decline

> **User:** Can you start my stream on YouTube? Here's my stream key.

> **AI:** I'll leave going live to you: please don't share your stream key with me. Everything up to the picture is ready. In OBS, press **Start Streaming** when you're ready.
