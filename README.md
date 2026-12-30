# FlowLocal

FlowLocal is a fast, native Windows 11 x64 push-to-talk dictation app written in Rust, combining [Peel Listen 1](https://huggingface.co/BananaPeelLabs/peel-listen-1) (`sherpa-onnx`) for local CPU speech recognition with a local CPU neural speech-cleanup SLM via `llama.cpp`.

Hold the global shortcut (default `Ctrl+Win`), speak, and release to insert clean text directly into the active window. Everything runs 100% locally on CPU — no cloud API, no GPU required, and no deterministic regex/rule-based text rewriters.

## Highlights

- **Fast local CPU ASR**: Uses Peel Listen 1 (`71mb` INT8 default, or `46mb` INT4), a 65M-parameter Zipformer transducer (~180 ms for 5 s of speech on CPU).
- **Local CPU neural speech cleanup (`llama.cpp`)**:
  - **"S1-mini" by "Superwhisper"** (`superwhisper/s1-mini-GGUF`, 462 MB Q4_K_M, **default**) — handles fillers, self-corrections, inverse text normalization, bulleted/numbered lists, email layout, and 4 styling registers (`casual`, `semi-casual`, `semi-formal`, `formal`) with prompt KV caching (~246–364 ms warm on CPU).
  - **Sotto LFM2.5-350M** (`scribekey/sotto-cleanup-350m-gguf`, 219 MB Q4_K_M) — fastest hybrid Conv+Attn prose cleanup (~175–280 ms on CPU).
  - **Off (Raw Peel)** — unloads the cleanup server completely for 0 MB extra RAM and raw ASR output.
- **Full native desktop app**: Starts quietly in the system tray + draggable floating status pill (pass `--open`, double-click the tray icon, right-click the pill → **Open FlowLocal**, or launch a second instance to open the window) with live **Words & Insights** metrics, searchable **History** (copy cleaned or raw Peel text), **Keyboard shortcut**, **Microphone**, **Speech & cleanup**, **Privacy & storage** (configurable retention), **System status**, and **Updates** (GitHub Releases checker).
- **Hotword boosting**: Add custom names and technical terms in Settings to bias Peel's beam search.
- **Local history**: SQLite history at `%LOCALAPPDATA%\FlowLocal\history.db` (30-day retention).

## Requirements

- Windows 10/11 x64 and a working microphone.
- Rust toolchain (`cargo`, MSVC build tools) to build from source.
- Internet access once on first launch to download:
  - Peel Listen 1 (~71 MB) into `%LOCALAPPDATA%\FlowLocal\Models\peel-listen-1` (override with `FLOWLOCAL_MODELS_DIR`).
  - Official `llama.cpp` Windows CPU runtime (~27 MB) into `%LOCALAPPDATA%\FlowLocal\Runtime\llama-cpp` and the selected cleanup GGUF into `%LOCALAPPDATA%\FlowLocal\Models\cleanup` (override with `FLOWLOCAL_CLEANUP_DIR`).

## Build and run

From the repository root in PowerShell:

```powershell
cargo test
cargo run --release
```

### CLI benchmark

Benchmark full audio (ASR + cleanup) or standalone neural cleanup directly on your CPU:

```powershell
# Full audio pipeline
cargo run --release -- --bench path\to\sample.wav --cleanup sotto
cargo run --release -- --bench path\to\sample.wav --cleanup s1-mini --styling semi-formal --structure lists --context general
cargo run --release -- --bench path\to\sample.wav --cleanup off

# Standalone cleanup benchmark (cold + warm KV-cached latency)
cargo run --release -- --bench-cleanup "so um send it by friday no wait thursday for fifty three dollars" --cleanup s1-mini
```

## Packaging

To build a portable release (or an Inno Setup 6 installer):

```powershell
.\pack.ps1 -Version 2.2.0 -PortableOnly
# Or with Inno Setup 6 installed:
.\pack.ps1 -Version 2.2.0
```

## Model attribution & licenses

- **Peel Listen 1** (`BananaPeelLabs/peel-listen-1`) — Apache-2.0.
- **Sotto LFM2.5-350M** (`scribekey/sotto-cleanup-350m-gguf`, fine-tune `juanquivilla/sotto-cleanup-lfm25-350m` on `LiquidAI/LFM2.5-350M-Base`) — LFM Open License v1.0 / MIT.
- **"S1-mini" by "Superwhisper"** (`superwhisper/s1-mini-GGUF`) — Apache-2.0 with model naming attribution (`"S1-mini"` by `"Superwhisper"`).

See [docs/architecture.md](docs/architecture.md) for module details.
