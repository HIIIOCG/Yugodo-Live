**English** | [繁體中文](README.zh-TW.md)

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

Once Yugodo is installed, keep talking to your AI in plain words. Some things you can say:

| You say | What happens |
|---|---|
| "Use my own character, it's `mia.vrm` on my desktop." | Your VRM character replaces the sample. |
| "Zoom in on the face." / "Show the whole body." | The camera reframes the shot. |
| "Light her from the left, a bit higher." | The light moves, and the AI sends you a screenshot to check. |
| "Freeze her animation." / "Let her move again." | The character holds still, or goes back to idling. |
| "Add a gaming chair and have her sit on it, turning with her body." | The AI builds the chair, seats the character, and checks that she doesn't sink into it. |
| "Put a desk lamp next to her." | A new prop appears in the scene. |
| "Show me what it looks like now." | The AI takes a screenshot of the Yugodo window. |
| "Undo that." | The last change is reverted. |
| "Open Yugodo, I'm going live." | The window opens with the setup you last saved (Ctrl+S in the Yugodo window). |

Not sure what to ask? Say **"What can you do with Yugodo?"** and your AI will suggest a few ideas.
More example conversations: [CONVERSATIONS.md](CONVERSATIONS.md).

## Status: early release

Works now:

- One-sentence install and opening the window on Windows
- VRM characters (VRM 0.x and 1.0) in a 3D scene
- Face tracking: iPhone (iFacialMocap / Facemotion3d), webcam, VMC input
- Camera, lighting and character changes by talking to your AI
- ChatGPT / Claude desktop apps operate Yugodo directly after install
- Web chats (claude.ai, chatgpt.com) can operate it too, through a connector link

Coming in v1 (being built now):

- Virtual camera / Spout output. Until then, capture the Yugodo window in your streaming software.
- iPhone pairing by QR code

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
