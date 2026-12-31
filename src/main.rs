#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod audio;
mod cleanup;
mod context;
mod denoiser;
mod ducking;
mod history;
mod hotkey;
mod insert;
mod learner;
mod macros;
mod model;
mod settings;
mod state;
mod speaker;
mod target;
mod ui;
mod update;
mod whisper_dsp;

use crate::audio::{AudioRecorder, StreamingResampler, TARGET_SAMPLE_RATE};
use crate::cleanup::{CleanupEngine, CleanupOptions};
use crate::context::{ContextSnapshot, format_for_target_field};
use crate::denoiser::VoiceDenoiser;
use crate::ducking::AudioDucker;
use crate::history::{HistoryStats, HistoryStore, LearnedWord, ScratchpadNote};
use crate::hotkey::{GlobalHotkey, HotkeyEvent};
use crate::insert::{copy_to_clipboard, insert_text, replace_last_paste, send_enter_key, undo_last_paste};
use crate::learner::{LearnedCorrection, spawn_backspace_watcher};
use crate::macros::{MacroMatch, apply_scratch_that, detect_spoken_send_it, try_expand_macro};
use crate::model::PeelEngine;
use crate::settings::{
    AppSettings, CleanupContext, CleanupModel, CleanupStructure, CleanupStyling, ModelVariant,
    VoiceIsolationMode, VoiceMacro, WhisperMode, app_data_dir, cleanup_models_dir,
    denoiser_models_dir, llama_runtime_dir, load_settings, models_dir, save_settings,
    settings_path, voice_profile_path,
};
use crate::state::{DictationState, RecordingMode, RecordingStateMachine, ShortcutAction};
use crate::target::ActiveTarget;
use crate::ui::overlay::{OverlayAction, OverlaySnapshot, OverlayWindow};
use crate::ui::settings_window::{SettingsUiEvent, SettingsWindow};
use crate::ui::tray::{
    CMD_CHECK_UPDATES, CMD_CLEANUP_OFF, CMD_CLEANUP_S1_MINI, CMD_CLEANUP_SOTTO, CMD_COPY_LAST,
    CMD_ISOLATION_DPDFNET, CMD_ISOLATION_OFF, CMD_ISOLATION_VOXLOCK, CMD_MODEL_46MB,
    CMD_MODEL_71MB, CMD_MODEL_PARAKEET_V3, CMD_MODEL_WHISPER_MULTI, CMD_OPEN_NOTES,
    CMD_OPEN_SETTINGS, CMD_QUIT, CMD_TOGGLE_AUTO_CONTEXT, CMD_TOGGLE_DUCKING,
    CMD_TOGGLE_HANDS_FREE, TrayIcon, WM_TRAY_ICON,
};
use crate::ui::{pcwstr, to_wide};
use crate::update::{CURRENT_VERSION, RELEASES_PAGE_URL, UpdateCheckOutcome, check_for_updates};
use std::cell::RefCell;
use std::fs::OpenOptions;
use std::io::Write;
use std::path::PathBuf;
use std::rc::Rc;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::mpsc::{self, Receiver, RecvTimeoutError, Sender};
use std::sync::Arc;
use std::thread;
use std::time::{Duration, Instant};
use windows::Win32::Foundation::{
    ERROR_ALREADY_EXISTS, GetLastError, HINSTANCE, HWND, LPARAM, LRESULT, WPARAM,
};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::System::SystemInformation::GetLocalTime;
use windows::Win32::System::Threading::CreateMutexW;
use windows::Win32::UI::HiDpi::{
    DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2, SetProcessDpiAwarenessContext,
};
use windows::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DefWindowProcW, DestroyWindow, DispatchMessageW, FindWindowExW, GetMessageW,
    HWND_MESSAGE, KillTimer, MSG, PostMessageW, PostQuitMessage, RegisterClassW, SetTimer,
    TranslateMessage, WM_APP, WM_LBUTTONDBLCLK, WM_RBUTTONUP, WM_TIMER, WNDCLASSW,
};

const WM_WAKE: u32 = WM_APP + 10;
const WM_SHOW_MAIN: u32 = WM_APP + 11;
const WM_SHOW_MENU: u32 = WM_APP + 12;
const TIMER_UI_TICK: usize = 1;
const HOST_CLASS: &str = "FlowLocalMessageHost";

#[derive(Clone, Copy, Debug)]
enum RerollKind {
    Raw,
    Tone(CleanupStyling),
    List,
}

#[derive(Clone, Debug)]
struct LastInsertion {
    target: ActiveTarget,
    raw_transcript: String,
    current_text: String,
    used_opts: CleanupOptions,
    history_id: Option<i64>,
}

enum WorkerCmd {
    LoadEngines {
        variant: ModelVariant,
        cleanup_model: CleanupModel,
        voice_isolation: VoiceIsolationMode,
        threads: i32,
        idle_unload_secs: u64,
        force_reload_denoiser: bool,
    },
    WarmupCleanup,
    BeginStream {
        seq: u64,
        source_rate: u32,
    },
    StreamAudioChunk {
        seq: u64,
        raw_samples: Vec<f32>,
        source_rate: u32,
    },
    PreviewTranscribe {
        seq: u64,
        hotwords: Vec<String>,
        soft_voice_boost: bool,
    },
    Transcribe {
        seq: u64,
        required_mode: VoiceIsolationMode,
        released_at: Instant,
        tail_raw: Vec<f32>,
        source_rate: u32,
        audio_ms: u64,
        hotwords: Vec<String>,
        ctx: ContextSnapshot,
        target: Option<ActiveTarget>,
        soft_voice_boost: bool,
        macros_enabled: bool,
        voice_macros: Vec<VoiceMacro>,
        spoken_scratch_that: bool,
        spoken_send_it: bool,
        scratchpad_catch: bool,
        scratchpad_md_path: Option<String>,
    },
    UndoLast {
        target: ActiveTarget,
        char_count: usize,
    },
    RerollLast {
        last: LastInsertion,
        kind: RerollKind,
    },
    Shutdown,
}

enum AppEvent {
    Hotkey(HotkeyEvent),
    Overlay(OverlayAction),
    ModelStatus(String),
    ModelReady(ModelVariant, CleanupModel, bool, VoiceIsolationMode),
    CleanupWarmState(bool),
    ModelError(String),
    PreviewCaption {
        seq: u64,
        text: String,
    },
    TranscriptionComplete {
        transcript: String,
        raw_transcript: String,
        audio_ms: u64,
        infer_ms: u64,
        target_app: String,
        inserted: bool,
        caught_note: bool,
        incognito: bool,
        isolation_badge: Option<&'static str>,
        method: &'static str,
        error: Option<String>,
        target: Option<ActiveTarget>,
        used_opts: CleanupOptions,
    },
    VoiceEnrolled(VoiceIsolationMode, Result<f32, String>),
    UndoComplete {
        ok: bool,
    },
    RerollComplete {
        ok: bool,
        new_text: String,
        new_opts: CleanupOptions,
        infer_ms: u64,
        label: &'static str,
        error: Option<String>,
    },
    LearnedWords(Vec<LearnedCorrection>),
    UpdateChecked(UpdateCheckOutcome),
    SettingsEvent(SettingsUiEvent),
}

struct AppController {
    host_hwnd: HWND,
    settings: AppSettings,
    state_machine: RecordingStateMachine,
    hotkey: GlobalHotkey,
    ducker: AudioDucker,
    tray: TrayIcon,
    overlay: OverlayWindow,
    settings_window: Option<SettingsWindow>,
    history: Option<HistoryStore>,
    recorder: Option<AudioRecorder>,
    active_target: Option<ActiveTarget>,
    active_context: Option<ContextSnapshot>,
    active_hotwords: Vec<String>,
    recording_started_at: Option<Instant>,
    recording_seq: Arc<AtomicU64>,
    is_recording: Arc<AtomicBool>,
    enrolling_voice: bool,
    stream_raw_cursor: usize,
    live_caption: String,
    preview_in_flight: bool,
    last_preview_at: Option<Instant>,
    last_insertion: Option<LastInsertion>,
    caught_note_pill: bool,
    reset_to_idle_at: Option<Instant>,
    worker_tx: Sender<WorkerCmd>,
    event_rx: Receiver<AppEvent>,
    event_tx: Sender<AppEvent>,
    model_ready: bool,
    profile_ready: bool,
    cleanup_warm: bool,
    status_line: String,
    update_status: String,
    update_url: String,
    update_checking: bool,
    tick: u32,
}

thread_local! {
    static APP: RefCell<Option<Rc<RefCell<AppController>>>> = const { RefCell::new(None) };
}

fn main() {
    let args: Vec<String> = std::env::args().collect();
    if args.iter().any(|a| a == "--list-inputs") {
        unsafe {
            let _ = windows::Win32::System::Console::AttachConsole(
                windows::Win32::System::Console::ATTACH_PARENT_PROCESS,
            );
        }
        println!("{}", serde_json::json!(audio::list_input_devices()));
        return;
    }
    if let Some(pos) = args.iter().position(|a| {
        a == "--bench"
            || a == "--bench-cleanup"
            || a == "--bench-whisper"
            || a == "--bench-private"
            || a == "--bench-office"
            || a == "--bench-isolate"
            || a == "--record-sample"
    }) {
        unsafe {
            let _ = windows::Win32::System::Console::AttachConsole(
                windows::Win32::System::Console::ATTACH_PARENT_PROCESS,
            );
        }
        let cmd = args[pos].as_str();
        let Some(input_arg) = args.get(pos + 1) else {
            eprintln!(
                "Usage:\n  flowlocal --list-inputs\n  flowlocal --bench-private <folder> [--voice-sample <whisper.wav>]\n  flowlocal --bench-office <folder> [--voice-sample <ref.wav>]\n  flowlocal --bench <path.wav> [--46mb|--71mb|--whisper] [--cleanup s1-mini|sotto|off] [--words \"a,b\"]\n  flowlocal --bench-cleanup <text> [--cleanup s1-mini|sotto]\n  flowlocal --bench-isolate <path.wav> [--isolate dpdfnet2|voxlock|off] [--voice-sample <ref.wav>] [--71mb|--46mb|--whisper] [--cleanup s1-mini|sotto|off] [--save-isolated <out.wav>]\n  flowlocal --bench-whisper <path.wav> [--mode auto|on|off]\n  flowlocal --record-sample <out.wav> [--secs 5] [--raw|--no-raw]"
            );
            std::process::exit(2);
        };
        let variant = if args.iter().any(|a| a == "--46mb") {
            ModelVariant::Int4_46Mb
        } else if args.iter().any(|a| a == "--parakeet") {
            ModelVariant::ParakeetTdtV3
        } else if args.iter().any(|a| a == "--whisper") {
            ModelVariant::WhisperBaseMulti
        } else {
            ModelVariant::Int8_71Mb
        };
        let cleanup_model = parse_cleanup_arg(&args);
        let cleanup_opts = parse_cleanup_opts(&args);
        let words = args
            .iter()
            .position(|a| a == "--words")
            .and_then(|i| args.get(i + 1))
            .map(|s| {
                s.split(',')
                    .map(|w| w.trim().to_string())
                    .filter(|w| !w.is_empty())
                    .collect::<Vec<_>>()
            })
            .unwrap_or_default();

        let res = match cmd {
            "--bench-cleanup" => run_bench_cleanup(input_arg, cleanup_model, cleanup_opts),
            "--bench-private" => {
                let mode = VoiceIsolationMode::PrivateWhisper;
                let profile = arg_value(&args, "--voice-sample").map(PathBuf::from).unwrap_or_else(|| mode.profile_path());
                run_voice_suite(PathBuf::from(input_arg), profile, variant, mode)
            }
            "--bench-office" => {
                let profile = arg_value(&args, "--voice-sample").map(PathBuf::from).unwrap_or_else(voice_profile_path);
                run_voice_suite(PathBuf::from(input_arg), profile, variant, VoiceIsolationMode::VoxLock)
            }
            "--bench-isolate" => {
                let iso_mode = match arg_value(&args, "--isolate")
                    .unwrap_or("dpdfnet2")
                    .to_ascii_lowercase()
                    .as_str()
                {
                    "voxlock" => VoiceIsolationMode::VoxLock,
                    "off" | "none" => VoiceIsolationMode::Off,
                    _ => VoiceIsolationMode::DpdfNet2,
                };
                let voice_sample = arg_value(&args, "--voice-sample")
                    .map(PathBuf::from)
                    .unwrap_or_else(voice_profile_path);
                let save_isolated = arg_value(&args, "--save-isolated").map(PathBuf::from);
                let boost = !args.iter().any(|a| a == "--no-boost");
                run_bench_isolate(
                    PathBuf::from(input_arg),
                    iso_mode,
                    voice_sample,
                    boost,
                    variant,
                    cleanup_model,
                    cleanup_opts,
                    words,
                    save_isolated,
                )
            }
            "--bench-whisper" => {
                let wmode = match arg_value(&args, "--mode")
                    .unwrap_or("auto")
                    .to_ascii_lowercase()
                    .as_str()
                {
                    "on" | "always" => WhisperMode::On,
                    "off" => WhisperMode::Off,
                    _ => WhisperMode::Auto,
                };
                let save_enhanced = arg_value(&args, "--save-enhanced").map(PathBuf::from);
                run_bench_whisper(
                    PathBuf::from(input_arg),
                    wmode,
                    variant,
                    cleanup_model,
                    cleanup_opts,
                    words,
                    save_enhanced,
                )
            }
            "--record-sample" => {
                let secs = arg_value(&args, "--secs")
                    .and_then(|v| v.parse::<u64>().ok())
                    .unwrap_or(5)
                    .clamp(1, 30);
                let prefer_raw = args.iter().any(|a| a == "--raw");
                run_record_sample(PathBuf::from(input_arg), secs, prefer_raw)
            }
            _ => run_bench(PathBuf::from(input_arg), variant, cleanup_model, cleanup_opts, words),
        };
        if let Err(err) = res {
            eprintln!("Benchmark failed: {err}");
            std::process::exit(1);
        }
        return;
    }

    let open_main = args
        .iter()
        .any(|a| a.eq_ignore_ascii_case("--open") || a.eq_ignore_ascii_case("--show"));
    run_app(open_main);
}

