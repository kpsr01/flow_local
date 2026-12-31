# FlowLocal

FlowLocal **v3.0** is a fast, native Windows 11 x64 push-to-talk dictation app written in pure Rust, combining [Peel Listen 1](https://huggingface.co/BananaPeelLabs/peel-listen-1) (`sherpa-onnx`, plus optional 99-language Whisper Base INT8) for local CPU speech recognition with a local CPU neural speech-cleanup SLM via `llama.cpp`.

Hold the global shortcut (default `Ctrl+Win`), speak, and release to insert clean text directly into the active window. Everything runs 100% locally on CPU — no cloud API, no GPU required.

## Dictate quietly on a laptop

1. Open **Microphone** and pin the built-in microphone array. Keep Windows processing enabled so the driver can use its array processing. If a pinned device disappears, choose another device explicitly.
2. In a quiet space, choose **Enroll my voice** and speak continuously for six seconds at your usual desk distance and soft volume. Use a full sentence. Existing clear profiles of at least three seconds also work.
3. Select **Office (my voice)** and enable soft voice boost. Hold **Ctrl+Win**, dictate, and release. Try a short paragraph in a blank editor before using it at work.

Office uses VoxLock for streaming extraction and WeSpeaker for a separate match against the enrollment. Both run locally on CPU. The first load downloads model weights. The app pauses live captions in Office mode and skips insertion on an uncertain match. If a model or profile cannot load, dictation waits for the problem to be fixed or for an explicit mode change.

**Limits.** Another person can still leak through, especially during overlapping speech. Short words, whispers, a changed microphone and heavy processing can cause false rejections. Keep spoken submission off in shared spaces. The voice check is a dictation aid, unsuitable for authentication. Office can lag on battery power.

**Storage.** Enrollment saves a local WAV at `%LOCALAPPDATA%\FlowLocal\voice_profile.wav`. Clear the profile under Microphone to remove it. Normal dictation audio stays in memory. Transcript history and scratchpad notes are separate.

### Private Whisper for unvoiced English

Select **Private Whisper** from the tray or under **Microphone**. On first use choose **Enroll whisper (6s)**. In a quiet room, sit at your usual distance and whisper a full sentence without using your speaking voice. For example, try "Please move the design review to Friday morning and send the updated notes to the team." Keep whispering until recording ends. Hold **Ctrl+Win**, wait a brief beat (~0.4 s) for the amber `Mic…` indicator to flip to teal `Whisper`, and try a new sentence in an empty editor.

Private Whisper uses your selected local speech recognizer (`Peel 71 MB` or `Parakeet v3` recommended—no separate model export needed). Before verification, it strips cold-start hardware silence, selects unvoiced frames, suppresses narrowband voiced pitch harmonics (1024-pt STFT median comb filter + gentle Wiener), and checks for a match with your whispered enrollment. Once accepted, ASR receives a separate `140 Hz` high-pass stream with voiced-burst ducking and unvoiced-guided AGC so whispered vowel formants stay intact. A mismatch, voiced bystander, or too little clear sound blocks dictation. It pauses live captions, voice macros, and spoken submission. The local enrollment file is `%LOCALAPPDATA%\FlowLocal\whisper_profile.wav`.

This is experimental. Whispering still produces audible sound. When nearby music or colleagues are louder than an unvoiced whisper on a laptop mic, use **Office** mode with soft voiced speech or a closer wired headset mic.

#### Evaluation

```powershell
cargo build --release --locked
python tools/whisper_check.py
```

The evaluation downloads public Expresso clips from [whisperedAudio-benchmark](https://huggingface.co/datasets/Malfaro43/whisperedAudio-benchmark) into the ignored target folder. It uses an independent whisper recording for enrollment and never accesses the user's microphone or profile. For your own WAVs run `flowlocal --bench-private <folder> --voice-sample <reference.wav> [--71mb|--parakeet]`. The benchmark prints transcripts, uncalibrated cosine scores, and CPU timings without text cleanup or insertion.

### Check Office mode

After a release build, run these commands in PowerShell. The synthetic suite needs Python 3 and Windows desktop voices David and Zira. It checks the words from a target speaker and rejection of a different speaker, noise and silence. It uses a temporary enrollment and never opens the microphone.

```powershell
python tools/office_check.py
.\target\release\flowlocal.exe --list-inputs
```

For a held-out evaluation use a private directory of WAV files, separate from the enrollment. The command below prints text, timing and cosine similarity to stdout. It does not paste text or write history.

```powershell
.\target\release\flowlocal.exe --bench-office .\cases --voice-sample .\profile.wav
```

Test soft speech alone, speech next to a competing talker, the talker alone, a quiet room and typing. Compare the words against a human transcript. Check false insertions separately. The benchmark runs without cleanup or real-time pacing. If body processing exceeds the length of a clip, expect a backlog after release. The app reports time from release handling through insertion, including queued work.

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


Office model sources include [VoxLock](https://github.com/arbazsiddiqui/voxlock) and the [WeSpeaker English VoxCeleb ResNet34 LM export for sherpa-onnx](https://github.com/k2-fsa/sherpa-onnx/releases/tag/speaker-recongition-models).
