#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod audio;
mod cleanup;
mod history;
mod hotkey;
mod insert;
mod model;
mod settings;
mod state;
mod target;
mod ui;
mod update;

use crate::audio::AudioRecorder;
use crate::cleanup::{CleanupEngine, CleanupOptions};
use crate::history::{HistoryStats, HistoryStore};
use crate::hotkey::{GlobalHotkey, HotkeyEvent};
use crate::insert::{copy_to_clipboard, insert_text};
use crate::model::PeelEngine;
use crate::settings::{
    AppSettings, CleanupContext, CleanupModel, CleanupStructure, CleanupStyling, ModelVariant,
    app_data_dir, cleanup_models_dir, llama_runtime_dir, load_settings, models_dir, save_settings,
    settings_path,
};
use crate::state::{DictationState, RecordingMode, RecordingStateMachine, ShortcutAction};
use crate::target::ActiveTarget;
use crate::ui::overlay::{OverlayAction, OverlaySnapshot, OverlayWindow};
use crate::ui::settings_window::{SettingsUiEvent, SettingsWindow};
use crate::ui::tray::{
    CMD_CHECK_UPDATES, CMD_CLEANUP_OFF, CMD_CLEANUP_S1_MINI, CMD_CLEANUP_SOTTO, CMD_COPY_LAST,
    CMD_MODEL_46MB, CMD_MODEL_71MB, CMD_OPEN_SETTINGS, CMD_QUIT, CMD_TOGGLE_HANDS_FREE, TrayIcon,
    WM_TRAY_ICON,
};
use crate::ui::{pcwstr, to_wide};
use crate::update::{CURRENT_VERSION, RELEASES_PAGE_URL, UpdateCheckOutcome, check_for_updates};
use std::cell::RefCell;
use std::path::PathBuf;
use std::rc::Rc;
use std::sync::mpsc::{self, Receiver, Sender};
use std::thread;
use std::time::{Duration, Instant};
use windows::Win32::Foundation::{
    ERROR_ALREADY_EXISTS, GetLastError, HINSTANCE, HWND, LPARAM, LRESULT, WPARAM,
};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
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

enum WorkerCmd {
    LoadEngines {
        variant: ModelVariant,
        cleanup_model: CleanupModel,
        threads: i32,
    },
    Transcribe {
        samples: Vec<f32>,
        audio_ms: u64,
        hotwords: Vec<String>,
        cleanup_opts: CleanupOptions,
        target: Option<ActiveTarget>,
    },
    Shutdown,
}

enum AppEvent {
    Hotkey(HotkeyEvent),
    Overlay(OverlayAction),
    ModelStatus(String),
    ModelReady(ModelVariant, CleanupModel),
    ModelError(String),
    TranscriptionComplete {
        transcript: String,
        raw_transcript: String,
        audio_ms: u64,
        infer_ms: u64,
        target_app: String,
        inserted: bool,
        method: &'static str,
        error: Option<String>,
    },
    UpdateChecked(UpdateCheckOutcome),
    SettingsEvent(SettingsUiEvent),
}