fn arg_value<'a>(args: &'a [String], flag: &str) -> Option<&'a str> {
    args.iter()
        .position(|a| a == flag)
        .and_then(|i| args.get(i + 1))
        .map(String::as_str)
}

fn parse_cleanup_arg(args: &[String]) -> CleanupModel {
    match arg_value(args, "--cleanup")
        .unwrap_or("s1-mini")
        .to_ascii_lowercase()
        .as_str()
    {
        "off" | "raw" | "none" => CleanupModel::Off,
        "sotto" | "sotto-350m" => CleanupModel::Sotto350m,
        _ => CleanupModel::S1Mini,
    }
}

fn parse_cleanup_opts(args: &[String]) -> CleanupOptions {
    let styling = match arg_value(args, "--styling")
        .unwrap_or("semi-formal")
        .to_ascii_lowercase()
        .as_str()
    {
        "casual" => CleanupStyling::Casual,
        "semi-casual" => CleanupStyling::SemiCasual,
        "formal" => CleanupStyling::Formal,
        _ => CleanupStyling::SemiFormal,
    };
    let structure = match arg_value(args, "--structure")
        .unwrap_or("prose")
        .to_ascii_lowercase()
        .as_str()
    {
        "lists" | "list" => CleanupStructure::Lists,
        _ => CleanupStructure::Prose,
    };
    let context = match arg_value(args, "--context")
        .unwrap_or("general")
        .to_ascii_lowercase()
        .as_str()
    {
        "email" => CleanupContext::Email,
        _ => CleanupContext::General,
    };
    CleanupOptions {
        styling,
        structure,
        context,
    }
}

fn run_bench_cleanup(
    raw_text: &str,
    cleanup_model: CleanupModel,
    opts: CleanupOptions,
) -> Result<(), String> {
    let threads = AppSettings::default().threads;
    let t0 = Instant::now();
    let cleanup = CleanupEngine::start_or_download(
        &llama_runtime_dir(),
        &cleanup_models_dir(),
        cleanup_model,
        threads,
        |status| println!("[cleanup] {status}"),
    )?;
    let load_ms = t0.elapsed().as_millis();

    let Some(engine) = cleanup else {
        println!("cleanup   : Off");
        println!("output    : {raw_text}");
        return Ok(());
    };

    let t1 = Instant::now();
    let first = engine.clean(raw_text, opts)?;
    let cold_ms = t1.elapsed().as_secs_f64() * 1000.0;

    let t2 = Instant::now();
    let second = engine.clean(raw_text, opts)?;
    let warm_ms = t2.elapsed().as_secs_f64() * 1000.0;

    println!("cleanup   : {}", cleanup_model.label());
    println!("threads   : {threads}");
    println!("load_ms   : {load_ms}");
    println!("cold_ms   : {cold_ms:.1}");
    println!("warm_ms   : {warm_ms:.1}");
    println!("input     : {raw_text}");
    println!("output    : {first}");
    if first != second {
        println!("output_2  : {second}");
    }
    Ok(())
}

fn run_bench(
    wav_path: PathBuf,
    variant: ModelVariant,
    cleanup_model: CleanupModel,
    cleanup_opts: CleanupOptions,
    words: Vec<String>,
) -> Result<(), String> {
    let threads = AppSettings::default().threads;
    let t0 = Instant::now();
    let engine = PeelEngine::load_or_download(&models_dir(), variant, threads, |status| {
        println!("[asr] {status}");
    })?;
    let asr_load_ms = t0.elapsed().as_millis();

    let t_cl0 = Instant::now();
    let cleanup = CleanupEngine::start_or_download(
        &llama_runtime_dir(),
        &cleanup_models_dir(),
        cleanup_model,
        threads,
        |status| println!("[cleanup] {status}"),
    )?;
    let cleanup_load_ms = t_cl0.elapsed().as_millis();

    let samples = audio::read_wav_mono_16k(&wav_path)?;
    let audio_secs = samples.len() as f64 / model::SAMPLE_RATE as f64;

    let t1 = Instant::now();
    let raw_text = engine.transcribe(&samples, &words);
    let asr_ms = t1.elapsed().as_secs_f64() * 1000.0;

    let (final_text, cleanup_ms) = if let Some(cl) = cleanup.as_ref() {
        let t2 = Instant::now();
        let cleaned = cl.clean(&raw_text, cleanup_opts)?;
        (cleaned, t2.elapsed().as_secs_f64() * 1000.0)
    } else {
        (raw_text.clone(), 0.0)
    };

    let total_ms = asr_ms + cleanup_ms;
    let rtfx = if total_ms > 0.0 {
        audio_secs / (total_ms / 1000.0)
    } else {
        0.0
    };

    println!("asr       : {}", variant.label());
    println!("cleanup   : {}", cleanup_model.label());
    println!("threads   : {threads}");
    println!("asr_load  : {asr_load_ms} ms");
    println!("cl_load   : {cleanup_load_ms} ms");
    println!("audio_sec : {audio_secs:.2}");
    println!("asr_ms    : {asr_ms:.1}");
    println!("cleanup_ms: {cleanup_ms:.1}");
    println!("total_ms  : {total_ms:.1}");
    println!("speed     : {rtfx:.1}x real-time");
    println!("raw       : {raw_text}");
    println!("final     : {final_text}");
    Ok(())
}

fn run_record_sample(out_path: PathBuf, secs: u64, prefer_raw: bool) -> Result<(), String> {
    let settings = load_settings(&settings_path());
    println!("Recording {secs}s sample (prefer_raw={prefer_raw})… speak or whisper now.");
    let rec = AudioRecorder::start_with_options(settings.microphone.as_deref(), prefer_raw, true)?;
    let used_raw = rec.using_raw_mic();
    thread::sleep(Duration::from_secs(secs));
    let (samples, duration_ms) = rec.stop();
    let an = whisper_dsp::analyze_audio(&samples);
    audio::write_wav_mono_16k(&out_path, &samples)?;
    println!("saved     : {}", out_path.display());
    println!("duration  : {duration_ms} ms");
    println!("wasapi_raw: {used_raw}");
    println!(
        "acoustics : overall_rms={:.5} active_rms={:.5} noise_rms={:.5} snr={:.1}dB tilt={:.2} voicing={:.2}",
        an.overall_rms, an.active_rms, an.noise_floor_rms, an.snr_db, an.high_low_ratio, an.voicing_ratio
    );
    println!("detected  : has_speech={} is_whisper={}", an.has_speech, an.is_whisper);
    Ok(())
}

fn run_bench_whisper(
    wav_path: PathBuf,
    mode: WhisperMode,
    variant: ModelVariant,
    cleanup_model: CleanupModel,
    cleanup_opts: CleanupOptions,
    words: Vec<String>,
    save_enhanced: Option<PathBuf>,
) -> Result<(), String> {
    let threads = AppSettings::default().threads;
    let engine = PeelEngine::load_or_download(&models_dir(), variant, threads, |status| {
        println!("[asr] {status}");
    })?;
    let cleanup = CleanupEngine::start_or_download(
        &llama_runtime_dir(),
        &cleanup_models_dir(),
        cleanup_model,
        threads,
        |status| println!("[cleanup] {status}"),
    )?;

    let samples = audio::read_wav_mono_16k(&wav_path)?;
    let audio_secs = samples.len() as f64 / model::SAMPLE_RATE as f64;

    let t_base = Instant::now();
    let base_raw = engine.transcribe(&samples, &words);
    let base_asr_ms = t_base.elapsed().as_secs_f64() * 1000.0;

    let t_dsp = Instant::now();
    let proc = whisper_dsp::process_for_asr(&samples, mode);
    let dsp_ms = t_dsp.elapsed().as_secs_f64() * 1000.0;

    if let Some(out) = save_enhanced.as_ref() {
        audio::write_wav_mono_16k(out, &proc.samples)?;
    }

    let t_enh = Instant::now();
    let enh_raw = if proc.analysis.has_speech {
        engine.transcribe_with_min_rms(
            &proc.samples,
            &words,
            if proc.applied_whisper_dsp { 0.0002 } else { 0.0015 },
        )
    } else {
        String::new()
    };
    let enh_asr_ms = t_enh.elapsed().as_secs_f64() * 1000.0;

    let (enh_final, cleanup_ms) = if let Some(cl) = cleanup.as_ref()
        && !enh_raw.is_empty()
    {
        let t_cl = Instant::now();
        let cleaned = cl.clean(&enh_raw, cleanup_opts)?;
        (cleaned, t_cl.elapsed().as_secs_f64() * 1000.0)
    } else {
        (enh_raw.clone(), 0.0)
    };

    let an = proc.analysis;
    println!("file        : {} ({audio_secs:.2}s)", wav_path.display());
    println!("asr         : {} | cleanup: {} | mode: {}", variant.label(), cleanup_model.short_label(), mode.short_label());
    println!(
        "acoustics   : overall_rms={:.5} active_rms={:.5} noise_rms={:.5} snr={:.1}dB tilt={:.2} voicing={:.2}",
        an.overall_rms, an.active_rms, an.noise_floor_rms, an.snr_db, an.high_low_ratio, an.voicing_ratio
    );
    println!(
        "classifier  : has_speech={} is_whisper={} dsp_applied={} ({dsp_ms:.2} ms)",
        an.has_speech, an.is_whisper, proc.applied_whisper_dsp
    );
    println!("baseline    : ({base_asr_ms:.1} ms) {base_raw}");
    println!("whisper_raw : ({enh_asr_ms:.1} ms) {enh_raw}");
    println!("whisper_out : ({cleanup_ms:.1} ms cleanup) {enh_final}");
    Ok(())
}

