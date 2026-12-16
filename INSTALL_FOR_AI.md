<!-- Source of truth: tools/yugodo-install/install.md in the dev repo (HIIIOCG/Yugodo-Live-dev). Keep this file in sync with it. -->

# Installing and setting up Yugodo (instructions for AI assistants)

This file is for AI assistants that can run commands on the user's PC (Claude Code, the Claude desktop app in Code / Cowork, Codex, the ChatGPT desktop app, Gemini CLI, and similar). Web chats and the Gemini desktop app: see "If you cannot run commands".

The setup prompt in the README is "Please follow the official Yugodo guide to set up my 3D avatar performance, then use the MCP App to open the Yugodo live preview panel in this chat. https://github.com/HIIIOCG/Yugodo-Live". First check whether this conversation can run commands on the user's computer. Follow the matching path in the user's language.

Yugodo is HIIIO's real-time 3D avatar app. The main program is `yugodo.exe`: a window on the user's PC that renders a VRM character live and opens an HTTP control API on `127.0.0.1` (ports 4191-4206) so an AI can change the character, camera and lighting and grab frames.

## If you cannot run commands

On the first setup request in a browser or another chat without local command access, send the user to the same AI's desktop app. An unavailable Yugodo connector, including when it returns error 503, does not complete setup.

### First reply: send the user to their desktop AI

Say that this chat cannot install Yugodo on their computer. Give the official download link and local mode. Ask them to paste **their original message unchanged**, and end the reply there.

