# FlowLocal

FlowLocal **v3.0** is a fast, native Windows 11 x64 push-to-talk dictation app written in pure Rust, combining [Peel Listen 1](https://huggingface.co/BananaPeelLabs/peel-listen-1) (`sherpa-onnx`, plus optional 99-language Whisper Base INT8) for local CPU speech recognition with a local CPU neural speech-cleanup SLM via `llama.cpp`.

Hold the global shortcut (default `Ctrl+Win`), speak, and release to insert clean text directly into the active window. Everything runs 100% locally on CPU — no cloud API, no GPU required.

## Highlights (v3.0)

- **Fast local CPU ASR**:
  - **Peel Listen 1** (`71mb` INT8 default, or `46mb` INT4) — 65M-parameter English Zipformer transducer (~180 ms for 5 s of speech on CPU) with live hotword boosting.
  - **Whisper Base Multilingual** (`csukuangfj/sherpa-onnx-whisper-base`, 161 MB INT8) — optional 99-language & Hinglish auto-detection ASR right inside `sherpa-onnx`.
- **Local CPU neural speech cleanup (`llama.cpp`)**:
  - **"S1-mini" by "Superwhisper"** (`superwhisper/s1-mini-GGUF`, 462 MB Q4_K_M, **default**) — fillers, self-corrections, inverse text normalization, lists, email layout, and 4 styling registers (`casual`, `semi-casual`, `semi-formal`, `formal`) with prompt KV caching (~246–364 ms warm on CPU).
  - **Sotto LFM2.5-350M** (`scribekey/sotto-cleanup-350m-gguf`, 219 MB Q4_K_M) — fastest hybrid Conv+Attn prose cleanup.
  - **Off (Raw ASR)** — unloads the cleanup server completely for 0 MB extra RAM.
- **Zero-Screenshot Context Awareness (Win32 UI Automation)**:
  - Automatically routes tone & format per active app (Chat → `casual`, Email/Gmail/Outlook → `semi-formal + email`, Code/Terminal → `semi-casual`, Browser URL/search bars → trims trailing period).
  - Automatically boosts active window titles, git workspace filenames/symbols, and clipboard technical terms into Peel Listen 1.
- **Zero-Effort Self-Learning ("Watch My Backspace")**:
  - Quietly watches the focused text field via Windows UI Automation for 6 seconds after pasting — if you edit a misrecognized word in place, FlowLocal learns it and boosts it automatically in future dictations.
- **Instant 6-Second Post-Paste Action Pill**:
  - Right after pasting, click **Undo**, **Raw**, **Casual / Formal**, or **List** directly on the floating pill to revert or re-roll formatting in ~250 ms without re-speaking (hovering pauses auto-dismiss).
- **Zero-Focus Scratchpad Catch Mode**:
  - Dictate when no text box is focused (Desktop, PDF, video) and FlowLocal catches your thought to clipboard, saves it to **Notes & Macros**, and optionally appends it to an Obsidian / Markdown daily note file.
- **Auto Audio Ducking (WASAPI)** & **Live Pill Captions**:
  - Smoothly ducks other Windows media apps (Spotify, YouTube, VLC) to 15% while speaking and restores original volumes on release.
  - Shows live incremental captions while talking plus instant **`Mic silent?`** dead-mic & clipping alerts.
- **Auto-Incognito Privacy Vault**:
  - Automatically skips saving history and self-learning inside password managers (`1Password`, `Bitwarden`, `KeePass`) and `Incognito` / `InPrivate` browser windows.
- **Live Voice Macros & Opt-In Spoken Triggers**:
  - Expand custom trigger phrases with live variables (`{{date}}`, `{{time}}`, `{{datetime}}`, `{{clipboard}}`, `{{clipboard_list}}`, `{{git_branch}}`, `{{git_commit}}`, `{{app}}`), plus opt-in `"scratch that"` and `"send it"` (chat/terminal only).

## Build and install on Windows

From `flow_local` in PowerShell:

```powershell
cargo test
cargo build --release
.\install-desktop.ps1
```

Or package a portable release / Inno Setup installer:

```powershell
.\pack.ps1 -Version 3.0.0 -PortableOnly
```

## Model attribution & licenses

- **Peel Listen 1** (`BananaPeelLabs/peel-listen-1`) — Apache-2.0.
- **Whisper Base ONNX** (`csukuangfj/sherpa-onnx-whisper-base`, OpenAI Whisper) — MIT.
- **Sotto LFM2.5-350M** (`scribekey/sotto-cleanup-350m-gguf`) — LFM Open License v1.0 / MIT.
- **"S1-mini" by "Superwhisper"** (`superwhisper/s1-mini-GGUF`) — Apache-2.0 with model naming attribution (`"S1-mini"` by `"Superwhisper"`).