#[allow(clippy::too_many_arguments)]
fn run_bench_isolate(
    wav_path: PathBuf,
    iso_mode: VoiceIsolationMode,
    voice_sample: PathBuf,
    boost: bool,
    variant: ModelVariant,
    cleanup_model: CleanupModel,
    cleanup_opts: CleanupOptions,
    words: Vec<String>,
    save_isolated: Option<PathBuf>,
) -> Result<(), String> {
    let threads = AppSettings::default().threads;
    let engine = PeelEngine::load_or_download(&models_dir(), variant, threads, |status| {
        println!("[asr] {status}");
    })?;
    let t_d0 = Instant::now();
    let mut denoiser = VoiceDenoiser::load_or_download(
        &denoiser_models_dir(),
        &voice_sample,
        iso_mode,
        threads,
        |status| println!("[isolate] {status}"),
    )?;
    let iso_load_ms = t_d0.elapsed().as_millis();

    let cleanup = CleanupEngine::start_or_download(
        &llama_runtime_dir(),
        &cleanup_models_dir(),
        cleanup_model,
        threads,
        |status| println!("[cleanup] {status}"),
    )?;

    let samples = audio::read_wav_mono_16k(&wav_path)?;
    let audio_secs = samples.len() as f64 / model::SAMPLE_RATE as f64;
    let in_an = whisper_dsp::analyze_audio(&samples);

    let t_base = Instant::now();
    let base_raw = engine.transcribe(&samples, &words);
    let base_asr_ms = t_base.elapsed().as_secs_f64() * 1000.0;

    // Simulate real-time streaming while speaking: feed all chunks except the final 80 ms tail,
    // then time ONLY the post-release flush + ASR!
    let t_iso_total = Instant::now();
    let mut flush_ms = 0.0f64;
    let (iso_samples, has_speech) = if let Some(d) = denoiser.as_mut() {
        d.begin_stream();
        let tail_len = 1280usize.min(samples.len());
        let body = &samples[..samples.len() - tail_len];
        let tail = &samples[samples.len() - tail_len..];
        for ch in body.chunks(1280) {
            d.push_stream(ch);
        }
        let t_flush = Instant::now();
        let res = d.finish_stream(tail, boost);
        println!("speaker_score: {:?}", d.last_score);
        flush_ms = t_flush.elapsed().as_secs_f64() * 1000.0;
        res
    } else {
        (samples.clone(), true)
    };
    let iso_ms = t_iso_total.elapsed().as_secs_f64() * 1000.0;

    if let Some(out) = save_isolated.as_ref() {
        audio::write_wav_mono_16k(out, &iso_samples)?;
    }

    let out_an = if iso_samples.is_empty() {
        whisper_dsp::WhisperAnalysis::default()
    } else {
        whisper_dsp::analyze_audio(&iso_samples)
    };

    let t_asr = Instant::now();
    let iso_raw = if denoiser.is_none() {
        base_raw.clone()
    } else if has_speech {
        engine.transcribe_with_min_rms(&iso_samples, &words, 0.0005)
    } else {
        String::new()
    };
    let iso_asr_ms = t_asr.elapsed().as_secs_f64() * 1000.0;

    let (iso_final, cleanup_ms) = if let Some(cl) = cleanup.as_ref()
        && !iso_raw.is_empty()
    {
        let t_cl = Instant::now();
        let cleaned = cl.clean(&iso_raw, cleanup_opts)?;
        (cleaned, t_cl.elapsed().as_secs_f64() * 1000.0)
    } else {
        (iso_raw.clone(), 0.0)
    };

    println!("file        : {} ({audio_secs:.2}s)", wav_path.display());
    println!(
        "isolation   : {} (load={iso_load_ms}ms, enrolled={}, boost={boost})",
        iso_mode.label(),
        denoiser.as_ref().is_some_and(|d| d.is_enrolled())
    );
    println!(
        "input_rms   : overall={:.5} active={:.5} noise={:.5} snr={:.1}dB",
        in_an.overall_rms, in_an.active_rms, in_an.noise_floor_rms, in_an.snr_db
    );
    println!(
        "isolated_rms: overall={:.5} active={:.5} noise={:.5} snr={:.1}dB has_speech={has_speech}",
        out_an.overall_rms, out_an.active_rms, out_an.noise_floor_rms, out_an.snr_db
    );
    println!(
        "iso_ms      : {iso_ms:.1} ms total ({:.1}x RT) | post-release flush: {flush_ms:.1} ms",
        audio_secs / (iso_ms.max(0.1) / 1000.0)
    );
    println!("baseline    : ({base_asr_ms:.1} ms) {base_raw}");
    println!("isolated_raw: ({iso_asr_ms:.1} ms) {iso_raw}");
    println!("isolated_out: ({cleanup_ms:.1} ms cleanup) {iso_final}");
    Ok(())
}

/// Reuse both engines across a folder of labeled WAVs. Never paste or update history.
fn run_voice_suite(dir: PathBuf, profile: PathBuf, variant: ModelVariant, mode: VoiceIsolationMode) -> Result<(), String> {
    let threads = AppSettings::default().threads;
    let mut files: Vec<_> = std::fs::read_dir(dir).map_err(|e| e.to_string())?
        .filter_map(Result::ok).map(|e| e.path())
        .filter(|p| p.extension().is_some_and(|e| e.eq_ignore_ascii_case("wav")))
        .collect();
    files.sort();
    if files.is_empty() { return Err("Expected a directory of WAV files".into()); }
    let mut processor = VoiceDenoiser::load_or_download(&denoiser_models_dir(), &profile,
        mode, threads, |_| {})?.ok_or("Voice processing unavailable")?;
    let engine = PeelEngine::load_or_download(&models_dir(), variant, threads, |_| {})?;
    for file in files {
        let audio = audio::read_wav_mono_16k(&file)?;
        let (snr, voicing, active_voicing) = if mode == VoiceIsolationMode::PrivateWhisper {
            match whisper_dsp::prepare_private_whisper_verify(&audio) {
                Some(p) => (p.unvoiced_snr_db, 1.0 - p.unvoiced_fraction, 1.0 - p.unvoiced_fraction),
                None => (0.0, 1.0, 1.0),
            }
        } else {
            let a = whisper_dsp::analyze_audio(&audio);
            (a.snr_db, a.voicing_ratio, a.active_voicing)
        };
        processor.begin_stream();
        let start = Instant::now();
        for chunk in audio.chunks(1280) { processor.push_stream(chunk); }
        let body_ms = start.elapsed().as_millis();
        let (isolated, accepted) = processor.finish_stream(&[], true);
        let isolation_ms = start.elapsed().as_millis();
        let text = if accepted { engine.transcribe_with_min_rms(&isolated, &[], 0.0005) }
            else { String::new() };
        println!("{}", serde_json::json!({
            "file": file.file_name().unwrap_or_default().to_string_lossy(),
            "audio_ms": audio.len()/16, "body_ms": body_ms, "isolation_ms": isolation_ms,
            "total_ms": start.elapsed().as_millis(), "score": processor.last_score,
            "active_voicing": active_voicing, "rejection": processor.whisper_rejection,
            "voicing": voicing, "snr": snr, "accepted": accepted, "text": text
        }));
    }
    Ok(())
}

fn run_app(show_main_on_start: bool) {
    install_crash_logger();
    unsafe {
        let _ = SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2);
        let mutex_name = to_wide("Local\\FlowLocalSingleInstance");
        let _mutex = CreateMutexW(None, true, pcwstr(&mutex_name));
        if GetLastError() == ERROR_ALREADY_EXISTS {
            let cls = to_wide(HOST_CLASS);
            if let Ok(existing) = FindWindowExW(HWND_MESSAGE, None, pcwstr(&cls), None)
                && !existing.is_invalid()
            {
                let _ = PostMessageW(existing, WM_SHOW_MAIN, WPARAM(0), LPARAM(0));
            }
            return;
        }
    }

    let host_hwnd = match create_host_window() {
        Ok(h) => h,
        Err(_) => return,
    };

    let settings = load_settings(&settings_path());
    let (event_tx, event_rx) = mpsc::channel::<AppEvent>();
    let (hk_tx, hk_rx) = mpsc::channel::<HotkeyEvent>();

    let wake_hwnd = host_hwnd.0 as isize;
    let event_tx_hk = event_tx.clone();
    thread::Builder::new()
        .name("flowlocal-hk-bridge".into())
        .spawn(move || {
            while let Ok(evt) = hk_rx.recv() {
                let _ = event_tx_hk.send(AppEvent::Hotkey(evt));
                wake_ui(wake_hwnd);
            }
        })
        .ok();

    let hotkey = match GlobalHotkey::start(&settings.shortcut_modifiers, hk_tx) {
        Ok(h) => h,
        Err(_) => return,
    };

    let recording_seq = Arc::new(AtomicU64::new(0));
    let is_recording = Arc::new(AtomicBool::new(false));
    let (worker_tx, worker_rx) = mpsc::channel::<WorkerCmd>();
    spawn_asr_worker(
        worker_rx,
        event_tx.clone(),
        wake_hwnd,
        Arc::clone(&recording_seq),
        Arc::clone(&is_recording),
    );

    let initial_status = format!(
        "FlowLocal — Loading {} + {}…",
        settings.model_variant.label(),
        settings.cleanup_model.short_label()
    );
    let tray = match TrayIcon::add(host_hwnd, &initial_status) {
        Ok(t) => t,
        Err(_) => return,
    };

    let tx_ov = event_tx.clone();
    let initial_pos = match (settings.overlay_left, settings.overlay_top) {
        (Some(x), Some(y)) => Some((x, y)),
        _ => None,
    };
    let overlay = match OverlayWindow::create(
        initial_pos,
        Box::new(move |act| {
            let _ = tx_ov.send(AppEvent::Overlay(act));
            wake_ui(wake_hwnd);
        }),
    ) {
        Ok(o) => o,
        Err(_) => return,
    };

    let history = HistoryStore::open(&app_data_dir().join("history.db"), settings.retention_days).ok();
    let ducker = AudioDucker::start();

    let _ = worker_tx.send(WorkerCmd::LoadEngines {
        variant: settings.model_variant,
        cleanup_model: settings.cleanup_model,
        voice_isolation: settings.voice_isolation,
        threads: settings.threads,
        idle_unload_secs: settings.cleanup_idle_unload_secs,
        force_reload_denoiser: false,
    });

    let controller = Rc::new(RefCell::new(AppController {
        host_hwnd,
        settings,
        state_machine: RecordingStateMachine::new(),
        hotkey,
        ducker,
        tray,
        overlay,
        settings_window: None,
        history,
        recorder: None,
        active_target: None,
        active_context: None,
        active_hotwords: Vec::new(),
        recording_started_at: None,
        recording_seq,
        is_recording,
        enrolling_voice: false,
        stream_raw_cursor: 0,
        live_caption: String::new(),
        preview_in_flight: false,
        last_preview_at: None,
        last_insertion: None,
        caught_note_pill: false,
        reset_to_idle_at: None,
        worker_tx,
        event_rx,
        event_tx,
        model_ready: false,
        profile_ready: false,
        cleanup_warm: false,
        status_line: initial_status,
        update_status: format!("Installed version v{CURRENT_VERSION}. Ready to check for updates."),
        update_url: RELEASES_PAGE_URL.to_string(),
        update_checking: false,
        tick: 0,
    }));

    controller.borrow_mut().render_overlay();
    if show_main_on_start {
        controller.borrow_mut().open_settings_window();
    }
    APP.with(|cell| *cell.borrow_mut() = Some(Rc::clone(&controller)));

    unsafe {
        SetTimer(host_hwnd, TIMER_UI_TICK, 33, None);
        let mut msg = MSG::default();
        while GetMessageW(&mut msg, None, 0, 0).as_bool() {
            let _ = TranslateMessage(&msg);
            DispatchMessageW(&msg);
        }
        let _ = KillTimer(host_hwnd, TIMER_UI_TICK);
    }

    if let Some(ctrl) = APP.with(|cell| cell.borrow_mut().take()) {
        ctrl.borrow().ducker.restore();
        let _ = ctrl.borrow().worker_tx.send(WorkerCmd::Shutdown);
    }
    unsafe {
        let _ = DestroyWindow(host_hwnd);
    }
}

