# Connect Yugodo Live to Claude on Windows

[繁體中文](#繁體中文)

**First time?** This chat can't install programs on your PC. The easiest way: download the [Claude desktop app](https://claude.ai/download), open the **Code** tab and paste the same request you sent here. It installs Yugodo, opens the sample character and confirms it can control it. The steps below are for linking Claude on the web after Yugodo is installed.

1. **Open Yugodo Live.** If you need to install it, download the [Windows x64 ZIP for v0.1.4](https://github.com/HIIIOCG/Yugodo-Live/releases/download/v0.1.4/Yugodo-windows-x64.zip) from [HIIIO’s GitHub Release](https://github.com/HIIIOCG/Yugodo-Live/releases/tag/v0.1.4). Extract the entire ZIP to a folder you can write to and open `yugodo.exe`.
2. **Enable web chat.** In File Explorer, open the folder containing `yugodo.exe`. Type `powershell` in the address bar and press Enter, then run the bundled script using the command below.

   ```powershell
   powershell -NoProfile -ExecutionPolicy Bypass -File .\web-chat.ps1
   ```

3. **Link your PC.** In Claude, select **Connect** for Yugodo Live. If adding it manually, use `https://yugodo-relay.hiiiodigital.com/mcp` as the server URL. Paste the **private connector URL** printed by the script only on the authorization page at `yugodo-relay.hiiiodigital.com` and select **Link**. Anyone with this private URL can operate your Yugodo window. Keep it out of chats and support messages.
4. Ask Claude “Show me what’s in my Yugodo Live window.” Keep Yugodo open and your PC online. Repeat step 2 after restarting the PC. To disconnect, add `-Stop` to the same command.

To verify the Windows v0.1.4 ZIP, run `Get-FileHash .\Yugodo-windows-x64.zip` from the download folder and compare its SHA-256 with this value.

```text
d40728c38ebf2aa394896174c0ad6a60032d93cf2cb4f580dfb89d48564c8460
```

## 繁體中文

**第一次使用？** 網頁對話沒辦法在你的電腦上安裝程式。最簡單的做法：下載 [Claude 桌面版](https://claude.ai/download)，打開後切到 **Code**，把你剛剛那句話原樣貼進去。它會幫你裝好 Yugodo、打開範例角色，並確認可以操控。下面的步驟是裝好之後，讓網頁版 Claude 也能操作。

1. **開啟 Yugodo Live。** 還沒安裝的話，從 [HIIIO 的 GitHub Release](https://github.com/HIIIOCG/Yugodo-Live/releases/tag/v0.1.4) 下載 [Windows x64 ZIP](https://github.com/HIIIOCG/Yugodo-Live/releases/download/v0.1.4/Yugodo-windows-x64.zip)。可在下載資料夾執行 `Get-FileHash .\Yugodo-windows-x64.zip` 核對上方的 SHA-256。將整個 ZIP 解壓縮至自己的資料夾，開啟 `yugodo.exe`。
2. **開啟網頁連線。** 在檔案總管打開放有 `yugodo.exe` 的資料夾，在網址列輸入 `powershell` 並按 Enter，接著執行安裝包內的檔案。

   ```powershell
   powershell -NoProfile -ExecutionPolicy Bypass -File .\web-chat.ps1
   ```

3. **配對電腦。** 在 Claude 的 Yugodo Live 連接器選「連線」。手動新增時，伺服器網址填 `https://yugodo-relay.hiiiodigital.com/mcp`。把電腦顯示的**專屬連接器網址**貼到 `yugodo-relay.hiiiodigital.com` 的授權頁，選「連結」。持有專屬網址的人能操作你的 Yugodo 視窗，請勿貼到聊天或客服訊息。
4. 請 Claude「看看我的 Yugodo Live 視窗現在顯示什麼」。使用時保持 Yugodo 開啟、電腦連線。電腦重開後，重做第 2 步。要關閉連線，在同一條指令最後加上 `-Stop`。
