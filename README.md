# FlowLocal

FlowLocal is a fast, native Windows 11 x64 push-to-talk dictation app written in Rust and powered by [Peel Listen 1](https://huggingface.co/BananaPeelLabs/peel-listen-1) via `sherpa-onnx`.

Hold the global shortcut (default `Ctrl+Win`), speak, and release to insert text directly into the active window. Speech recognition runs 100% locally on CPU — no cloud API, no GPU required, no separate LLM pass, and no deterministic text-rewriting heuristics.

## Highlights

- **Fast local CPU inference**: Uses Peel Listen 1 (`71mb` INT8 default, or `46mb` INT4), a 65M-parameter Zipformer transducer that transcribes 10 seconds of speech in ~0.2 seconds on a normal CPU.
- **Native Rust Windows app**: Lightweight Win32 floating status pill (non-activating, draggable), system tray icon, WASAPI microphone capture with automatic resampling to 16 kHz mono, global `WH_KEYBOARD_LL` push-to-talk + double-tap hands-free mode, and safe clipboard/Unicode text insertion.
- **Hotword boosting**: Add custom names and technical terms in Settings to bias beam search toward them.
- **Local history**: SQLite history at `%LOCALAPPDATA%\FlowLocal\history.db` (30-day retention).

## Requirements

- Windows 10/11 x64 and a working microphone.
- Rust toolchain (`cargo`, MSVC build tools) to build from source.
- Internet access once on first launch to download the Peel Listen 1 model files (~71 MB) into `%LOCALAPPDATA%\FlowLocal\Models\peel-listen-1` (override with `FLOWLOCAL_MODELS_DIR`).

## Build and run

From the repository root in PowerShell:

```powershell
cargo test
cargo run --release
```

### CLI benchmark

You can benchmark Peel Listen 1 on any WAV file directly from the terminal:

```powershell
cargo run --release -- --bench path\to\sample.wav
# Optional flags: --46mb, --words "FlowLocal,Kubernetes"
```

## Packaging

To build a portable release (or an Inno Setup 6 installer):

```powershell
.\pack.ps1 -Version 2.0.0 -PortableOnly
# Or with Inno Setup 6 installed:
.\pack.ps1 -Version 2.0.0
```

See [docs/architecture.md](docs/architecture.md) for module details.