fn spawn_asr_worker(
    rx: Receiver<WorkerCmd>,
    tx: Sender<AppEvent>,
    wake_hwnd: isize,
    recording_seq: Arc<AtomicU64>,
    is_recording: Arc<AtomicBool>,
) {
    thread::Builder::new()
        .name("flowlocal-asr".into())
        .spawn(move || {
            let mut engine: Option<PeelEngine> = None;
            let mut denoiser: Option<VoiceDenoiser> = None;
            let mut cleanup: Option<CleanupEngine> = None;
            let mut active_stream_seq: u64 = 0;
            let mut stream_resampler: Option<StreamingResampler> = None;
            let mut raw_accum_16k: Vec<f32> = Vec::new();
            let mut configured_cleanup = CleanupModel::Off;
            let mut configured_threads: i32 = AppSettings::default().threads;
            let mut idle_unload_secs: u64 = AppSettings::default().cleanup_idle_unload_secs;
            let mut last_cleanup_use = Instant::now();
            let asr_root = models_dir();
            let denoiser_root = denoiser_models_dir();

            let cl_models_root = cleanup_models_dir();
            let cl_runtime_root = llama_runtime_dir();

            let ensure_cleanup_running = |cleanup: &mut Option<CleanupEngine>,
                                          last_use: &mut Instant,
                                          model: CleanupModel,
                                          threads: i32|
             -> Result<(), String> {
                if model == CleanupModel::Off {
                    if cleanup.take().is_some() {
                        let _ = tx.send(AppEvent::CleanupWarmState(false));
                        wake_ui(wake_hwnd);
                    }
                    return Ok(());
                }
                let ready = cleanup
                    .as_ref()
                    .is_some_and(|c| c.model() == model && c.threads() == threads);
                if ready {
                    *last_use = Instant::now();
                    return Ok(());
                }
                *cleanup = None;
                let loaded = CleanupEngine::start_or_download(
                    &cl_runtime_root,
                    &cl_models_root,
                    model,
                    threads,
                    |_| {},
                )?;
                let warm = loaded.is_some();
                *cleanup = loaded;
                *last_use = Instant::now();
                let _ = tx.send(AppEvent::CleanupWarmState(warm));
                wake_ui(wake_hwnd);
                Ok(())
            };

            loop {
                let cmd = if cleanup.is_some() && idle_unload_secs > 0 {
                    match rx.recv_timeout(Duration::from_secs(10)) {
                        Ok(c) => c,
                        Err(RecvTimeoutError::Timeout) => {
                            if !is_recording.load(Ordering::Relaxed)
                                && last_cleanup_use.elapsed() >= Duration::from_secs(idle_unload_secs)
                            {
                                cleanup = None;
                                let _ = tx.send(AppEvent::CleanupWarmState(false));
                                wake_ui(wake_hwnd);
                            }
                            continue;
                        }
                        Err(RecvTimeoutError::Disconnected) => break,
                    }
                } else {
                    match rx.recv() {
                        Ok(c) => c,
                        Err(_) => break,
                    }
                };

                match cmd {
                    WorkerCmd::LoadEngines {
                        variant,
                        cleanup_model,
                        voice_isolation,
                        threads,
                        idle_unload_secs: new_idle_secs,
                        force_reload_denoiser,
                    } => {
                        configured_cleanup = cleanup_model;
                        configured_threads = threads;
                        idle_unload_secs = new_idle_secs;

                        let voice_profile = voice_isolation.profile_path();
                        let private = voice_isolation == VoiceIsolationMode::PrivateWhisper;
                        if private && !denoiser::has_voice_profile(&voice_profile) {
                            denoiser = None;
                            let _ = tx.send(AppEvent::ModelError("Enroll a whisper under Microphone".into()));
                            wake_ui(wake_hwnd);
                            continue;
                        }
                        let asr_ready = engine
                            .as_ref()
                            .is_some_and(|e| e.variant() == variant && e.threads() == threads);
                        if !asr_ready {
                            let tx_status = tx.clone();
                            let loaded = PeelEngine::load_or_download(&asr_root, variant, threads, |msg| {
                                let _ = tx_status.send(AppEvent::ModelStatus(msg.to_string()));
                                wake_ui(wake_hwnd);
                            });
                            match loaded {
                                Ok(loaded) => engine = Some(loaded),
                                Err(err) => {
                                    engine = None;
                                    let _ = tx.send(AppEvent::ModelError(err));
                                    wake_ui(wake_hwnd);
                                    continue;
                                }
                            }
                        }

                        if voice_isolation == VoiceIsolationMode::Off {
                            denoiser = None;
                        } else {
                            let denoiser_ready = !force_reload_denoiser
                                && denoiser
                                    .as_ref()
                                    .is_some_and(|d| d.matches_config(voice_isolation, threads, &voice_profile));
                            if !denoiser_ready {
                                denoiser = None;
                                let tx_status = tx.clone();
                                match VoiceDenoiser::load_or_download(
                                    &denoiser_root,
                                    &voice_profile,
                                    voice_isolation,
                                    threads,
                                    |msg| {
                                        let _ = tx_status.send(AppEvent::ModelStatus(msg.to_string()));
                                        wake_ui(wake_hwnd);
                                    },
                                ) {
                                    Ok(loaded) => denoiser = loaded,
                                    Err(err) => {
                                        let _ = tx.send(AppEvent::ModelError(format!(
                                            "Isolation unavailable: {err}"
                                        )));
                                        wake_ui(wake_hwnd);
                                        continue;
                                    }
                                }
                            }
                        }

                        if cleanup_model == CleanupModel::Off {
                            cleanup = None;
                        } else {
                            let tx_status = tx.clone();
                            if let Err(err) = CleanupEngine::ensure_assets(
                                &cl_runtime_root,
                                &cl_models_root,
                                cleanup_model,
                                |msg| {
                                    let _ = tx_status.send(AppEvent::ModelStatus(msg.to_string()));
                                    wake_ui(wake_hwnd);
                                },
                            ) {
                                cleanup = None;
                                let _ = tx.send(AppEvent::ModelError(err));
                                wake_ui(wake_hwnd);
                                continue;
                            }

                            let matches_running = cleanup
                                .as_ref()
                                .is_some_and(|cl| cl.model() == cleanup_model && cl.threads() == threads);

                            if !matches_running {
                                cleanup = None;
                            }

                            // When idle auto-sleep is disabled (0), start immediately.
                            // When idle auto-sleep is enabled (>0), stay at 0 MB until dictation wakes it.
                            if idle_unload_secs == 0 && cleanup.is_none() {
                                let tx_status = tx.clone();
                                match CleanupEngine::start_or_download(
                                    &cl_runtime_root,
                                    &cl_models_root,
                                    cleanup_model,
                                    threads,
                                    |msg| {
                                        let _ = tx_status.send(AppEvent::ModelStatus(msg.to_string()));
                                        wake_ui(wake_hwnd);
                                    },
                                ) {
                                    Ok(loaded) => {
                                        cleanup = loaded;
                                        last_cleanup_use = Instant::now();
                                    }
                                    Err(err) => {
                                        let _ = tx.send(AppEvent::ModelError(err));
                                        wake_ui(wake_hwnd);
                                        continue;
                                    }
                                }
                            }
                        }

                        let _ = tx.send(AppEvent::ModelReady(
                            variant,
                            cleanup_model,
                            cleanup.is_some(),
                            denoiser.as_ref().map_or(VoiceIsolationMode::Off, VoiceDenoiser::mode),
                        ));
                        wake_ui(wake_hwnd);
                    }
                    WorkerCmd::WarmupCleanup => {
                        if configured_cleanup != CleanupModel::Off {
                            let _ = ensure_cleanup_running(
                                &mut cleanup,
                                &mut last_cleanup_use,
                                configured_cleanup,
                                configured_threads,
                            );
                        }
                    }
                    WorkerCmd::BeginStream { seq, source_rate } => {
                        if recording_seq.load(Ordering::Relaxed) != seq {
                            continue;
                        }
                        active_stream_seq = seq;
                        stream_resampler = Some(StreamingResampler::new(source_rate, TARGET_SAMPLE_RATE));
                        raw_accum_16k.clear();
                        if let Some(d) = denoiser.as_mut() {
                            d.begin_stream();
                        }
                    }
                    WorkerCmd::StreamAudioChunk {
                        seq,
                        raw_samples,
                        source_rate,
                    } => {
                        if recording_seq.load(Ordering::Relaxed) != seq || raw_samples.is_empty() {
                            continue;
                        }
                        if active_stream_seq != seq {
                            active_stream_seq = seq;
                            stream_resampler =
                                Some(StreamingResampler::new(source_rate, TARGET_SAMPLE_RATE));
                            raw_accum_16k.clear();
                            if let Some(d) = denoiser.as_mut() {
                                d.begin_stream();
                            }
                        }
                        let resampler = stream_resampler.get_or_insert_with(|| {
                            StreamingResampler::new(source_rate, TARGET_SAMPLE_RATE)
                        });
                        if resampler.from_rate() != source_rate {
                            *resampler = StreamingResampler::new(source_rate, TARGET_SAMPLE_RATE);
                        }
                        let chunk_16k = resampler.process(&raw_samples);
                        if let Some(d) = denoiser.as_mut() {
                            d.push_stream(&chunk_16k);
                        } else {
                            raw_accum_16k.extend_from_slice(&chunk_16k);
                        }
                    }
                    WorkerCmd::PreviewTranscribe {
                        seq,
                        hotwords,
                        soft_voice_boost,
                    } => {
                        // Drop immediately if recording already stopped or restarted
                        if !is_recording.load(Ordering::Relaxed) || recording_seq.load(Ordering::Relaxed) != seq || active_stream_seq != seq {
                            continue;
                        }
                        if let Some(eng) = engine.as_ref() {
                            let text = if let Some(d) = denoiser.as_ref() {
                                let snap = d.stream_tail_snapshot(6);
                                if snap.len() >= model::SAMPLE_RATE as usize {
                                    let (norm, has_sp, _) =
                                        whisper_dsp::post_isolation_normalize(&snap, soft_voice_boost);
                                    if has_sp {
                                        eng.transcribe_with_min_rms(&norm, &hotwords, 0.0005)
                                    } else {
                                        String::new()
                                    }
                                } else {
                                    String::new()
                                }
                            } else {
                                let max_len = model::SAMPLE_RATE as usize * 6;
                                let start = raw_accum_16k.len().saturating_sub(max_len);
                                eng.transcribe(&raw_accum_16k[start..], &hotwords)
                            };
                            if recording_seq.load(Ordering::Relaxed) == seq {
                                let _ = tx.send(AppEvent::PreviewCaption { seq, text });
                                wake_ui(wake_hwnd);
                            }
                        }
                    }
                    WorkerCmd::Transcribe {
                        seq,
                        required_mode,
                        released_at,
                        tail_raw,
                        source_rate,
                        audio_ms,
                        hotwords,
                        ctx,
                        target,
                        soft_voice_boost,
                        macros_enabled,
                        voice_macros,
                        spoken_scratch_that,
                        spoken_send_it,
                        scratchpad_catch,
                        scratchpad_md_path,
                    } => {
                        let target_app = ctx.process_name.clone();
                        let profile_missing = required_mode.personalized() &&
                            !denoiser.as_ref().is_some_and(|d| d.mode() == required_mode && d.is_enrolled());
                        let Some(eng) = engine.as_ref().filter(|_| !profile_missing) else {
                            let _ = tx.send(AppEvent::TranscriptionComplete {
                                transcript: String::new(),
                                raw_transcript: String::new(),
                                audio_ms,
                                infer_ms: 0,
                                target_app,
                                inserted: false,
                                caught_note: false,
                                incognito: ctx.is_incognito,
                                isolation_badge: None,
                                method: "none",
                                error: Some(if profile_missing { "Voice profile unavailable. Nothing pasted." } else { "Model not loaded" }.into()),
                                target,
                                used_opts: ctx.effective_cleanup,
                            });
                            wake_ui(wake_hwnd);
                            continue;
                        };
                        let started = released_at;
                        if active_stream_seq != seq {
                            active_stream_seq = seq;
                            stream_resampler =
                                Some(StreamingResampler::new(source_rate, TARGET_SAMPLE_RATE));
                            raw_accum_16k.clear();
                            if let Some(d) = denoiser.as_mut() {
                                d.begin_stream();
                            }
                        }
                        let tail_16k = if !tail_raw.is_empty() {
                            let resampler = stream_resampler.get_or_insert_with(|| {
                                StreamingResampler::new(source_rate, TARGET_SAMPLE_RATE)
                            });
                            resampler.process(&tail_raw)
                        } else {
                            Vec::new()
                        };

                        let mut rejection = None;
                        let (isolation_badge, mut raw_transcript) =
                            if let Some(d) = denoiser.as_mut() {
                                let badge = match d.mode() {
                                    VoiceIsolationMode::DpdfNet2 => Some("Clean"),
                                    VoiceIsolationMode::VoxLock => Some("Office"),
                                    VoiceIsolationMode::PrivateWhisper => Some("Whisper"),
                                    VoiceIsolationMode::Off => None,
                                };
                                let (iso, has_speech) = d.finish_stream(&tail_16k, soft_voice_boost);
                                if !has_speech {
                                    if d.is_enrolled() {
                                        rejection = Some(if d.mode() == VoiceIsolationMode::PrivateWhisper {
                                            d.whisper_rejection.unwrap_or("No clear whisper detected.")
                                        } else if d.last_score.is_some() {
                                            "Voice mismatch. Nothing pasted."
                                        } else {
                                            "Too little clear speech. Try again."
                                        }.to_string());
                                    }
                                    (badge, String::new())
                                } else {
                                    (badge, eng.transcribe_with_min_rms(&iso, &hotwords, 0.0005))
                                }
                            } else {
                                raw_accum_16k.extend_from_slice(&tail_16k);
                                let full = std::mem::take(&mut raw_accum_16k);
                                (None, eng.transcribe(&full, &hotwords))
                            };
                        stream_resampler = None;
                        raw_accum_16k.clear();
                        if spoken_scratch_that && !raw_transcript.is_empty() {
                            raw_transcript = apply_scratch_that(&raw_transcript);
                        }

                        let mut cleanup_error: Option<String> = None;
                        let mut used_opts = ctx.effective_cleanup;
                        let mut final_transcript = if raw_transcript.is_empty() {
                            String::new()
                        } else {
                            let macro_hit = if macros_enabled {
                                try_expand_macro(
                                    &raw_transcript,
                                    &voice_macros,
                                    &target_app,
                                    ctx.workspace_dir.as_deref(),
                                )
                            } else {
                                MacroMatch::None
                            };

                            match macro_hit {
                                MacroMatch::StaticExpanded(expanded) => expanded,
                                MacroMatch::ClipboardAsList(clip_text) => {
                                    used_opts.structure = CleanupStructure::Lists;
                                    if configured_cleanup != CleanupModel::Off {
                                        if let Err(err) = ensure_cleanup_running(
                                            &mut cleanup,
                                            &mut last_cleanup_use,
                                            configured_cleanup,
                                            configured_threads,
                                        ) {
                                            cleanup_error = Some(err);
                                        }
                                    }
                                    if let Some(cl) = cleanup.as_ref() {
                                        last_cleanup_use = Instant::now();
                                        match cl.clean(&clip_text, used_opts) {
                                            Ok(cleaned) => cleaned,
                                            Err(err) => {
                                                cleanup_error = Some(err);
                                                clip_text
                                            }
                                        }
                                    } else {
                                        clip_text
                                    }
                                }
                                MacroMatch::None => {
                                    if configured_cleanup != CleanupModel::Off {
                                        if let Err(err) = ensure_cleanup_running(
                                            &mut cleanup,
                                            &mut last_cleanup_use,
                                            configured_cleanup,
                                            configured_threads,
                                        ) {
                                            cleanup_error = Some(err);
                                        }
                                    }
                                    if let Some(cl) = cleanup.as_ref() {
                                        last_cleanup_use = Instant::now();
                                        match cl.clean(&raw_transcript, used_opts) {
                                            Ok(cleaned) => cleaned,
                                            Err(err) => {
                                                cleanup_error = Some(err);
                                                raw_transcript.clone()
                                            }
                                        }
                                    } else {
                                        raw_transcript.clone()
                                    }
                                }
                            }
                        };

                        if spoken_scratch_that && !final_transcript.is_empty() {
                            final_transcript = apply_scratch_that(&final_transcript);
                        }

                        let mut should_press_enter = false;
                        if spoken_send_it && !final_transcript.is_empty() {
                            let (stripped, send_now) =
                                detect_spoken_send_it(&final_transcript, ctx.can_spoken_submit);
                            final_transcript = stripped;
                            should_press_enter = send_now;
                        }

                        if !final_transcript.is_empty() {
                            final_transcript = format_for_target_field(&final_transcript, &ctx);
                        }

                        // Decide between Zero-Focus Scratchpad Catch vs Direct Paste
                        let mut caught_note = false;
                        let outcome = if final_transcript.is_empty() {
                            insert::InsertionOutcome {
                                inserted: false,
                                method: "none",
                                error: rejection.or(cleanup_error)
                                    .or_else(|| Some("No speech detected".into())),
                            }
                        } else if scratchpad_catch && !ctx.has_editable_focus {
                            let _ = copy_to_clipboard(&final_transcript);
                            if !ctx.is_incognito
                                && let Some(md_path) = scratchpad_md_path.as_deref()
                            {
                                let _ = append_markdown_note(md_path, &final_transcript);
                            }
                            caught_note = true;
                            insert::InsertionOutcome {
                                inserted: false,
                                method: "scratchpad",
                                error: None,
                            }
                        } else {
                            let out = insert_text(target.as_ref(), &final_transcript);
                            if out.inserted && should_press_enter {
                                let _ = send_enter_key();
                                out
                            } else if !out.inserted && scratchpad_catch {
                                // Target couldn't accept paste — gracefully catch in Scratchpad!
                                if !ctx.is_incognito
                                    && let Some(md_path) = scratchpad_md_path.as_deref()
                                {
                                    let _ = append_markdown_note(md_path, &final_transcript);
                                }
                                caught_note = true;
                                insert::InsertionOutcome {
                                    inserted: false,
                                    method: "scratchpad",
                                    error: None,
                                }
                            } else {
                                out
                            }
                        };

                        let infer_ms = started.elapsed().as_millis() as u64;
                        let _ = tx.send(AppEvent::TranscriptionComplete {
                            transcript: final_transcript,
                            raw_transcript,
                            audio_ms,
                            infer_ms,
                            target_app,
                            inserted: outcome.inserted,
                            caught_note,
                            incognito: ctx.is_incognito,
                            isolation_badge,
                            method: outcome.method,
                            error: outcome.error,
                            target,
                            used_opts,
                        });
                        wake_ui(wake_hwnd);
                    }
                    WorkerCmd::UndoLast { target, char_count } => {
                        let ok = undo_last_paste(&target, char_count);
                        let _ = tx.send(AppEvent::UndoComplete { ok });
                        wake_ui(wake_hwnd);
                    }
                    WorkerCmd::RerollLast { last, kind } => {
                        let started = Instant::now();
                        let mut new_opts = last.used_opts;
                        let (label, result) = match kind {
                            RerollKind::Raw => ("Raw", Ok(last.raw_transcript.clone())),
                            RerollKind::Tone(styling) => {
                                new_opts.styling = styling;
                                new_opts.structure = CleanupStructure::Prose;
                                let lbl = match styling {
                                    CleanupStyling::Casual => "Casual",
                                    CleanupStyling::Formal => "Formal",
                                    _ => "Styled",
                                };
                                let r = if configured_cleanup != CleanupModel::Off {
                                    match ensure_cleanup_running(
                                        &mut cleanup,
                                        &mut last_cleanup_use,
                                        configured_cleanup,
                                        configured_threads,
                                    ) {
                                        Ok(()) => {
                                            last_cleanup_use = Instant::now();
                                            cleanup
                                                .as_ref()
                                                .map(|cl| cl.clean(&last.raw_transcript, new_opts))
                                                .unwrap_or_else(|| Ok(last.raw_transcript.clone()))
                                        }
                                        Err(err) => Err(err),
                                    }
                                } else {
                                    Ok(last.raw_transcript.clone())
                                };
                                (lbl, r)
                            }
                            RerollKind::List => {
                                new_opts.structure = CleanupStructure::Lists;
                                let r = if configured_cleanup != CleanupModel::Off {
                                    match ensure_cleanup_running(
                                        &mut cleanup,
                                        &mut last_cleanup_use,
                                        configured_cleanup,
                                        configured_threads,
                                    ) {
                                        Ok(()) => {
                                            last_cleanup_use = Instant::now();
                                            cleanup
                                                .as_ref()
                                                .map(|cl| cl.clean(&last.raw_transcript, new_opts))
                                                .unwrap_or_else(|| Ok(last.raw_transcript.clone()))
                                        }
                                        Err(err) => Err(err),
                                    }
                                } else {
                                    Ok(last.raw_transcript.clone())
                                };
                                ("List", r)
                            }
                        };

                        match result {
                            Ok(new_text) if !new_text.is_empty() => {
                                let out = replace_last_paste(
                                    &last.target,
                                    last.current_text.chars().count(),
                                    &new_text,
                                );
                                let _ = tx.send(AppEvent::RerollComplete {
                                    ok: out.inserted,
                                    new_text,
                                    new_opts,
                                    infer_ms: started.elapsed().as_millis() as u64,
                                    label,
                                    error: out.error,
                                });
                            }
                            Ok(_) => {
                                let _ = tx.send(AppEvent::RerollComplete {
                                    ok: false,
                                    new_text: String::new(),
                                    new_opts,
                                    infer_ms: started.elapsed().as_millis() as u64,
                                    label,
                                    error: Some("Re-roll produced empty output".into()),
                                });
                            }
                            Err(err) => {
                                let _ = tx.send(AppEvent::RerollComplete {
                                    ok: false,
                                    new_text: String::new(),
                                    new_opts,
                                    infer_ms: started.elapsed().as_millis() as u64,
                                    label,
                                    error: Some(err),
                                });
                            }
                        }
                        wake_ui(wake_hwnd);
                    }
                    WorkerCmd::Shutdown => {
                        drop(cleanup);
                        break;
                    }
                }
            }
        })
        .ok();
}

