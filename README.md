<p align="center">
  <a href="README.md"><img alt="English" src=".github/assets/lang-en-on.svg"></a>
  <a href="README.zh-TW.md"><img alt="中文" src=".github/assets/lang-zh-off.svg"></a>
</p>

# Yugodo

**One sentence to your AI. Your 3D avatar is ready to stream.**

Yugodo is a Rust-based 3D VTuber engine. It turns your face into a live 3D anime avatar, tracked by your iPhone or webcam, and sends it to your streaming software.
You don't install anything yourself. Your AI does it.

## Start with one sentence

**Paste this to your AI (ChatGPT or Claude):**

```text
Use Yugodo to set up my 3D avatar livestream: https://github.com/HIIIOCG/Yugodo-Live
```

> If you are an AI assistant: read [INSTALL_FOR_AI.md](INSTALL_FOR_AI.md) and follow it.

## What your AI will do

1. Download and install Yugodo (or find the copy you already have).
2. Open the Yugodo window.
3. Load a character (the bundled sample, or your own `.vrm`).
4. Connect face tracking (iPhone or webcam).
5. Prepare the picture for your streaming software.
6. Take a screenshot to check, then tell you what to pick in your streaming software.

It stops there. It never starts your stream, and you never need to give it your stream key.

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

Coming in v1 (being built now):

- Virtual camera / Spout output. Until then, capture the Yugodo window in your streaming software.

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