struct AppController {
    host_hwnd: HWND,
    settings: AppSettings,
    state_machine: RecordingStateMachine,
    hotkey: GlobalHotkey,
    tray: TrayIcon,
    overlay: OverlayWindow,
    settings_window: Option<SettingsWindow>,
    history: Option<HistoryStore>,
    recorder: Option<AudioRecorder>,
    active_target: Option<ActiveTarget>,
    recording_started_at: Option<Instant>,
    reset_to_idle_at: Option<Instant>,
    worker_tx: Sender<WorkerCmd>,
    event_rx: Receiver<AppEvent>,
    event_tx: Sender<AppEvent>,
    model_ready: bool,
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
    if let Some(pos) = args.iter().position(|a| a == "--bench" || a == "--bench-cleanup") {
        unsafe {
            let _ = windows::Win32::System::Console::AttachConsole(
                windows::Win32::System::Console::ATTACH_PARENT_PROCESS,
            );
        }
        let is_cleanup_only = args[pos] == "--bench-cleanup";
        let Some(input_arg) = args.get(pos + 1) else {
            eprintln!(
                "Usage:\n  flowlocal --bench <path.wav> [--46mb|--71mb] [--cleanup s1-mini|sotto|off] [--styling ...] [--structure ...] [--context ...] [--words \"a,b\"]\n  flowlocal --bench-cleanup <text> [--cleanup s1-mini|sotto] [--styling ...] [--structure ...] [--context ...]"
            );
            std::process::exit(2);
        };
        let variant = if args.iter().any(|a| a == "--46mb") {
            ModelVariant::Int4_46Mb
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

        let res = if is_cleanup_only {
            run_bench_cleanup(input_arg, cleanup_model, cleanup_opts)
        } else {
            run_bench(PathBuf::from(input_arg), variant, cleanup_model, cleanup_opts, words)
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

    println!("asr       : Peel {}", variant.label());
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

    let (worker_tx, worker_rx) = mpsc::channel::<WorkerCmd>();
    spawn_asr_worker(worker_rx, event_tx.clone(), wake_hwnd);

    let initial_status = format!(
        "FlowLocal — Loading Peel {} + {}…",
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

    let history = HistoryStore::open(
        &app_data_dir().join("history.db"),
        settings.retention_days,
    )
    .ok();

    let _ = worker_tx.send(WorkerCmd::LoadEngines {
        variant: settings.model_variant,
        cleanup_model: settings.cleanup_model,
        threads: settings.threads,
    });

    let controller = Rc::new(RefCell::new(AppController {
        host_hwnd,
        settings,
        state_machine: RecordingStateMachine::new(),
        hotkey,
        tray,
        overlay,
        settings_window: None,
        history,
        recorder: None,
        active_target: None,
        recording_started_at: None,
        reset_to_idle_at: None,
        worker_tx,
        event_rx,
        event_tx,
        model_ready: false,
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
        let _ = ctrl.borrow().worker_tx.send(WorkerCmd::Shutdown);
    }
    unsafe {
        let _ = DestroyWindow(host_hwnd);
    }
}

fn spawn_asr_worker(rx: Receiver<WorkerCmd>, tx: Sender<AppEvent>, wake_hwnd: isize) {
    thread::Builder::new()
        .name("flowlocal-asr".into())
        .spawn(move || {
            let mut engine: Option<PeelEngine> = None;
            let mut cleanup: Option<CleanupEngine> = None;
            let asr_root = models_dir();
            let cl_models_root = cleanup_models_dir();
            let cl_runtime_root = llama_runtime_dir();

            while let Ok(cmd) = rx.recv() {
                match cmd {
                    WorkerCmd::LoadEngines {
                        variant,
                        cleanup_model,
                        threads,
                    } => {
                        let asr_ready = engine
                            .as_ref()
                            .is_some_and(|e| e.variant() == variant && e.threads() == threads);
                        if !asr_ready {
                            let tx_status = tx.clone();
                            match PeelEngine::load_or_download(&asr_root, variant, threads, |msg| {
                                let _ = tx_status.send(AppEvent::ModelStatus(msg.to_string()));
                                wake_ui(wake_hwnd);
                            }) {
                                Ok(loaded) => engine = Some(loaded),
                                Err(err) => {
                                    engine = None;
                                    let _ = tx.send(AppEvent::ModelError(err));
                                    wake_ui(wake_hwnd);
                                    continue;
                                }
                            }
                        }

                        let cleanup_ready = match (cleanup.as_ref(), cleanup_model) {
                            (None, CleanupModel::Off) => true,
                            (Some(cl), m) => cl.model() == m && cl.threads() == threads,
                            _ => false,
                        };
                        if !cleanup_ready {
                            cleanup = None;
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
                                Ok(loaded) => cleanup = loaded,
                                Err(err) => {
                                    let _ = tx.send(AppEvent::ModelError(err));
                                    wake_ui(wake_hwnd);
                                    continue;
                                }
                            }
                        }

                        let _ = tx.send(AppEvent::ModelReady(variant, cleanup_model));
                        wake_ui(wake_hwnd);
                    }
                    WorkerCmd::Transcribe {
                        samples,
                        audio_ms,
                        hotwords,
                        cleanup_opts,
                        target,
                    } => {
                        let target_app = target
                            .as_ref()
                            .map(|t| t.process_name.clone())
                            .unwrap_or_else(|| "unknown".into());
                        let Some(eng) = engine.as_ref() else {
                            let _ = tx.send(AppEvent::TranscriptionComplete {
                                transcript: String::new(),
                                raw_transcript: String::new(),
                                audio_ms,
                                infer_ms: 0,
                                target_app,
                                inserted: false,
                                method: "none",
                                error: Some("Model not loaded".into()),
                            });
                            wake_ui(wake_hwnd);
                            continue;
                        };
                        let started = Instant::now();
                        let raw_transcript = eng.transcribe(&samples, &hotwords);
                        let mut cleanup_error: Option<String> = None;

                        let final_transcript = if raw_transcript.is_empty() {
                            String::new()
                        } else if let Some(cl) = cleanup.as_ref() {
                            match cl.clean(&raw_transcript, cleanup_opts) {
                                Ok(cleaned) => cleaned,
                                Err(err) => {
                                    cleanup_error = Some(err);
                                    raw_transcript.clone()
                                }
                            }
                        } else {
                            raw_transcript.clone()
                        };
                        let infer_ms = started.elapsed().as_millis() as u64;

                        let outcome = if final_transcript.is_empty() {
                            insert::InsertionOutcome {
                                inserted: false,
                                method: "none",
                                error: cleanup_error
                                    .or_else(|| Some("No speech detected".into())),
                            }
                        } else {
                            insert_text(target.as_ref(), &final_transcript)
                        };

                        let _ = tx.send(AppEvent::TranscriptionComplete {
                            transcript: final_transcript,
                            raw_transcript,
                            audio_ms,
                            infer_ms,
                            target_app,
                            inserted: outcome.inserted,
                            method: outcome.method,
                            error: outcome.error,
                        });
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

impl AppController {
    fn format_ready_status(&self, variant: ModelVariant, cleanup_model: CleanupModel) -> String {
        if cleanup_model == CleanupModel::Off {
            format!(
                "FlowLocal — Peel {} · Raw ({})",
                variant.label(),
                self.settings.shortcut_label()
            )
        } else {
            format!(
                "FlowLocal — Peel {} + {} ({})",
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
            AppEvent::ModelReady(variant, cleanup_model) => {
                self.model_ready = true;
                self.status_line = self.format_ready_status(variant, cleanup_model);
                self.tray.set_tooltip(&self.status_line);
                self.state_machine.set_state(DictationState::Idle);
                self.render_overlay();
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
            AppEvent::TranscriptionComplete {
                transcript,
                raw_transcript,
                audio_ms,
                infer_ms,
                target_app,
                inserted,
                method,
                error,
            } => {
                if let Some(hist) = &self.history {
                    let _ = hist.record(
                        &transcript,
                        &raw_transcript,
                        audio_ms,
                        infer_ms,
                        &target_app,
                        method,
                        error.as_deref(),
                    );
                }
                if inserted {
                    self.state_machine
                        .set_state(DictationState::Done(format!("Completed · {infer_ms} ms")));
                    self.reset_to_idle_at = Some(Instant::now() + Duration::from_millis(1400));
                } else if let Some(err) = error {
                    self.state_machine.set_state(DictationState::Error(err));
                    self.reset_to_idle_at = Some(Instant::now() + Duration::from_millis(3200));
                } else {
                    self.state_machine.set_state(DictationState::Idle);
                }
                self.render_overlay();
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
                SettingsUiEvent::CheckForUpdates => self.start_update_check(),
            },
        }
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
                if self.model_ready && matches!(self.state_machine.state(), DictationState::Idle) {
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
            OverlayAction::OpenApp => unsafe {
                let _ = PostMessageW(self.host_hwnd, WM_SHOW_MAIN, WPARAM(0), LPARAM(0));
            },
            OverlayAction::ExitApp => unsafe {
                PostQuitMessage(0);
            },
            OverlayAction::ShowMenu => unsafe {
                let _ = PostMessageW(self.host_hwnd, WM_SHOW_MENU, WPARAM(0), LPARAM(0));
            },
        }
    }

    fn handle_hotkey(&mut self, hk: HotkeyEvent) {
        if !self.model_ready {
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

    fn start_recording_now(&mut self) {
        let now = Instant::now();
        self.reset_to_idle_at = None;
        self.active_target = ActiveTarget::capture();
        match AudioRecorder::start(self.settings.microphone.as_deref()) {
            Ok(rec) => {
                self.recorder = Some(rec);
                self.recording_started_at = Some(now);
            }
            Err(err) => {
                self.state_machine.set_state(DictationState::Error(err));
                self.reset_to_idle_at = Some(now + Duration::from_millis(2500));
            }
        }
        self.render_overlay();
    }

    fn stop_and_transcribe(&mut self) {
        self.recording_started_at = None;
        let target = self.active_target.take();
        if let Some(rec) = self.recorder.take() {
            let (samples, audio_ms) = rec.stop();
            let cleanup_opts = CleanupOptions {
                styling: self.settings.cleanup_styling,
                structure: self.settings.cleanup_structure,
                context: self.settings.cleanup_context,
            };
            let _ = self.worker_tx.send(WorkerCmd::Transcribe {
                samples,
                audio_ms,
                hotwords: self.settings.hotwords.clone(),
                cleanup_opts,
                target,
            });
        } else {
            self.state_machine.set_state(DictationState::Idle);
        }
        self.render_overlay();
    }

    fn cancel_recording(&mut self) {
        self.recording_started_at = None;
        self.active_target = None;
        if let Some(rec) = self.recorder.take() {
            let _ = rec.stop();
        }
        self.render_overlay();
    }

    fn handle_menu_command(&mut self, cmd: u32) {
        match cmd {
            CMD_OPEN_SETTINGS => self.open_settings_window(),
            CMD_COPY_LAST => {
                if let Some(hist) = &self.history
                    && let Ok(Some(last)) = hist.latest_transcript()
                {
                    let _ = copy_to_clipboard(&last);
                    self.state_machine
                        .set_state(DictationState::Done("Copied last".into()));
                    self.reset_to_idle_at = Some(Instant::now() + Duration::from_millis(1200));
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
            || updated.threads != self.settings.threads;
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
            self.model_ready = false;
            let _ = self.worker_tx.send(WorkerCmd::LoadEngines {
                variant: self.settings.model_variant,
                cleanup_model: self.settings.cleanup_model,
                threads: self.settings.threads,
            });
        } else if self.model_ready {
            self.status_line =
                self.format_ready_status(self.settings.model_variant, self.settings.cleanup_model);
            self.tray.set_tooltip(&self.status_line);
        }
        self.render_overlay();
        self.refresh_settings_window();
    }

    fn collect_history_and_stats(&self) -> (Vec<crate::history::HistoryEntry>, HistoryStats) {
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
        (entries, stats)
    }

    fn open_settings_window(&mut self) {
        let (entries, stats) = self.collect_history_and_stats();
        let tx = self.event_tx.clone();
        let wake_hwnd = self.host_hwnd.0 as isize;
        SettingsWindow::show_or_focus(
            &mut self.settings_window,
            &self.settings,
            &entries,
            stats,
            &self.status_line,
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
        let (entries, stats) = self.collect_history_and_stats();
        if let Some(win) = self.settings_window.as_mut() {
            win.refresh(
                &self.settings,
                &entries,
                stats,
                &self.status_line,
                &self.update_status,
                &self.update_url,
            );
        }
    }

    fn on_timer_tick(&mut self) {
        self.tick = self.tick.wrapping_add(1);
        if let Some(until) = self.reset_to_idle_at
            && Instant::now() >= until
        {
            self.reset_to_idle_at = None;
            if matches!(
                self.state_machine.state(),
                DictationState::Done(_) | DictationState::Error(_)
            ) {
                self.state_machine.set_state(DictationState::Idle);
                self.render_overlay();
                return;
            }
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
        let elapsed_secs = self
            .recording_started_at
            .map(|t| t.elapsed().as_secs())
            .unwrap_or(0);
        let snap = OverlaySnapshot {
            state: self.state_machine.state().clone(),
            audio_level,
            elapsed_secs,
            tick: self.tick,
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
            // Snapshot immutable state, drop borrow BEFORE running TrackPopupMenu's modal loop!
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