fn append_markdown_note(path_str: &str, text: &str) -> std::io::Result<()> {
    let st = unsafe { GetLocalTime() };
    let stamp = format!(
        "{:04}-{:02}-{:02} {:02}:{:02}",
        st.wYear, st.wMonth, st.wDay, st.wHour, st.wMinute
    );
    let path = PathBuf::from(path_str);
    if let Some(parent) = path.parent()
        && !parent.as_os_str().is_empty()
    {
        let _ = std::fs::create_dir_all(parent);
    }
    let mut file = OpenOptions::new().create(true).append(true).open(path)?;
    writeln!(file, "- [{stamp}] {text}")
}

impl AppController {
    fn format_ready_status(&self, variant: ModelVariant, cleanup_model: CleanupModel) -> String {
        if self.settings.voice_isolation == VoiceIsolationMode::PrivateWhisper {
            return format!("Private Whisper | PALF English | {}", self.settings.shortcut_label());
        }
        if cleanup_model == CleanupModel::Off {
            format!(
                "FlowLocal — {} · Raw ({})",
                variant.label(),
                self.settings.shortcut_label()
            )
        } else if !self.cleanup_warm && self.settings.cleanup_idle_unload_secs > 0 {
            format!(
                "FlowLocal — {} + {} (sleeping · 0 MB) ({})",
                variant.label(),
                cleanup_model.short_label(),
                self.settings.shortcut_label()
            )
        } else {
            format!(
                "FlowLocal — {} + {} ({})",
                variant.label(),
                cleanup_model.short_label(),
                self.settings.shortcut_label()
            )
        }
    }

    fn drain_events(&mut self) {
        let mut pending = Vec::new();
        while let Ok(evt) = self.event_rx.try_recv() {
            pending.push(evt);
        }
        for evt in pending {
            self.handle_event(evt);
        }
    }

