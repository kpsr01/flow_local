# Architecture

FlowLocal is a single native Windows x64 Rust binary (`flowlocal.exe`) bundled with the `sherpa-onnx` and `onnxruntime` CPU shared libraries.

## Dictation flow

```mermaid
flowchart LR
  K["Global WH_KEYBOARD_LL Hook"] --> SM["RecordingStateMachine"]
  SM --> T["ActiveTarget snapshot"]
  SM --> A["WASAPI capture (cpal) -> 16 kHz mono f32"]
  A --> P["PeelEngine (sherpa-onnx Zipformer)"]
  P --> I["Safe target restore + paste / SendInput"]
  P --> H["SQLite history"]
```

1. **Shortcut down** (`src/hotkey.rs`, `src/state.rs`): Snapshots the foreground window, process ID, terminal status, and process integrity level (`src/target.rs`), then starts in-memory WASAPI microphone capture (`src/audio.rs`) in the device's native format and resamples to 16 kHz mono `f32`.
2. **Shortcut up** (or second tap in hands-free mode): Stops capture and sends the audio buffer to the resident ASR worker thread (`src/model.rs`).
3. **Inference** (`src/model.rs`): Splits clips longer than 25 seconds at the quietest window between 15 s and 25 s, pads clips shorter than 1 second, decodes with `sherpa-onnx` (`modified_beam_search`, optional hotwords), and decodes Peel's inline control tokens (`<cap>`, `<upp>`, `<.>`, `<,>`, `<?>`). No deterministic rewrite rules are applied.
4. **Insertion** (`src/insert.rs`): Validates the target window is still alive and same-or-lower integrity, waits for held modifier keys to release, pastes transactionally via clipboard (`Ctrl+V`, or `Shift+Insert` for terminals) and restores previous clipboard text, falling back to Unicode `SendInput` (non-terminals) or clipboard-only recovery. Never presses Enter.

## Modules

- `src/main.rs` — Single-instance Win32 host message loop, ASR worker thread, and `--bench` CLI runner.
- `src/model.rs` — Hugging Face first-run downloader, Windows ASCII short-path handling, resident `PeelEngine`.
- `src/audio.rs` — WASAPI input capture, RMS meter, linear resampler, and WAV reader for benchmarking.
- `src/hotkey.rs` — Dedicated `WH_KEYBOARD_LL` thread tracking configurable modifier chords + Escape cancel.
- `src/state.rs` — Push-to-talk + double-tap hands-free state machine.
- `src/target.rs` & `src/insert.rs` — Target validation, focus restoration, transactional clipboard paste, and Unicode `SendInput`.
- `src/settings.rs` & `src/history.rs` — Atomic JSON settings (`%LOCALAPPDATA%\FlowLocal\settings.json`) and SQLite history (`history.db`).
- `src/ui/` — Layered anti-aliased floating pill (`overlay.rs`), system tray icon/menu (`tray.rs`), and native Win32 Settings & History window (`settings_window.rs`).