| Current chat | Download | Where to paste the same message |
|---|---|---|
| ChatGPT web, or a regular chat in the ChatGPT desktop app | [ChatGPT desktop app](https://chatgpt.com/download/) | Switch to **Codex** in the desktop app (first choice); a local **Work** chat, the Claude desktop app's Code tab, or Gemini CLI also work |
| Claude web | [Claude desktop app](https://claude.ai/download) | The **Code** or Cowork tab |
| Gemini web or desktop | [Gemini CLI](https://github.com/google-gemini/gemini-cli) | Gemini CLI on the user's computer |
| Other browser chat | Its official desktop app or CLI with local command access | A new conversation with local command access |

If the app is already installed, ask the user to open it. The desktop AI installs or opens Yugodo, shows the bundled sample character and verifies control. For services with a local option, use the [manual fallback](#powershell-fallback) only if the user chooses to install Yugodo themselves.

**ChatGPT first reply** (web, or a regular chat in the desktop app)

> This chat can't install Yugodo on your computer. Open the [ChatGPT desktop app](https://chatgpt.com/download/) (download it first if you don't have it), switch to **Codex**, and say your original message again, unchanged. Codex will install Yugodo on your computer and operate it for you. If you'd rather not use Codex, a local Work chat, the Claude desktop app's Code tab, or Gemini CLI also work.

> 這個對話沒辦法在你的電腦上安裝 Yugodo。請打開 [ChatGPT 桌面版](https://chatgpt.com/download/)（還沒裝就先下載），把對話模式切到 **Codex**，再把剛才那句話原樣說一次，Codex 會替你裝好 Yugodo 並操作。不想用 Codex 的話，也可以用能在這台電腦工作的 Work，或 Claude 桌面版的 Code、Gemini CLI。

## What to verify

Check both setup requirements below. If the user also requested an in-chat preview, follow step 11 and report the preview separately.

1. **Yugodo is running with a character.** On Windows, the app may be in the notification area with its window hidden. Use what you see now: `yugodo_windows` lists a window, or `GET http://127.0.0.1:<port>/api/window` returns `open: true` with a `model`. An old file in `logs\`, or "it is installed", is not proof that a window is open.
2. **You (this AI) can operate it from now on.** Either this conversation has the `yugodo_*` tools, or your commands can reach the control API on `127.0.0.1`. If neither, at least make sure Yugodo's MCP server is registered with the app the user is talking to you in (`mcp` in the installer's `YUGODO_RESULT` shows `added`, `updated` or `unchanged` for it), and ask the user to fully quit and reopen that app; a new chat can then operate Yugodo directly.

**Don't hand the work back to the user.** If the window won't open or you can't reach the control API, first follow "If you can't reach the control API (sandbox)". If the user really has to do something, ask for one simple thing at a time (for example "double-click `<install folder>\yugodo.exe`"). Never ask them to run `& "...\start.ps1"` in PowerShell: on a new PC PowerShell refuses to run scripts by default.

## The whole flow

1. **Install, or update and re-register** with the one-line install below. It also opens the window.
2. **Verify setup and request the preview if asked** (step 11). If the one-line install can't run, do steps 1-7 by hand.
3. **Report** (step 12) with a short status, followed by all five bullets and the closing question in step 12.

Steps 8 (your own character), 9 (face tracking) and 10 (streaming software) are only for when the user asks.

## If you can run commands: use the one-line install first

Don't do steps 1-7 by hand. Run this in PowerShell; it downloads, verifies, unpacks, installs the skill, registers the MCP server with every AI app on the PC, and opens the window:

```powershell
irm https://raw.githubusercontent.com/HIIIOCG/Yugodo-Live/main/install.ps1 | iex
```

- From bash or another shell: `powershell -NoProfile -ExecutionPolicy Bypass -Command "irm https://raw.githubusercontent.com/HIIIOCG/Yugodo-Live/main/install.ps1 | iex"`.
- Read the last line, `YUGODO_RESULT {...}` (one line of JSON): `ok`, `home` (install folder), `window.port`, `mcp` (registration result per AI app), `notes`. Use the folder in `home` from then on.
- `ok` is `true`: the installer opened the window; go to step 11 to check it yourself. `ok` is `false`: follow `error` (usually: ask the user to close an old Yugodo window or the AI app and run it again).
- Running it on a PC that already has Yugodo is fine: it updates to the latest release, re-registers the MCP server for that folder, and opens the window. Do this when both `%USERPROFILE%\Yugodo` and `%LOCALAPPDATA%\Yugodo` exist, so the window and the MCP server use the same copy.

## If you can't reach the control API (sandbox)

Some apps run your commands in a sandbox (for example "Work with ChatGPT" in the ChatGPT desktop app, or Codex with default permissions). Your commands may not reach `127.0.0.1`, and a `yugodo.exe` you start may be killed when the command ends. In this order, without falling back to manual steps for the user:

1. **Use the `yugodo_*` tools.** The MCP server is started by the app itself, outside the sandbox. Open the window with `yugodo_open` and check with `yugodo_windows`.
2. **No tools:** has the one-line install run? If not, run it (it registers the MCP server). If it has, the app hasn't been restarted yet, so the tools aren't loaded.
3. **Still can't open or reach the window:** ask the user to give this conversation full access to the PC (for example Codex / ChatGPT "Full access") and let you try again. Changing permissions is their decision; explain why.
4. Only then ask the user to open it: "double-click `<install folder>\yugodo.exe` and tell me when it's open", then to fully quit and reopen this app so a new chat can operate it.

Always say honestly what you saw and didn't see. If you can't see a window, don't say it is open.

How to talk to the user along the way (short steps, plain words, what to ask, what to decline): see [CONVERSATIONS.md](CONVERSATIONS.md).

## Manual install and web connector

### PowerShell fallback

Only when the user chooses to install Yugodo themselves, or the service has no desktop app or CLI that can run commands: give one PowerShell line. Explain what it does and ask the user to share the final output.

Ask them to open PowerShell (press the Windows key, type PowerShell, press Enter), paste this line and press Enter:

```powershell
irm https://raw.githubusercontent.com/HIIIOCG/Yugodo-Live/main/install.ps1 | iex
```

It downloads the latest release, checks it, installs it to `%LOCALAPPDATA%\Yugodo` (or `%USERPROFILE%\Yugodo` when that already exists), registers Yugodo with the Claude desktop app, Codex / ChatGPT desktop app, Claude Code and Gemini CLI when they are installed, opens the window, and prints a short summary plus a line starting with `YUGODO_RESULT`. Nothing needs administrator rights.

After that:

- **Desktop AI apps** (Claude desktop, ChatGPT desktop): the user fully quits the app (Claude: right-click its tray icon, then Quit) and opens it again. In a new chat the AI can operate Yugodo directly ("zoom in", "change my character").
- **Web chats only** (claude.ai, chatgpt.com): to let you operate Yugodo from the browser, the user runs this once in PowerShell. It prints a connector URL:

  ```powershell
  powershell -ExecutionPolicy Bypass -File "$env:LOCALAPPDATA\Yugodo\web-chat.ps1"
  ```

  Then: claude.ai, Settings, Connectors, Add custom connector, paste the URL, no sign-in. ChatGPT: a workspace admin must allow Developer mode first; then add a connector with the URL and "No authentication". Tell the user the URL works like a key and must not be shared. `web-chat.ps1 -Rotate` makes a new URL, `-Stop` turns it off, `-Revoke` removes it.

### Gemini

- **Gemini CLI** (runs on the PC, nothing goes through the internet): the one-line install above registers Yugodo with it and installs the skill to `%USERPROFILE%\.gemini\skills\yugodo`. If Gemini CLI is not installed yet: install Node.js, run `npm install -g @google/gemini-cli`, then run the install line again so it registers Gemini CLI. Start it with `gemini` in PowerShell (the first time it asks for a Google sign-in).
- **Gemini web (gemini.google.com)**: it cannot run commands either. First reply as in "First reply: send the user to their desktop AI" (Gemini CLI). Give the install line only if the user chooses to install it themselves, then point them to Gemini CLI or the Gemini desktop app below. Do **not** ask them to add a custom app in Gemini web: Google limits it (18+, US, personal account, English only) and it has not been tested with Yugodo.
- **Gemini desktop app (Windows)**: tested on 2026-12-04 (version 1.21.1). It is gemini.google.com in a window, so it cannot run `yugodo-mcp.exe` on the PC; Google's servers connect through HIIIO's relay at a fixed URL, and the account is linked with OAuth.
  1. Install Yugodo with the line above, then turn on the web-chat connection: `irm https://yugodo-relay.hiiiodigital.com/link.ps1 | iex` (or `web-chat.ps1`). It prints an 8-character link code. The Yugodo window, `yugodo-mcp serve --http` and `yugodo-relay-agent` must stay running.
  2. In the Gemini desktop app: the round "Customize Gemini" icon on the left, then **Connectors** at the top, then **+ Custom** at the top right, then "Connect to an MCP server". URL: `https://yugodo-relay.hiiiodigital.com/mcp`. Leave the client ID and secret under "Other settings" empty (Gemini registers itself). Continue.
  3. Tick "I understand and accept the security and privacy risks", then **Connect**, then **Agree and continue** on Google's account-linking page.
  4. The browser opens the Yugodo authorization page. The user types the link code from step 1 themselves (valid for 10 minutes, single use; run the line again for a new one), then **Link**.
  5. **Yugodo** now appears under custom apps on the Connectors page. In a chat, type `@Yugodo` and say what to do, for example "@Yugodo zoom the camera in". The first time a tool changes something, Gemini asks whether to allow it.

  The link stays valid as long as it is used at least once every 90 days. After a restart the user runs `web-chat.ps1` again; nothing changes on the Gemini side. If the first request hangs for minutes, stop it and ask again.

## Rules

- Never move the user's mouse or type on their keyboard, and never bring a window to the foreground. Always open Yugodo with `--focus off` (`start.ps1` does this by default).
- Never bind ports 4191-4206 with any program to "check" them. To check a window, only use `GET http://127.0.0.1:<port>/api/window`.
- Never close Yugodo windows the user already has open. The only exception is step 4, when the running executable is inside the folder you are installing to, and only after asking the user.
- Never touch files in `models\private\` (the user's own characters).
- Never click "allow" on Windows prompts (SmartScreen, firewall, UAC) for the user. Tell them what to expect and let them decide.
- Run the commands below in PowerShell. Read the output of every step; if something fails, stop and follow "When things go wrong".

## Parameters (environment variables; defaults apply when unset)

| Variable | Purpose | Default |
|---|---|---|
| `YUGODO_PACKAGE` | Where the package is: a local path or an `https://` URL | `https://github.com/HIIIOCG/Yugodo-Live/releases/latest/download/Yugodo-windows-x64.zip` |
| `YUGODO_HOME` | Install folder | `%LOCALAPPDATA%\Yugodo` |
| `YUGODO_SKILL_DIR` | Where to install the skill (usage instructions for AI) | Claude Code: `%USERPROFILE%\.claude\skills\yugodo`; Codex: `%USERPROFILE%\.codex\skills\yugodo`; Gemini CLI: `%USERPROFILE%\.gemini\skills\yugodo` |

## Steps

### 1. Look for an existing install and open windows

```powershell
$dest = if ($env:YUGODO_HOME) { $env:YUGODO_HOME } elseif (Test-Path "$env:USERPROFILE\Yugodo\yugodo.exe") { "$env:USERPROFILE\Yugodo" } else { Join-Path $env:LOCALAPPDATA 'Yugodo' }
if (Test-Path (Join-Path $dest 'VERSION.txt')) { "installed: $dest"; Get-Content (Join-Path $dest 'VERSION.txt') } else { 'not installed' }
4191..4206 | ForEach-Object {
  try { $w = Invoke-RestMethod -TimeoutSec 1 "http://127.0.0.1:$_/api/window"; "window port=$_ pid=$($w.pid) model=$($w.model)" } catch {}
}
```

- Both `%USERPROFILE%\Yugodo` and `%LOCALAPPDATA%\Yugodo` contain `yugodo.exe`: run the one-line install instead of picking one yourself.
- Installed, but this conversation has no `yugodo_*` tools: run the one-line install anyway, so the MCP server is registered for this copy.
- A window is already open: skip to step 11 and use it. If there are several, ask the user which one to use (describe them by `model` or `title`).
- Installed but no window: skip to step 6.
- Already installed and the user did not ask to update: still compare the `version` line of `VERSION.txt` with the tag of the latest GitHub release (`https://api.github.com/repos/HIIIOCG/Yugodo-Live/releases/latest`). If it is older (no `version` line means 0.1.1 or older), tell the user in one or two sentences what the new version adds and ask whether to update now; updating means running the one-line install again. Ask once; if they decline, carry on. The skill's section on new versions has the details.
- Not installed: continue with step 2.

### 2. Check the PC

```powershell
[Environment]::OSVersion.VersionString
[Environment]::Is64BitOperatingSystem
$PSVersionTable.PSVersion.ToString()
```

- This installer requires 64-bit Windows 10 or 11. On other systems, stop here. For Apple Silicon Macs, point to the [manual macOS download](https://github.com/HIIIOCG/Yugodo-Live/releases/tag/v0.1.3).
- A GPU with DirectX 12 or Vulkan is required (almost every recent PC has one).

### 3. Download and verify the package

```powershell
$pkg  = if ($env:YUGODO_PACKAGE) { $env:YUGODO_PACKAGE } else { 'https://github.com/HIIIOCG/Yugodo-Live/releases/latest/download/Yugodo-windows-x64.zip' }
$work = Join-Path $env:TEMP ("yugodo-install-" + [guid]::NewGuid().ToString('N'))
New-Item -ItemType Directory -Force $work | Out-Null
if ($pkg -match '^https?://') {
    $zip = Join-Path $work 'Yugodo-windows-x64.zip'
    Invoke-WebRequest -UseBasicParsing $pkg -OutFile $zip
    try { Invoke-WebRequest -UseBasicParsing "$pkg.sha256" -OutFile "$zip.sha256" } catch { 'no .sha256 found online' }
} else {
    $zip = (Resolve-Path $pkg).Path
}
"package: $zip"; "install to: $dest"
```

If a `.sha256` file exists next to the zip, compare it:

```powershell
$sha = "$zip.sha256"
if (Test-Path $sha) {
    $want = ((Get-Content $sha -TotalCount 1) -split '\s+')[0].ToLower()
    $got = (Get-FileHash -Algorithm SHA256 $zip).Hash.ToLower()
    if ($want -ne $got) { throw "sha256 mismatch: $got (expected $want)" } else { 'sha256 ok' }
}
```

- A mismatch means the download is broken or not the official file. Stop and tell the user; do not install it.
- The package can't be found: stop and ask the user where the zip is (or to set `YUGODO_PACKAGE`).

### 4. Unpack into the install folder

First check whether `yugodo.exe` from the install folder is running (a running file can't be overwritten):

```powershell
Get-Process yugodo, vrm-view -ErrorAction SilentlyContinue |
    Where-Object { $_.Path -and $_.Path.StartsWith($dest, [StringComparison]::OrdinalIgnoreCase) } |
    Select-Object Id, Path
```

- Something is listed: ask the user whether you may close it (it may have unsaved changes). Only if they agree, send `POST http://127.0.0.1:<port>/api/window/close` so the window itself asks them whether to save. If they don't agree, stop.
- Nothing listed: unpack. An old install is overwritten, but `models\private\`, the user's own files in workspace folders, and `preferences.json` are not in the zip and are kept.

```powershell
New-Item -ItemType Directory -Force $dest | Out-Null
Expand-Archive -Path $zip -DestinationPath $dest -Force
Get-Content (Join-Path $dest 'VERSION.txt')
```

### 5. Install the skill

`skill\SKILL.md` in the package tells AI assistants how to operate Yugodo afterwards (control API, camera, lighting, characters). Copy it to where your AI tool reads skills:

```powershell
$skillDir = if ($env:YUGODO_SKILL_DIR) { $env:YUGODO_SKILL_DIR } else { Join-Path $env:USERPROFILE '.claude\skills\yugodo' }
New-Item -ItemType Directory -Force $skillDir | Out-Null
Copy-Item (Join-Path $dest 'skill\*') $skillDir -Recurse -Force
"skill: $skillDir"
```

- If you are Codex and `YUGODO_SKILL_DIR` is not set, use `%USERPROFILE%\.codex\skills\yugodo` instead; if you are Gemini CLI, use `%USERPROFILE%\.gemini\skills\yugodo`.
- If this step fails, the app still works. Note it and tell the user at the end.
- Read `$dest\skill\SKILL.md` yourself now: the later steps use the control API it describes.

### 6. Open the window

If you have the `yugodo_open` tool, use it (it runs outside your sandbox). Otherwise:

```powershell
powershell -NoProfile -ExecutionPolicy Bypass -File (Join-Path $dest 'start.ps1')
```

`start.ps1` runs `yugodo.exe window --workspace default --focus off`, waits for the control API, and prints one line of JSON:

```json
{"ok":true,"pid":1234,"port":4191,"url":"http://127.0.0.1:4191/","home":"...","model":"vroid-hairsample-female/HairSample_Female.vrm","workspace":"default","log":"..."}
```

- Success means exit code 0 and `"ok": true`. Remember `pid` and `port`.
- If port 4191 is already used by another window, the new window takes the next free port (up to 4206). Always use the `port` from the JSON.
- `ok:false`, or `ok:true` but you can't reach it afterwards: usually a sandbox. See "If you can't reach the control API (sandbox)".

### 7. Confirm it responds

```powershell
$w = Invoke-RestMethod -UseBasicParsing "http://127.0.0.1:<port>/api/window"
"open=$($w.open) pid=$($w.pid) port=$($w.port) model=$($w.model) fps=$($w.fps)"
```

It is installed when `open` is `True` and `pid` matches step 6. Clean up: `Remove-Item -Recurse -Force $work`.

### 8. Character

- The bundled sample character (HairSample_Female, CC0) is loaded by default. Keep it unless the user has their own.
- If the user has their own `.vrm`, ask for the file path, then `POST /api/window/model/import?path=<full path>&row=<row>`. List available models with `GET /api/models` and switch with `POST /api/window/model?name=<name>`.
- Leave the camera alone unless the user asks (for example `POST /api/window/view?preset=body`).

### 9. Face tracking

**Only when the user asks** (or picks "Capture more motion" from the menu). Ask the user which they have: an iPhone with iFacialMocap or Facemotion3d (best quality), a webcam, or another app that sends VMC.

- Use the control API in `SKILL.md` if it covers tracking. If it doesn't, guide the user through the **Face** card in the character row of the Yugodo window; don't click it for them.
- **iPhone (iFacialMocap / Facemotion3d):** `POST http://127.0.0.1:<port>/api/window/tracking/iphone/pair?row=0`. The window shows the Face card with a QR code (it only opens the App Store page) and finds the phone by itself: no phone IP needed. The user installs the app, puts the phone on the same Wi-Fi as the PC, and opens the app. Check with `GET` on the same URL every few seconds: connected when `face.phone` has a value and `face.waiting` is `false`. Not connected after 20 seconds: ask the user to set the app's destination IP to `pc_address`. Windows Firewall will ask the first time: tell the user to allow it on **private networks**. Facemotion3d must be in its iFacialMocap-compatible mode.
- **VMC** (VSeeFace, Warudo, VMagicMirror, etc.): choose "VMC receive" (port 39539). If the sender is on another device, turn on LAN in the card.
- **Webcam:** choose the camera in the card and start it.
- To check whether data is arriving, open `http://127.0.0.1:<port>/signal` in a browser (read-only diagnostics).

### 10. Output to the streaming software

**Only when the user asks** how to get Yugodo into OBS or other streaming software.

- Simplest: tell the user to add a **Window Capture** source in their streaming software (for example OBS) and select the Yugodo window.
- Spout output (also gives a transparent background): follow the output section of `SKILL.md` (`POST /api/window/output?spout=1`). OBS needs the Spout2 plugin; `SKILL.md` says which version. Output is off by default: until you send `spout=1` there is no "Yugodo" Spout sender, so never just tell the user to pick it in OBS.
- There is no virtual camera yet. Don't tell the user it exists; for webcam-only apps, suggest receiving Spout in OBS and using OBS's virtual camera.

### 11. Check both requirements

1. **Window open, with a character:** `yugodo_windows`, or `GET http://127.0.0.1:<port>/api/window` returns `open: true` and a `model`. It must be a result from now, not an old log.
2. **You can operate it:** this conversation has the `yugodo_*` tools, or you reached that `GET` yourself. If neither, check that `mcp` in `YUGODO_RESULT` shows `added`, `updated` or `unchanged` for the app the user is using, and in step 12 ask them to fully quit and reopen it.

No screenshot is needed for these checks. If either fails, follow "If you can't reach the control API (sandbox)" and explain what's pending.

**When the user asks for an in-chat preview**, once the character and control connection are verified, call `yugodo_panel` for that window in this conversation. `yugodo_open` starts Yugodo and does not open the MCP App. Leave OBS, streaming accounts and the broadcast controls alone.

- If the app needs a restart to load the newly registered tools, ask the user to fully quit and reopen it, then repeat their original request. Recheck the running instance before calling `yugodo_panel`.
- Live video requires a chat that supports MCP Apps on the same Windows PC and permission for local network access. Let the user decide whether to allow it. A successful tool call or a still image alone cannot confirm live video.
- If the tool is still unavailable or the chat cannot display the panel, say the panel did not open. If only a still image appears, say so. Offer **Show window** from the Yugodo icon in the Windows notification area. If you cannot see the panel, ask the user to check whether the image moves.

### 12. Tell the user

Briefly, in the user's language (no ports, paths or JSON unless they ask):

- Which character is loaded. For a requested preview, report the verified outcome or the next step from step 11. Only say the desktop window is visible if you verified it.
- Whether you can operate it: if yes, confirm the connection in the opening sentence; if the app has to be restarted first, ask them to **fully quit and reopen** it (Claude desktop: right-click the tray icon, then Quit) and continue in a new chat.
- Anything that did not succeed, stated honestly.
- Don't explain tracking or OBS setup unasked; do steps 9 and 10 when they ask.

Once the current window, character and control connection are verified, copy the five Markdown bullets and closing question below in the user's language, in the same order. Keep each bold label and its description on a separate bullet. Adapt the opening sentence to what you actually verified. If setup is incomplete, report the pending step and save the menu for successful setup.

  > Yugodo is running with the bundled sample character. I can adjust it from this chat.
  >
  > Here's what you can try next:
  > - **Change character** – give me the path to your character file, or drag it into this chat
  > - **Capture more motion** – track your face and movement with your iPhone or webcam
  > - **Transparent mode** – clear the background so your character floats over your stream
  > - **AI assist** – tell me anything you want to adjust, or any new feature you want
  > - **Tutorial mode** – show the basic controls on screen
  >
  > Where would you like to start?

  Traditional Chinese template:

  > Yugodo 已啟動，載入了內附的範例角色。我可以在這個對話裡幫你調整畫面。
  >
  > 接下來你可以試試：
  > - **更換角色** － 給我你的角色檔路徑，或直接拖進對話裡
  > - **捕捉更多動作** － 用手機或 webcam 追蹤你的臉和動作
  > - **透明模式** － 背景變透明，角色浮在你的直播畫面上
  > - **AI 輔助** － 想調整什麼、想加什麼新功能，都直接告訴我
  > - **教學模式** － 在畫面中顯示基本操作
  >
  > 想從哪個開始？

  Show the same menu again whenever the user asks "what can you do?" or seems unsure. When they pick one:
  - **Change character:** step 8.
  - **Capture more motion:** ask "iPhone or webcam?" with one line each (iPhone: the most detailed, blinks, mouth shapes and expressions, needs iFacialMocap and the same Wi-Fi; webcam: nothing to install). Then step 9. For iPhone, give three short steps (install the app, same Wi-Fi, open the app and you'll find the phone), the firewall note, and "tell me when it's connected".
  - **Transparent mode:** `POST /api/window/transparent?on=1` (off: `on=0`). Only the character stays, floating on the desktop; take a screenshot to check. For a transparent picture in the streaming software, see the output section of `SKILL.md`.
  - **AI assist:** anything in `SKILL.md` and `features\README.md` (camera, light, props such as a gaming chair the character sits on). Check for clipping before reporting.
  - **Tutorial mode:** ask the user to open **Settings → Shortcuts** in the Yugodo window's left menu, and say the three basics in one line each: left-drag rotates, right-drag moves, scroll zooms.

## When things go wrong

| Problem | What to do |
|---|---|
| `start.ps1` returns `ok:false` with `error` `yugodo exited...` | Read `log_tail` in the JSON (full log at `log`). Usually an old GPU driver or no DirectX 12 / Vulkan: tell the user to update their graphics driver. |
| Your commands can't reach `127.0.0.1`, or the window's process disappears after you start it | A sandbox. See "If you can't reach the control API (sandbox)": use the `yugodo_*` tools first; don't send the user to PowerShell. |
| `no "listening on" line` | Ports 4191-4206 are all in use. Ask the user to close some Yugodo windows and try again. Don't close them yourself. |
| `Expand-Archive` says a file is in use | `yugodo.exe` in the install folder is still running. Go back to step 4. |
| Download fails | Tell the user the error message. They may need to allow network access, or give you a local copy of the zip. |
| Windows SmartScreen blocks the executable | Windows may ask before opening an app downloaded from the internet. Tell the user what to expect (**More info**, then **Run anyway**) and let them decide whether to allow it. Don't click for them. |
| iPhone tracking gets no data | Same Wi-Fi? Correct IP? Firewall allowed on private networks? If Windows marks the Wi-Fi as a "Public" network, the private-network rule doesn't apply. Check `http://127.0.0.1:<port>/signal`. |