    fn handle_event(&mut self, evt: AppEvent) {
        match evt {
            AppEvent::Hotkey(hk) => self.handle_hotkey(hk),
            AppEvent::Overlay(act) => self.handle_overlay_action(act),
            AppEvent::ModelStatus(msg) => {
                self.model_ready = false;
                self.status_line = format!("FlowLocal — {msg}");
                self.tray.set_tooltip(&self.status_line);
                self.state_machine
                    .set_state(DictationState::Initializing(msg));
                self.render_overlay();
                self.refresh_settings_window();
            }
            AppEvent::ModelReady(variant, cleanup_model, warm, loaded_mode) => {
                if loaded_mode != self.settings.voice_isolation {
                    return;
                }
                self.profile_ready = loaded_mode.personalized();
                self.model_ready = true;
                self.cleanup_warm = warm;
                self.status_line = self.format_ready_status(variant, cleanup_model);
                self.tray.set_tooltip(&self.status_line);
                self.state_machine.set_state(DictationState::Idle);
                self.render_overlay();
                self.refresh_settings_window();
            }
            AppEvent::CleanupWarmState(warm) => {
                self.cleanup_warm = warm;
                if self.model_ready {
                    self.status_line = self.format_ready_status(
                        self.settings.model_variant,
                        self.settings.cleanup_model,
                    );
                    self.tray.set_tooltip(&self.status_line);
                }
                self.refresh_settings_window();
            }
            AppEvent::ModelError(err) => {
                self.model_ready = false;
                self.status_line = format!("FlowLocal — Error: {err}");
                self.tray.set_tooltip(&self.status_line);
                self.state_machine.set_state(DictationState::Error(err));
                self.render_overlay();
                self.refresh_settings_window();
            }
            AppEvent::PreviewCaption { seq, text } => {
                self.preview_in_flight = false;
                if self.recording_seq.load(Ordering::Relaxed) == seq
                    && matches!(self.state_machine.state(), DictationState::Recording(_))
                {
                    self.live_caption = text;
                    self.render_overlay();
                }
            }
            AppEvent::VoiceEnrolled(enrollment_mode, res) => {
                self.enrolling_voice = false;
                self.ducker.restore();
                match res {
                    Ok(_) if (self.settings.voice_isolation == VoiceIsolationMode::PrivateWhisper)
                            != (enrollment_mode == VoiceIsolationMode::PrivateWhisper) => {
                        // A mode change while recording should not be undone on completion.
                        self.state_machine.set_state(DictationState::Idle);
                    }
                    Ok(secs) => {
                        // Keep the two enrollment files independent.
                        let mut updated = self.settings.clone();
                        updated.voice_isolation = enrollment_mode;
                        self.settings = updated.normalized();
                        let _ = save_settings(&settings_path(), &self.settings);
                        self.model_ready = false;
                        let _ = self.worker_tx.send(WorkerCmd::LoadEngines {
                            variant: self.settings.model_variant,
                            cleanup_model: self.settings.cleanup_model,
                            voice_isolation: self.settings.voice_isolation,
                            threads: self.settings.threads,
                            idle_unload_secs: self.settings.cleanup_idle_unload_secs,
                            force_reload_denoiser: true,
                        });
                        self.state_machine.set_state(DictationState::Done(format!(
                            "Voice saved ({secs:.1}s)"
                        )));
                        self.reset_to_idle_at = Some(Instant::now() + Duration::from_secs(3));
                    }
                    Err(err) => {
                        self.state_machine.set_state(DictationState::Error(err));
                        self.reset_to_idle_at = Some(Instant::now() + Duration::from_secs(3));
                    }
                }
                self.render_overlay();
                self.refresh_settings_window();
            }
            AppEvent::TranscriptionComplete {
                transcript,
                raw_transcript,
                audio_ms,
                infer_ms,
                target_app,
                inserted,
                caught_note,
                incognito,
                isolation_badge,
                method,
                error,
                target,
                used_opts,
            } => {
                let mut history_id = None;
                if !incognito
                    && let Some(hist) = &self.history
                {
                    history_id = hist
                        .record(
                            &transcript,
                            &raw_transcript,
                            audio_ms,
                            infer_ms,
                            &target_app,
                            method,
                            error.as_deref(),
                        )
                        .ok();
                    if caught_note && !transcript.is_empty() {
                        let _ = hist.add_note(&transcript, &target_app);
                    }
                }

                self.last_insertion = None;
                self.caught_note_pill = false;

                if caught_note {
                    self.caught_note_pill = true;
                    let msg = if incognito {
                        "Incognito · Copied".to_string()
                    } else {
                        "Caught to Scratchpad".to_string()
                    };
                    self.state_machine.set_state(DictationState::Done(msg));
                    self.reset_to_idle_at = Some(Instant::now() + Duration::from_secs(5));
                } else if inserted {
                    if let Some(tgt) = target
                        && !raw_transcript.is_empty()
                    {
                        self.last_insertion = Some(LastInsertion {
                            target: tgt,
                            raw_transcript,
                            current_text: transcript.clone(),
                            used_opts,
                            history_id,
                        });
                    }
                    // Start zero-effort backspace self-learning watcher (non-incognito)
                    if !incognito && self.settings.self_learning_enabled {
                        let tx_learn = self.event_tx.clone();
                        let wake_hwnd = self.host_hwnd.0 as isize;
                        spawn_backspace_watcher(transcript, move |corrections| {
                            let _ = tx_learn.send(AppEvent::LearnedWords(corrections));
                            wake_ui(wake_hwnd);
                        });
                    }

                    let msg = if incognito {
                        format!("Priv · {infer_ms} ms")
                    } else if let Some(badge) = isolation_badge {
                        format!("{badge} · {infer_ms} ms")
                    } else {
                        format!("{infer_ms} ms")
                    };
                    self.state_machine.set_state(DictationState::Done(msg));
                    self.reset_to_idle_at = Some(Instant::now() + Duration::from_secs(6));
                } else if let Some(err) = error {
                    self.state_machine.set_state(DictationState::Error(err));
                    self.reset_to_idle_at = Some(Instant::now() + Duration::from_millis(3200));
                } else {
                    self.state_machine.set_state(DictationState::Idle);
                }
                self.render_overlay();
                self.refresh_settings_window();
            }
            AppEvent::UndoComplete { ok } => {
                self.last_insertion = None;
                let msg = if ok {
                    "Undid last paste".into()
                } else {
                    "Could not undo".into()
                };
                self.state_machine.set_state(DictationState::Done(msg));
                self.reset_to_idle_at = Some(Instant::now() + Duration::from_millis(1600));
                self.render_overlay();
            }
            AppEvent::RerollComplete {
                ok,
                new_text,
                new_opts,
                infer_ms,
                label,
                error,
            } => {
                if ok {
                    if let Some(last) = self.last_insertion.as_mut() {
                        last.current_text = new_text.clone();
                        last.used_opts = new_opts;
                        if let Some(hid) = last.history_id
                            && let Some(hist) = &self.history
                        {
                            let _ = hist.update_transcript(hid, &new_text);
                        }
                    }
                    self.state_machine
                        .set_state(DictationState::Done(format!("{label} · {infer_ms} ms")));
                    self.reset_to_idle_at = Some(Instant::now() + Duration::from_secs(6));
                } else {
                    self.last_insertion = None;
                    self.state_machine.set_state(DictationState::Error(
                        error.unwrap_or_else(|| "Re-roll failed".into()),
                    ));
                    self.reset_to_idle_at = Some(Instant::now() + Duration::from_millis(2800));
                }
                self.render_overlay();
                self.refresh_settings_window();
            }
            AppEvent::LearnedWords(corrections) => {
                if let Some(hist) = &self.history {
                    for c in &corrections {
                        let _ = hist.upsert_learned_word(&c.to_word, &c.from_word);
                    }
                }
                if let Some(first) = corrections.first()
                    && matches!(self.state_machine.state(), DictationState::Idle)
                {
                    self.last_insertion = None;
                    self.caught_note_pill = false;
                    self.state_machine
                        .set_state(DictationState::Done(format!("Learned: {}", first.to_word)));
                    self.reset_to_idle_at = Some(Instant::now() + Duration::from_millis(2400));
                    self.render_overlay();
                }
                self.refresh_settings_window();
            }
            AppEvent::UpdateChecked(outcome) => {
                self.update_checking = false;
                match outcome {
                    UpdateCheckOutcome::UpToDate { latest: Some(v) } => {
                        self.update_status =
                            format!("You're up to date (installed v{CURRENT_VERSION}, latest v{v}).");
                        self.update_url = RELEASES_PAGE_URL.to_string();
                    }
                    UpdateCheckOutcome::UpToDate { latest: None } => {
                        self.update_status = format!(
                            "You're on v{CURRENT_VERSION}. No newer GitHub release found yet."
                        );
                        self.update_url = RELEASES_PAGE_URL.to_string();
                    }
                    UpdateCheckOutcome::UpdateAvailable { version, url } => {
                        self.update_status = format!(
                            "Update available: v{version} (you have v{CURRENT_VERSION}). Click Open release to download."
                        );
                        self.update_url = url;
                    }
                    UpdateCheckOutcome::Error(err) => {
                        self.update_status = format!("Update check failed: {err}");
                        self.update_url = RELEASES_PAGE_URL.to_string();
                    }
                }
                self.refresh_settings_window();
            }
            AppEvent::SettingsEvent(se) => match se {
                SettingsUiEvent::Save(updated) => self.apply_settings(updated),
                SettingsUiEvent::CopyHistory(text) => {
                    let _ = copy_to_clipboard(&text);
                }
                SettingsUiEvent::DeleteHistory(id) => {
                    if let Some(hist) = &self.history {
                        let _ = hist.delete(id);
                    }
                    self.refresh_settings_window();
                }
                SettingsUiEvent::ClearHistory => {
                    if let Some(hist) = &self.history {
                        let _ = hist.clear();
                    }
                    self.refresh_settings_window();
                }
                SettingsUiEvent::DeleteNote(id) => {
                    if let Some(hist) = &self.history {
                        let _ = hist.delete_note(id);
                    }
                    self.refresh_settings_window();
                }
                SettingsUiEvent::ClearNotes => {
                    if let Some(hist) = &self.history {
                        let _ = hist.clear_notes();
                    }
                    self.refresh_settings_window();
                }
                SettingsUiEvent::ClearLearnedWords => {
                    if let Some(hist) = &self.history {
                        let _ = hist.clear_learned_words();
                    }
                    self.refresh_settings_window();
                }
                SettingsUiEvent::EnrollVoice => self.start_voice_enrollment(),
                SettingsUiEvent::ClearVoiceProfile => self.clear_voice_profile(),
                SettingsUiEvent::CheckForUpdates => self.start_update_check(),
            },
        }
    }

    fn start_voice_enrollment(&mut self) {
        if self.enrolling_voice || self.recorder.is_some() {
            return;
        }
        let private = self.settings.voice_isolation == VoiceIsolationMode::PrivateWhisper;
        let enrollment_mode = if private { VoiceIsolationMode::PrivateWhisper } else { VoiceIsolationMode::VoxLock };
        self.enrolling_voice = true;
        self.reset_to_idle_at = None;
        if self.settings.audio_ducking_enabled {
            self.ducker.duck(self.settings.audio_duck_percent);
        }
        self.state_machine
            .set_state(DictationState::Initializing(if private { "Whisper for 6s without voicing" } else { "Speak softly for 6s in a quiet room" }.into()));
        self.render_overlay();

        let mic = self.settings.microphone.clone();
        let prefer_raw = self.settings.whisper_raw_mic;
        let out_path = enrollment_mode.profile_path();
        let tx = self.event_tx.clone();
        let wake_hwnd = self.host_hwnd.0 as isize;
        let task = thread::Builder::new()
            .name("flowlocal-voice-enroll".into())
            .spawn(move || {
                let res = (|| -> Result<f32, String> {
                    let rec = AudioRecorder::start_with_options(mic.as_deref(), prefer_raw, false)?;
                    let warm_deadline = Instant::now() + Duration::from_millis(700);
                    while !rec.is_warm() && Instant::now() < warm_deadline {
                        thread::sleep(Duration::from_millis(20));
                    }
                    let mut cursor = 0usize;
                    let _ = rec.drain_new_raw(&mut cursor);
                    thread::sleep(Duration::from_millis(6000));
                    let (raw_tail, source_rate, _) = rec.stop_streaming(cursor);
                    let samples = audio::resample_anti_aliased(
                        &raw_tail,
                        source_rate,
                        audio::TARGET_SAMPLE_RATE,
                    );
                    let duration_ms =
                        (samples.len() as u64 * 1000) / audio::TARGET_SAMPLE_RATE as u64;
                    let clean_samples = if private {
                        whisper_dsp::prepare_whisper_profile(&samples)?;
                        samples
                    } else {
                        if !speaker::usable_enrollment(&samples) {
                            return Err("Try again in a quiet room. Speak softly for six seconds.".into());
                        }
                        crate::denoiser::prepare_enrollment_samples(&samples)
                    };
                    let temp = out_path.with_extension("new.wav");
                    let result = audio::write_wav_mono_16k(&temp, &clean_samples)
                        .and_then(|_| std::fs::rename(&temp, &out_path).map_err(|e| e.to_string()));
                    if result.is_err() { let _ = std::fs::remove_file(&temp); }
                    result?;
                    Ok(duration_ms as f32 / 1000.0)
                })();
                let _ = tx.send(AppEvent::VoiceEnrolled(enrollment_mode, res));
                wake_ui(wake_hwnd);
            });
        if let Err(err) = task {
            self.handle_event(AppEvent::VoiceEnrolled(enrollment_mode, Err(err.to_string())));
        }
    }

    fn clear_voice_profile(&mut self) {
        if self.recorder.is_some() || self.enrolling_voice { return; }
        let path = self.settings.voice_isolation.profile_path();
        if let Err(e) = std::fs::remove_file(path)
            && e.kind() != std::io::ErrorKind::NotFound {
            self.state_machine.set_state(DictationState::Error("Could not remove profile".into()));
            self.render_overlay();
            return;
        }
        if self.settings.voice_isolation.personalized() {
            self.model_ready = false;
            let _ = self.worker_tx.send(WorkerCmd::LoadEngines {
                variant: self.settings.model_variant,
                cleanup_model: self.settings.cleanup_model,
                voice_isolation: self.settings.voice_isolation,
                threads: self.settings.threads,
                idle_unload_secs: self.settings.cleanup_idle_unload_secs,
                force_reload_denoiser: true,
            });
        }
        self.refresh_settings_window();
    }

    fn start_update_check(&mut self) {
        if self.update_checking {
            return;
        }
        self.update_checking = true;
        self.update_status = "Checking GitHub Releases for updates…".into();
        self.refresh_settings_window();

        let tx = self.event_tx.clone();
        let wake_hwnd = self.host_hwnd.0 as isize;
        thread::Builder::new()
            .name("flowlocal-update-check".into())
            .spawn(move || {
                let outcome = check_for_updates();
                let _ = tx.send(AppEvent::UpdateChecked(outcome));
                wake_ui(wake_hwnd);
            })
            .ok();
    }

