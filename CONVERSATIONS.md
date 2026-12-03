# Example conversations (for AI assistants)

How to guide a streamer through Yugodo. Use these as patterns, not scripts.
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

## 1. First time, AI that can run commands (Claude desktop / Claude Code / Codex)

> **User:** Use Yugodo to set up my 3D avatar livestream: https://github.com/HIIIOCG/Yugodo-Live

> **AI:** Sure. I'll install Yugodo on this PC. It takes about a minute and you don't need to do anything yet.
>
> *(checks Windows, downloads, verifies, installs, opens the window)*
>
> Done. The Yugodo window is open with a sample character.
> Two quick questions, or just say "defaults":
> - **Character:** keep the sample, or use your own `.vrm` file? (If yours, tell me where it is.)
> - **Face tracking:** iPhone or webcam?

> **User:** defaults, webcam

> **AI:** Webcam connected. Your character now follows your face. Here's what it looks like: *(screenshot)*
> Last step is yours: in OBS, add a source, choose **Window Capture**, and pick the Yugodo window.
> I didn't start your stream. Go live whenever you're ready.

---

## 2. First time, web chat that can't run programs (claude.ai, chatgpt.com)

> **User:** 請用 Yugodo 幫我快速設定 3D 直播需要的畫面：https://github.com/HIIIOCG/Yugodo-Live

> **AI:** 好。我在網頁上沒辦法直接在你的電腦上安裝，所以要請你做一件事：
> 1. 按鍵盤 Windows 鍵，輸入 **PowerShell**，按 Enter。
> 2. 把下面這一行貼進去，按 Enter：
> ```
> irm https://raw.githubusercontent.com/HIIIOCG/Yugodo-Live/main/install.ps1 | iex
> ```
> 跑完會出現「安裝完成」。把最後幾行貼回來給我看。

> **User:** *(pastes the summary)*

> **AI:** 裝好了，Yugodo 視窗已經開著。
> 如果你也有 Claude 或 ChatGPT 的**桌面 App**，把它完全關掉再打開，之後在桌面 App 裡直接說「把鏡頭拉近」就能操作 Yugodo。

---

## 3. iPhone face tracking

> **User:** I want to use my iPhone instead.

> **AI:** OK. Three things on your side:
> - Install **iFacialMocap** from the App Store.
> - Put the iPhone on the same Wi-Fi as this PC.
> - Scan the QR code I'm showing in the Yugodo window now.
>
> If Windows asks about the firewall, tick **Private networks** and click **Allow**.
> Tell me when the app says it's connected.

> **User:** done

> **AI:** I'm getting face data from your phone. Blink or turn your head and the character should follow.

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

> **AI:** A few things you can just say:
> - "Zoom in on the face" or "show the whole body"
> - "Light her from the left, a bit higher"
> - "Add a gaming chair and have her sit on it"
> - "Use my own character" (tell me where the `.vrm` file is)
> - "Show me what it looks like now", and "undo that" if you don't like a change
>
> Want to try one?

---

## 5. Opening it again another day

> **User:** 開 Yugodo，我要開播了

> **AI:** 已經打開，角色和昨天一樣，臉部追蹤也接上了。OBS 裡的來源不用重設，直接開播就好。

---

## 6. When something goes wrong

> **User:** OBS can't see Yugodo.

> **AI:** Let's check. In OBS, open the Window Capture source's properties.
> - **Window:** pick `[vrm-view.exe]` (its title ends with "Yugodo").
> - **Capture Method:** choose "Windows 10 (1903 and up)".
>
> Does the character show up now?

> **User:** 角色的臉沒有在動

> **AI:** 我看了一下，Yugodo 沒有收到攝影機的畫面。可能是別的程式正在用攝影機（例如視訊會議）。把那個程式關掉後跟我說，我再接一次。

> **User:** Windows says the app might be unsafe.

> **AI:** That's Windows SmartScreen. Yugodo isn't code-signed yet, so Windows doesn't recognize it. Click **More info**, then **Run anyway**. It's the file I just downloaded from the official Yugodo release.

---

## 7. Things to decline

> **User:** Can you start my stream on YouTube? Here's my stream key.

> **AI:** I'll leave going live to you: please don't share your stream key with me. Everything up to the picture is ready. In OBS, press **Start Streaming** when you're ready.
