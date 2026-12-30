# Architecture

FlowLocal is a native Windows x64 Rust binary (`flowlocal.exe`) linking `sherpa-onnx` statically for local ASR and managing a hidden, loopback-only `llama.cpp` CPU server (`llama-server.exe`) bound to a Win32 Job Object (`JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE`) for optional neural speech cleanup.

## Dictation flow

```mermaid
flowchart LR
  K["Global WH_KEYBOARD_LL Hook"] --> SM["RecordingStateMachine"]
  SM --> T["ActiveTarget snapshot"]
  SM --> A["WASAPI capture (cpal) -> 16 kHz mono f32"]
  A --> P["PeelEngine (sherpa-onnx Zipformer)"]
  P --> C["CleanupEngine (llama.cpp CPU SLM: Sotto 350M / S1-mini / Off)"]
  C --> I["Safe target restore + paste / SendInput"]
  C --> H["SQLite history"]
```

1. **Shortcut down** (`src/hotkey.rs`, `src/state.rs`): Snapshots the foreground window, process ID, terminal status, and process integrity level (`src/target.rs`), then starts in-memory WASAPI microphone capture (`src/audio.rs`) in the device's native format and resamples to 16 kHz mono `f32`.
2. **Shortcut up** (or second tap in hands-free mode): Stops capture and sends the audio buffer to the resident worker thread (`src/main.rs`).
3. **Stage 1 — ASR** (`src/model.rs`): Splits clips longer than 25 seconds at the quietest window between 15 s and 25 s, pads clips shorter than 1 second, decodes with `sherpa-onnx` (`modified_beam_search`, optional hotwords), and decodes Peel's inline control tokens (`<cap>`, `<upp>`, `<.>`, `<,>`, `<?>`).
4. **Stage 2 — CPU Speech Cleanup** (`src/cleanup.rs`): Unless set to `Off (Raw Peel)`, passes the raw transcript to the resident local `llama-server.exe` (`127.0.0.1` ephemeral port, CPU-only `-ngl 0`, greedy `temperature = 0.0`, single slot with `cache_prompt = true`):
   - **Sotto LFM2.5-350M**: Completion prompt `### Input:\n{raw}\n\n### Output:\n` (BOS added by `llama.cpp`), `repeat_penalty = 1.05`, stops at `###` / `<|im_end|>`.
   - **"S1-mini" by "Superwhisper"**: Exact required system prompt + `[Styling: ...] [Structure: ...] [Context: ...]` control line + non-thinking assistant prefix (`<|im_start|>assistant\n<think>\n\n</think>\n\n`). Empty output on filler-only input is treated as valid no-insert.
   - No deterministic regex or rule-based text rewriting is applied.
5. **Insertion** (`src/insert.rs`): Validates the target window is still alive and same-or-lower integrity, waits for held modifier keys to release, pastes transactionally via clipboard (`Ctrl+V`, or `Shift+Insert` for terminals) and restores previous clipboard text, falling back to Unicode `SendInput` (non-terminals) or clipboard-only recovery. Never presses Enter.

## Modules

- `src/main.rs` — Single-instance Win32 host message loop, ASR + cleanup worker thread, and `--bench` / `--bench-cleanup` CLI runners.
- `src/model.rs` — Hugging Face first-run downloader, Windows ASCII short-path handling, resident `PeelEngine`.
- `src/cleanup.rs` — First-run `llama.cpp` Windows CPU runtime + GGUF downloader, Job-Object-managed `llama-server.exe` lifecycle, and `CleanupEngine`.
- `src/audio.rs` — WASAPI input capture, RMS meter, linear resampler, and WAV reader for benchmarking.
- `src/hotkey.rs` — Dedicated `WH_KEYBOARD_LL` thread tracking configurable modifier chords + Escape cancel.
- `src/state.rs` — Push-to-talk + double-tap hands-free state machine.
- `src/target.rs` & `src/insert.rs` — Target validation, focus restoration, transactional clipboard paste, and Unicode `SendInput`.
- `src/settings.rs` & `src/history.rs` — Atomic JSON settings (`%LOCALAPPDATA%\FlowLocal\settings.json`) and SQLite history (`history.db`).
- `src/ui/` — Warm Ember on Obsidian Glass floating pill (`overlay.rs`), system tray icon/menu (`tray.rs`), and dark native Win32 Settings & History window (`settings_window.rs`).