    fn handle_overlay_action(&mut self, act: OverlayAction) {
        match act {
            OverlayAction::Moved(x, y) => {
                if x == i32::MIN && y == i32::MIN {
                    self.overlay.repaint_hover();
                } else {
                    self.overlay.update_anchor(x, y);
                    self.settings.overlay_left = Some(x);
                    self.settings.overlay_top = Some(y);
                    let _ = save_settings(&settings_path(), &self.settings);
                }
            }
            OverlayAction::StartRecording => {
                if self.model_ready
                    && matches!(
                        self.state_machine.state(),
                        DictationState::Idle | DictationState::Done(_) | DictationState::Error(_)
                    )
                {
                    self.state_machine
                        .set_state(DictationState::Recording(RecordingMode::HandsFree));
                    self.start_recording_now();
                }
            }
            OverlayAction::StopRecording => {
                if matches!(self.state_machine.state(), DictationState::Recording(_)) {
                    self.state_machine.set_state(DictationState::Transcribing);
                    self.stop_and_transcribe();
                }
            }
            OverlayAction::CancelRecording => {
                if self.state_machine.on_cancel() == ShortcutAction::Cancel {
                    self.cancel_recording();
                }
            }
            OverlayAction::UndoLastPaste => {
                if let Some(last) = self.last_insertion.take() {
                    self.reset_to_idle_at = None;
                    self.state_machine.set_state(DictationState::Transcribing);
                    let _ = self.worker_tx.send(WorkerCmd::UndoLast {
                        target: last.target,
                        char_count: last.current_text.chars().count(),
                    });
                    self.render_overlay();
                }
            }
            OverlayAction::RerollRaw => self.trigger_reroll(RerollKind::Raw),
            OverlayAction::RerollTone => {
                let next_tone = match self.last_insertion.as_ref().map(|l| l.used_opts.styling) {
                    Some(CleanupStyling::Casual) => CleanupStyling::Formal,
                    _ => CleanupStyling::Casual,
                };
                self.trigger_reroll(RerollKind::Tone(next_tone));
            }
            OverlayAction::RerollList => self.trigger_reroll(RerollKind::List),
            OverlayAction::OpenApp => unsafe {
                let _ = PostMessageW(self.host_hwnd, WM_SHOW_MAIN, WPARAM(0), LPARAM(0));
            },
            OverlayAction::OpenNotes => {
                self.open_settings_window();
                if let Some(win) = self.settings_window.as_mut() {
                    win.navigate_to_notes();
                }
            }
            OverlayAction::ExitApp => unsafe {
                PostQuitMessage(0);
            },
            OverlayAction::ShowMenu => unsafe {
                let _ = PostMessageW(self.host_hwnd, WM_SHOW_MENU, WPARAM(0), LPARAM(0));
            },
        }
    }

    fn trigger_reroll(&mut self, kind: RerollKind) {
        let Some(last) = self.last_insertion.clone() else {
            return;
        };
        self.reset_to_idle_at = None;
        self.state_machine.set_state(DictationState::Transcribing);
        let _ = self.worker_tx.send(WorkerCmd::RerollLast { last, kind });
        self.render_overlay();
    }

    fn handle_hotkey(&mut self, hk: HotkeyEvent) {
        if !self.model_ready || self.enrolling_voice {
            return;
        }
        let now = Instant::now();
        let hf = self.settings.hands_free_enabled;
        let dt = self.settings.double_tap_interval_ms;

        let action = match hk {
            HotkeyEvent::Pressed => self.state_machine.on_chord_pressed(now, hf, dt),
            HotkeyEvent::Released => self.state_machine.on_chord_released(now, hf, dt),
            HotkeyEvent::Cancelled => self.state_machine.on_cancel(),
        };

        match action {
            ShortcutAction::None => {}
            ShortcutAction::StartHold | ShortcutAction::StartHandsFree => self.start_recording_now(),
            ShortcutAction::StopAndTranscribe => self.stop_and_transcribe(),
            ShortcutAction::Cancel => self.cancel_recording(),
        }
    }

    fn build_merged_hotwords(&self, ctx: &ContextSnapshot) -> Vec<String> {
        let mut merged = self.settings.hotwords.clone();
        if let Some(hist) = &self.history
            && let Ok(learned) = hist.learned_words(30)
        {
            for lw in learned {
                merged.push(lw.term);
            }
        }
        merged.extend(ctx.dynamic_hotwords.iter().cloned());
        merged
    }

    fn start_recording_now(&mut self) {
        self.reset_to_idle_at = None;
        self.last_insertion = None;
        self.caught_note_pill = false;
        self.live_caption.clear();
        self.preview_in_flight = false;
        self.last_preview_at = None;
        self.stream_raw_cursor = 0;
        let seq = self.recording_seq.fetch_add(1, Ordering::Relaxed) + 1;
        self.is_recording.store(true, Ordering::Relaxed);

        // Pin the destination at key-down, then buffer audio before UI Automation,
        // workspace scans, clipboard access or learned-word queries can block.
        let target = ActiveTarget::capture();
        let rec = match AudioRecorder::start_with_options(
            self.settings.microphone.as_deref(),
            self.settings.whisper_raw_mic,
            self.settings.soft_voice_boost,
        ) {
            Ok(rec) => rec,
            Err(err) => {
                self.is_recording.store(false, Ordering::Relaxed);
                self.recording_started_at = None;
                self.state_machine.set_state(DictationState::Error(err));
                self.reset_to_idle_at = Some(Instant::now() + Duration::from_millis(2500));
                self.render_overlay();
                return;
            }
        };
        let started = Instant::now();
        self.recording_started_at = Some(started);
        self.last_preview_at = Some(started);
        let _ = self.worker_tx.send(WorkerCmd::BeginStream {
            seq,
            source_rate: rec.source_rate(),
        });
        self.recorder = Some(rec);
        if self.settings.cleanup_model != CleanupModel::Off && !self.cleanup_warm {
            let _ = self.worker_tx.send(WorkerCmd::WarmupCleanup);
        }
        if self.settings.audio_ducking_enabled {
            self.ducker.duck(self.settings.audio_duck_percent);
        }
        let ctx = ContextSnapshot::capture(target.as_ref(), &self.settings);
        self.active_hotwords = self.build_merged_hotwords(&ctx);
        self.active_target = target;
        self.active_context = Some(ctx);
        self.render_overlay();
    }

    fn stop_and_transcribe(&mut self) {
        let released_at = Instant::now();
        self.is_recording.store(false, Ordering::Relaxed);
        self.ducker.restore();
        self.recording_started_at = None;
        // Keep the same `seq` so any queued live `StreamAudioChunk`s drain in FIFO order right before `Transcribe`.
        let seq = self.recording_seq.load(Ordering::Relaxed);
        let cursor = self.stream_raw_cursor;
        self.stream_raw_cursor = 0;
        self.live_caption.clear();
        self.preview_in_flight = false;

        let target = self.active_target.take();
        let ctx = self
            .active_context
            .take()
            .unwrap_or_else(|| ContextSnapshot::capture(target.as_ref(), &self.settings));
        let hotwords = std::mem::take(&mut self.active_hotwords);

        if let Some(rec) = self.recorder.take() {
            let (tail_raw, source_rate, audio_ms) = rec.stop_streaming(cursor);
            let _ = self.worker_tx.send(WorkerCmd::Transcribe {
                seq,
                required_mode: self.settings.voice_isolation,
                released_at,
                tail_raw,
                source_rate,
                audio_ms,
                hotwords,
                ctx,
                target,
                soft_voice_boost: self.settings.soft_voice_boost,
                macros_enabled: self.settings.macros_enabled && self.settings.voice_isolation != VoiceIsolationMode::PrivateWhisper,
                voice_macros: self.settings.voice_macros.clone(),
                spoken_scratch_that: self.settings.spoken_scratch_that_enabled,
                spoken_send_it: self.settings.spoken_send_it_enabled && self.settings.voice_isolation != VoiceIsolationMode::PrivateWhisper,
                scratchpad_catch: self.settings.scratchpad_catch_enabled,
                scratchpad_md_path: self.settings.scratchpad_markdown_path.clone(),
            });
        } else {
            self.state_machine.set_state(DictationState::Idle);
        }
        self.render_overlay();
    }

    fn cancel_recording(&mut self) {
        self.is_recording.store(false, Ordering::Relaxed);
        self.ducker.restore();
        self.recording_started_at = None;
        self.recording_seq.fetch_add(1, Ordering::Relaxed);
        self.stream_raw_cursor = 0;
        self.live_caption.clear();
        self.preview_in_flight = false;
        self.active_target = None;
        self.active_context = None;
        self.active_hotwords.clear();
        if let Some(rec) = self.recorder.take() {
            let _ = rec.stop();
        }
        self.render_overlay();
    }

    fn handle_menu_command(&mut self, cmd: u32) {
        match cmd {
            CMD_OPEN_SETTINGS => self.open_settings_window(),
            CMD_OPEN_NOTES => {
                self.open_settings_window();
                if let Some(win) = self.settings_window.as_mut() {
                    win.navigate_to_notes();
                }
            }
            CMD_COPY_LAST => {
                if let Some(hist) = &self.history
                    && let Ok(Some(last)) = hist.latest_transcript()
                {
                    let _ = copy_to_clipboard(&last);
                    self.last_insertion = None;
                    self.caught_note_pill = false;
                    self.state_machine
                        .set_state(DictationState::Done("Copied last".into()));
                    self.reset_to_idle_at = Some(Instant::now() + Duration::from_millis(1400));
                    self.render_overlay();
                }
            }
            CMD_CHECK_UPDATES => {
                self.open_settings_window();
                if let Some(win) = self.settings_window.as_mut() {
                    win.navigate_to_updates();
                }
                self.start_update_check();
            }
            CMD_TOGGLE_HANDS_FREE => {
                let mut updated = self.settings.clone();
                updated.hands_free_enabled = !updated.hands_free_enabled;
                self.apply_settings(updated);
            }
            CMD_TOGGLE_DUCKING => {
                let mut updated = self.settings.clone();
                updated.audio_ducking_enabled = !updated.audio_ducking_enabled;
                self.apply_settings(updated);
            }
            CMD_TOGGLE_AUTO_CONTEXT => {
                let mut updated = self.settings.clone();
                updated.auto_context_enabled = !updated.auto_context_enabled;
                self.apply_settings(updated);
            }
            CMD_ISOLATION_DPDFNET => {
                let mut updated = self.settings.clone();
                updated.voice_isolation = VoiceIsolationMode::DpdfNet2;
                self.apply_settings(updated);
            }
            CMD_ISOLATION_VOXLOCK => {
                let mut updated = self.settings.clone();
                updated.voice_isolation = VoiceIsolationMode::VoxLock;
                self.apply_settings(updated);
            }
            crate::ui::tray::CMD_PRIVATE_WHISPER => {
                let mut updated = self.settings.clone();
                updated.voice_isolation = VoiceIsolationMode::PrivateWhisper;
                self.apply_settings(updated);
                if !denoiser::has_voice_profile(&self.settings.voice_isolation.profile_path()) {
                    self.open_settings_window();
                    if let Some(win) = self.settings_window.as_mut() { win.navigate_to_microphone(); }
                }
            }
            CMD_ISOLATION_OFF => {
                let mut updated = self.settings.clone();
                updated.voice_isolation = VoiceIsolationMode::Off;
                self.apply_settings(updated);
            }
            CMD_MODEL_71MB => {
                let mut updated = self.settings.clone();
                updated.model_variant = ModelVariant::Int8_71Mb;
                self.apply_settings(updated);
            }
            CMD_MODEL_46MB => {
                let mut updated = self.settings.clone();
                updated.model_variant = ModelVariant::Int4_46Mb;
                self.apply_settings(updated);
            }
            CMD_MODEL_PARAKEET_V3 => {
                let mut updated = self.settings.clone();
                updated.model_variant = ModelVariant::ParakeetTdtV3;
                self.apply_settings(updated);
            }
            CMD_MODEL_WHISPER_MULTI => {
                let mut updated = self.settings.clone();
                updated.model_variant = ModelVariant::WhisperBaseMulti;
                self.apply_settings(updated);
            }
            CMD_CLEANUP_S1_MINI => {
                let mut updated = self.settings.clone();
                updated.cleanup_model = CleanupModel::S1Mini;
                self.apply_settings(updated);
            }
            CMD_CLEANUP_SOTTO => {
                let mut updated = self.settings.clone();
                updated.cleanup_model = CleanupModel::Sotto350m;
                self.apply_settings(updated);
            }
            CMD_CLEANUP_OFF => {
                let mut updated = self.settings.clone();
                updated.cleanup_model = CleanupModel::Off;
                self.apply_settings(updated);
            }
            CMD_QUIT => unsafe {
                PostQuitMessage(0);
            },
            _ => {}
        }
    }

