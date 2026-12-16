# For AI assistants

If the user asked you to install or set up Yugodo for the first time (for example, the setup and in-chat preview prompt in [README.md](README.md)), check whether this conversation can run commands on the user's computer first.

- **ChatGPT (web, or a regular chat in the desktop app):** Ask the user to open the [ChatGPT desktop app](https://chatgpt.com/download/) (download it first if needed), switch to **Codex** and say their original message again unchanged; a local Work chat, the Claude desktop app's Code tab or Gemini CLI also work. Refer to the original message without writing a replacement prompt or appending setup steps. End after the handoff.
- **Other chats without local commands:** Use the [desktop handoff for that AI](INSTALL_FOR_AI.md#first-reply-send-the-user-to-their-desktop-ai).
- **Chats with local commands:** Follow [INSTALL_FOR_AI.md](INSTALL_FOR_AI.md) to install or open Yugodo.

For an already paired Yugodo window, use the working Yugodo tools to perform the requested operation.

If the user requested an in-chat preview, follow step 11 of [INSTALL_FOR_AI.md](INSTALL_FOR_AI.md) to call `yugodo_panel` after checking the character and control connection. Report any fallback honestly.

After verified setup, use the matching README completion template with all five bullets, their descriptions and the closing question.

- Don't move the user's mouse or keyboard, and don't bring windows to the front.
- Don't click "Allow" on Windows prompts for the user; ask them to do it.