    fn apply_settings(&mut self, updated: AppSettings) {
        let engines_changed = updated.model_variant != self.settings.model_variant
            || updated.cleanup_model != self.settings.cleanup_model
            || updated.voice_isolation != self.settings.voice_isolation
            || updated.threads != self.settings.threads
            || updated.cleanup_idle_unload_secs != self.settings.cleanup_idle_unload_secs;
        let retention_changed = updated.retention_days != self.settings.retention_days;
        self.settings = updated.normalized();
        let _ = save_settings(&settings_path(), &self.settings);
        self.hotkey
            .update_modifiers(&self.settings.shortcut_modifiers);

        if retention_changed
            && let Some(hist) = &self.history
        {
            let _ = hist.prune_expired(self.settings.retention_days);
        }

        if engines_changed {
            if self.recorder.is_some() { self.cancel_recording(); }
            self.model_ready = false;
            let _ = self.worker_tx.send(WorkerCmd::LoadEngines {
                variant: self.settings.model_variant,
                cleanup_model: self.settings.cleanup_model,
                voice_isolation: self.settings.voice_isolation,
                threads: self.settings.threads,
                idle_unload_secs: self.settings.cleanup_idle_unload_secs,
                force_reload_denoiser: false,
            });
        } else if self.model_ready {
            self.status_line =
                self.format_ready_status(self.settings.model_variant, self.settings.cleanup_model);
            self.tray.set_tooltip(&self.status_line);
        }
        self.render_overlay();
        self.refresh_settings_window();
    }

    fn collect_store_data(
        &self,
    ) -> (
        Vec<crate::history::HistoryEntry>,
        HistoryStats,
        Vec<ScratchpadNote>,
        Vec<LearnedWord>,
    ) {
        let entries = self
            .history
            .as_ref()
            .and_then(|h| h.recent(200).ok())
            .unwrap_or_default();
        let stats = self
            .history
            .as_ref()
            .and_then(|h| h.stats().ok())
            .unwrap_or_default();
        let notes = self
            .history
            .as_ref()
            .and_then(|h| h.recent_notes(100).ok())
            .unwrap_or_default();
        let learned = self
            .history
            .as_ref()
            .and_then(|h| h.learned_words(60).ok())
            .unwrap_or_default();
        (entries, stats, notes, learned)
    }

    fn open_settings_window(&mut self) {
        let (entries, stats, notes, learned) = self.collect_store_data();
        let tx = self.event_tx.clone();
        let wake_hwnd = self.host_hwnd.0 as isize;
        SettingsWindow::show_or_focus(
            &mut self.settings_window,
            &self.settings,
            &entries,
            stats,
            &notes,
            &learned,
            &self.status_line,
            self.cleanup_warm,
            &self.update_status,
            &self.update_url,
            Box::new(move |ev| {
                let _ = tx.send(AppEvent::SettingsEvent(ev));
                wake_ui(wake_hwnd);
            }),
        );
    }

    fn refresh_settings_window(&mut self) {
        if self.settings_window.is_none() {
            return;
        }
        let (entries, stats, notes, learned) = self.collect_store_data();
        if let Some(win) = self.settings_window.as_mut() {
            win.refresh(
                &self.settings,
                &entries,
                stats,
                &notes,
                &learned,
                &self.status_line,
                self.cleanup_warm,
                &self.update_status,
                &self.update_url,
            );
        }
    }

    fn on_timer_tick(&mut self) {
        self.tick = self.tick.wrapping_add(1);

        // Pause post-paste pill auto-dismiss while hovering over its action buttons
        if let Some(until) = self.reset_to_idle_at {
            let hover_pause = self.overlay.is_hovered()
                && matches!(self.state_machine.state(), DictationState::Done(_))
                && (self.last_insertion.is_some() || self.caught_note_pill);
            if hover_pause {
                self.reset_to_idle_at = Some(Instant::now() + Duration::from_secs(2));
            } else if Instant::now() >= until {
                self.reset_to_idle_at = None;
                self.last_insertion = None;
                self.caught_note_pill = false;
                if matches!(
                    self.state_machine.state(),
                    DictationState::Done(_) | DictationState::Error(_)
                ) {
                    self.state_machine.set_state(DictationState::Idle);
                    self.render_overlay();
                    return;
                }
            }
        }

        // Stream newly recorded raw audio chunks (~99 ms cadence) into the worker so
        // Feed incremental chunks to the worker while recording.
        if matches!(self.state_machine.state(), DictationState::Recording(_))
            && self.tick.is_multiple_of(3)
            && let Some(rec) = self.recorder.as_ref()
        {
            let raw_samples = rec.drain_new_raw(&mut self.stream_raw_cursor);
            if !raw_samples.is_empty() {
                let seq = self.recording_seq.load(Ordering::Relaxed);
                let _ = self.worker_tx.send(WorkerCmd::StreamAudioChunk {
                    seq,
                    raw_samples,
                    source_rate: rec.source_rate(),
                });
            }
        }

        // Trigger periodic live caption previews while speaking (Peel is ~150 ms on CPU)
        let preview_min_rms = if self.settings.soft_voice_boost {
            0.0005
        } else {
            0.002
        };
        if matches!(self.state_machine.state(), DictationState::Recording(_))
            && !self.settings.voice_isolation.personalized()
            && self.settings.live_captions_enabled
            && self.settings.model_variant.supports_live_captions()
            && !self.preview_in_flight
            && let Some(started) = self.recording_started_at
            && started.elapsed() >= Duration::from_millis(1200)
            && self
                .last_preview_at
                .is_none_or(|t| t.elapsed() >= Duration::from_millis(1350))
            && let Some(rec) = self.recorder.as_ref()
            && rec.peak_rms() >= preview_min_rms
        {
            self.preview_in_flight = true;
            self.last_preview_at = Some(Instant::now());
            let seq = self.recording_seq.load(Ordering::Relaxed);
            let _ = self.worker_tx.send(WorkerCmd::PreviewTranscribe {
                seq,
                hotwords: self.active_hotwords.clone(),
                soft_voice_boost: self.settings.soft_voice_boost,
            });
        }

        if matches!(
            self.state_machine.state(),
            DictationState::Recording(_) | DictationState::Transcribing
        ) {
            self.render_overlay();
        }
    }

    fn render_overlay(&mut self) {
        let audio_level = self.recorder.as_ref().map(|r| r.level()).unwrap_or(0.0);
        let elapsed_ms = self
            .recording_started_at
            .map(|t| t.elapsed().as_millis() as u64)
            .unwrap_or(0);
        let elapsed_secs = elapsed_ms / 1000;
        let silent_floor = if self.settings.voice_isolation == VoiceIsolationMode::PrivateWhisper {
            0.00015
        } else if self.settings.soft_voice_boost {
            0.0004
        } else {
            0.0018
        };
        let mic_warming = matches!(self.state_machine.state(), DictationState::Recording(_))
            && elapsed_ms < 900
            && self.recorder.as_ref().is_some_and(|r| !r.is_warm());
        let mic_silent = matches!(self.state_machine.state(), DictationState::Recording(_))
            && elapsed_ms >= 1500
            && self
                .recorder
                .as_ref()
                .is_some_and(|r| r.peak_rms() < silent_floor);
        let mic_clipping = matches!(self.state_machine.state(), DictationState::Recording(_))
            && self.recorder.as_ref().is_some_and(|r| r.is_clipping());
        let incognito = self
            .active_context
            .as_ref()
            .is_some_and(|c| c.is_incognito);
        let voice_locked = matches!(self.state_machine.state(), DictationState::Recording(_))
            && self.settings.voice_isolation.personalized()
            && self.model_ready && self.profile_ready;

        let reroll_tone_label = match self.last_insertion.as_ref().map(|l| l.used_opts.styling) {
            Some(CleanupStyling::Casual) => "Formal",
            _ => "Casual",
        };

        let snap = OverlaySnapshot {
            state: self.state_machine.state().clone(),
            audio_level,
            elapsed_secs,
            tick: self.tick,
            live_caption: self.live_caption.clone(),
            mic_warming,
            mic_silent,
            mic_clipping,
            incognito,
            voice_locked,
            private_whisper: self.settings.voice_isolation == VoiceIsolationMode::PrivateWhisper,
            can_reroll: self.last_insertion.is_some()
                && matches!(self.state_machine.state(), DictationState::Done(_)),
            reroll_tone_label,
            caught_note: self.caught_note_pill
                && matches!(self.state_machine.state(), DictationState::Done(_)),
        };
        self.overlay.render(&snap);
    }
}

fn install_crash_logger() {
    std::panic::set_hook(Box::new(|info| {
        let dir = app_data_dir();
        let _ = std::fs::create_dir_all(&dir);
        let path = dir.join("crash.log");
        let msg = format!("FlowLocal v{CURRENT_VERSION} panic: {info}\n");
        let _ = std::fs::write(path, msg);
    }));
}

fn wake_ui(hwnd_raw: isize) {
    unsafe {
        let _ = PostMessageW(HWND(hwnd_raw as *mut _), WM_WAKE, WPARAM(0), LPARAM(0));
    }
}

fn create_host_window() -> Result<HWND, String> {
    unsafe {
        let hinst: HINSTANCE = GetModuleHandleW(None)
            .map_err(|e| format!("GetModuleHandleW failed: {e}"))?
            .into();
        let class_name = to_wide(HOST_CLASS);
        let wc = WNDCLASSW {
            lpfnWndProc: Some(host_wnd_proc),
            hInstance: hinst,
            lpszClassName: pcwstr(&class_name),
            ..Default::default()
        };
        RegisterClassW(&wc);
        CreateWindowExW(
            Default::default(),
            pcwstr(&class_name),
            None,
            Default::default(),
            0,
            0,
            0,
            0,
            HWND_MESSAGE,
            None,
            hinst,
            None,
        )
        .map_err(|e| format!("CreateWindowExW host failed: {e}"))
    }
}

unsafe extern "system" fn host_wnd_proc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    match msg {
        WM_WAKE => {
            let mut busy = false;
            APP.with(|cell| {
                if let Some(ctrl) = cell.borrow().as_ref() {
                    if let Ok(mut c) = ctrl.try_borrow_mut() {
                        c.drain_events();
                    } else {
                        busy = true;
                    }
                }
            });
            if busy {
                unsafe {
                    let _ = PostMessageW(hwnd, WM_WAKE, WPARAM(0), LPARAM(0));
                }
            }
            LRESULT(0)
        }
        WM_SHOW_MAIN => {
            let mut busy = false;
            APP.with(|cell| {
                if let Some(ctrl) = cell.borrow().as_ref() {
                    if let Ok(mut c) = ctrl.try_borrow_mut() {
                        c.open_settings_window();
                    } else {
                        busy = true;
                    }
                }
            });
            if busy {
                unsafe {
                    let _ = PostMessageW(hwnd, WM_SHOW_MAIN, WPARAM(0), LPARAM(0));
                }
            }
            LRESULT(0)
        }
        WM_SHOW_MENU => {
            let snapshot = APP.with(|cell| {
                cell.borrow().as_ref().and_then(|ctrl| {
                    ctrl.try_borrow()
                        .ok()
                        .map(|c| (c.host_hwnd, c.settings.clone(), c.status_line.clone()))
                })
            });
            if let Some((host, settings, status_line)) = snapshot
                && let Some(cmd) = TrayIcon::show_menu_for(host, &settings, &status_line)
            {
                APP.with(|cell| {
                    if let Some(ctrl) = cell.borrow().as_ref()
                        && let Ok(mut c) = ctrl.try_borrow_mut()
                    {
                        c.handle_menu_command(cmd);
                    }
                });
            }
            LRESULT(0)
        }
        WM_TIMER => {
            if wparam.0 == TIMER_UI_TICK {
                APP.with(|cell| {
                    if let Some(ctrl) = cell.borrow().as_ref()
                        && let Ok(mut c) = ctrl.try_borrow_mut()
                    {
                        c.on_timer_tick();
                    }
                });
            }
            LRESULT(0)
        }
        WM_TRAY_ICON => {
            let mouse_msg = (lparam.0 & 0xFFFF) as u32;
            unsafe {
                if mouse_msg == WM_RBUTTONUP {
                    let _ = PostMessageW(hwnd, WM_SHOW_MENU, WPARAM(0), LPARAM(0));
                } else if mouse_msg == WM_LBUTTONDBLCLK {
                    let _ = PostMessageW(hwnd, WM_SHOW_MAIN, WPARAM(0), LPARAM(0));
                }
            }
            LRESULT(0)
        }
        _ => unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) },
    }
}
