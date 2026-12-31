use crate::audio::list_input_devices;
use crate::cleanup::LLAMA_CPP_RELEASE;
use crate::denoiser::voice_profile_duration_secs;
use crate::history::{
    HistoryEntry, HistoryStats, LearnedWord, ScratchpadNote, count_words, format_relative_time,
};
use crate::settings::{
    AppSettings, CleanupContext, CleanupModel, CleanupStructure, CleanupStyling, ModelVariant,
    VoiceIsolationMode, VoiceMacro, app_data_dir, cleanup_models_dir, default_voice_macros,
    models_dir,
};
use crate::ui::{pcwstr, to_wide};
use crate::update::CURRENT_VERSION;
use std::ptr;
use windows::Win32::Foundation::{COLORREF, HINSTANCE, HWND, LPARAM, LRESULT, RECT, WPARAM};
use windows::Win32::Graphics::Dwm::{DWMWA_USE_IMMERSIVE_DARK_MODE, DwmSetWindowAttribute};
use windows::Win32::Graphics::Gdi::{
    BI_RGB, BITMAPINFO, BITMAPINFOHEADER, BeginPaint, CLEARTYPE_QUALITY, CreateCompatibleDC,
    CreateDIBSection, CreateFontW, CreateSolidBrush, DIB_RGB_COLORS, DT_CENTER, DT_END_ELLIPSIS,
    DT_LEFT, DT_NOPREFIX, DT_SINGLELINE, DT_VCENTER, DT_WORDBREAK, DeleteDC, DeleteObject,
    DrawTextW, EndPaint, FW_MEDIUM, FW_NORMAL, FW_SEMIBOLD, HBRUSH, HDC, HFONT, InvalidateRect,
    PAINTSTRUCT, SRCCOPY, SelectObject, SetBkColor, SetBkMode, SetTextColor, StretchDIBits,
    TRANSPARENT,
};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::HiDpi::GetDpiForWindow;
use windows::Win32::UI::Shell::ShellExecuteW;
use windows::Win32::UI::WindowsAndMessaging::{
    CS_HREDRAW, CS_VREDRAW, CreateWindowExW, DefWindowProcW, DestroyWindow, ES_AUTOHSCROLL,
    ES_AUTOVSCROLL, ES_MULTILINE, ES_READONLY, GWLP_USERDATA, GetClientRect, GetSystemMetrics,
    GetWindowLongPtrW, GetWindowTextLengthW, GetWindowTextW, HMENU, IDC_ARROW, IDC_HAND, IsIconic,
    IsWindow, LoadCursorW, MINMAXINFO, MoveWindow, RegisterClassW, SM_CXSCREEN, SM_CYSCREEN,
    SW_HIDE, SW_RESTORE, SW_SHOW, SWP_NOACTIVATE, SWP_NOZORDER, SendMessageW, SetCursor,
    SetForegroundWindow, SetWindowLongPtrW, SetWindowPos, SetWindowTextW, ShowWindow, WM_CLOSE,
    WM_COMMAND, WM_CTLCOLOREDIT, WM_CTLCOLORSTATIC, WM_DPICHANGED, WM_ERASEBKGND,
    WM_GETMINMAXINFO, WM_LBUTTONDOWN, WM_LBUTTONUP, WM_MOUSEMOVE, WM_MOUSEWHEEL, WM_PAINT,
    WM_SETFONT, WM_SIZE, WNDCLASSW, WS_CAPTION, WS_CHILD, WS_CLIPCHILDREN, WS_MAXIMIZEBOX,
    WS_MINIMIZEBOX, WS_OVERLAPPED, WS_SYSMENU, WS_TABSTOP, WS_THICKFRAME, WS_VSCROLL,
};

const WINDOW_CLASS: &str = "FlowLocalMainWindow";
const EM_SETCUEBANNER: u32 = 0x1501;

const ID_EDIT_DOUBLETAP: i32 = 301;
const ID_EDIT_HOTWORDS: i32 = 302;
const ID_EDIT_SEARCH: i32 = 303;
const ID_EDIT_TRANSCRIPT: i32 = 304;
const ID_EDIT_MD_PATH: i32 = 305;
const ID_EDIT_MACROS: i32 = 306;
const EN_CHANGE: u32 = 0x0300;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum NavPage {
    General,
    History,
    NotesMacros,
    Smart,
    Shortcuts,
    Microphone,
    Model,
    Privacy,
    Status,
    Updates,
}

const NAV_ITEMS: [(NavPage, &str, &str, &str); 10] = [
    (
        NavPage::General,
        "Get started",
        "Your dictation insights, shortcut, and hands-free behavior.",
        "\u{E768}",
    ),
    (
        NavPage::History,
        "History",
        "Find, review, copy cleaned or raw transcripts, and manage history.",
        "\u{E81C}",
    ),
    (
        NavPage::NotesMacros,
        "Notes & macros",
        "Scratchpad thoughts caught without a text box, plus live voice macros.",
        "\u{E70B}",
    ),
    (
        NavPage::Smart,
        "Smart features",
        "Context routing, audio ducking, live captions, self-learning, and triggers.",
        "\u{E945}",
    ),
    (
        NavPage::Shortcuts,
        "Keyboard shortcut",
        "Choose the keys that activate push-to-talk.",
        "\u{E765}",
    ),
    (
        NavPage::Microphone,
        "Microphone",
        "Use the Windows default input or choose a device.",
        "\u{E720}",
    ),
    (
        NavPage::Model,
        "Speech & cleanup",
        "Choose English Peel or 99-language Whisper ASR, CPU cleanup SLM, and hotwords.",
        "\u{E7F5}",
    ),
    (
        NavPage::Privacy,
        "Privacy & storage",
        "Control local retention, Auto-Incognito vault, and history deletion.",
        "\u{E72E}",
    ),
    (
        NavPage::Status,
        "System status",
        "Check local speech models, runtime, learned terms, and diagnostics.",
        "\u{E9D9}",
    ),
    (
        NavPage::Updates,
        "Updates",
        "Check GitHub Releases for new FlowLocal versions.",
        "\u{E895}",
    ),
];

pub enum SettingsUiEvent {
    Save(AppSettings),
    CopyHistory(String),
    DeleteHistory(i64),
    ClearHistory,
    DeleteNote(i64),
    ClearNotes,
    ClearLearnedWords,
    EnrollVoice,
    ClearVoiceProfile,
    CheckForUpdates,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum ClickTarget {
    Nav(NavPage),
    ToggleHandsFree,
    SaveGeneral,
    ToggleModifier(usize),
    ApplyShortcut,
    ResetShortcut,
    ToggleFollowDefaultMic,
    SelectMic(usize),
    SelectVoiceIsolation(VoiceIsolationMode),
    ToggleSoftVoiceBoost,
    ToggleWhisperRawMic,
    EnrollVoice,
    ClearVoiceProfile,
    RefreshMics,
    OpenSoundSettings,
    SelectModel(ModelVariant),
    SelectCleanup(CleanupModel),
    SelectStyling(CleanupStyling),
    SelectStructure(CleanupStructure),
    SelectContext(CleanupContext),
    SelectCleanupIdle(u64),
    SaveModel,
    SelectRetention(u32),
    SavePrivacy,
    ToggleFailedOnly,
    HistoryRow(usize),
    CopyTranscript,
    CopyRawTranscript,
    DeleteTranscript,
    ClearHistory,
    NoteRow(usize),
    CopyNote,
    DeleteNote,
    ClearNotes,
    SaveNotesMacros,
    ResetDefaultMacros,
    ToggleSmart(u8),
    SaveSmart,
    ClearLearnedWords,
    OpenDataFolder,
    CheckForUpdates,
    OpenReleasePage,
}

#[derive(Clone, Copy)]
struct HitBox {
    rect: RECT,
    target: ClickTarget,
}

struct WindowState {
    hwnd: HWND,
    dpi: f32,
    page: NavPage,
    settings: AppSettings,
    draft_mods: [bool; 4],
    draft_hands_free: bool,
    draft_follow_default_mic: bool,
    draft_mic: Option<String>,
    draft_model: ModelVariant,
    draft_cleanup: CleanupModel,
    draft_styling: CleanupStyling,
    draft_structure: CleanupStructure,
    draft_context: CleanupContext,
    draft_cleanup_idle_secs: u64,
    draft_retention_days: u32,
    // Neural Voice Isolation drafts
    draft_voice_isolation: VoiceIsolationMode,
    draft_soft_voice_boost: bool,
    draft_whisper_raw_mic: bool,
    // v3.0 Smart drafts
    draft_auto_context: bool,
    draft_workspace_hotwords: bool,
    draft_clipboard_context: bool,
    draft_audio_ducking: bool,
    draft_live_captions: bool,
    draft_scratchpad_catch: bool,
    draft_self_learning: bool,
    draft_auto_incognito: bool,
    draft_spoken_scratch: bool,
    draft_spoken_send: bool,
    draft_macros_enabled: bool,
    history_failed_only: bool,
    mic_names: Vec<String>,
    history: Vec<HistoryEntry>,
    stats: HistoryStats,
    notes: Vec<ScratchpadNote>,
    learned_words: Vec<LearnedWord>,
    filtered_indices: Vec<usize>,
    selected_history: Option<usize>,
    history_scroll: i32,
    selected_note: Option<usize>,
    notes_scroll: i32,
    status_line: String,
    cleanup_warm: bool,
    update_status: String,
    update_url: String,
    feedback_msg: String,
    hover: Option<ClickTarget>,
    hit_boxes: Vec<HitBox>,
    // Native dark edit boxes positioned dynamically for active page
    edit_doubletap: HWND,
    edit_hotwords: HWND,
    edit_search: HWND,
    edit_transcript: HWND,
    edit_md_path: HWND,
    edit_macros: HWND,
    edit_font: HFONT,
    edit_brush: HBRUSH,
    on_event: Box<dyn Fn(SettingsUiEvent)>,
}

pub struct SettingsWindow {
    hwnd: HWND,
    state_ptr: *mut WindowState,
}

impl SettingsWindow {
    #[allow(clippy::too_many_arguments)]
    pub fn show_or_focus(
        slot: &mut Option<Self>,
        settings: &AppSettings,
        history: &[HistoryEntry],
        stats: HistoryStats,
        notes: &[ScratchpadNote],
        learned_words: &[LearnedWord],
        status: &str,
        cleanup_warm: bool,
        update_status: &str,
        update_url: &str,
        on_event: Box<dyn Fn(SettingsUiEvent)>,
    ) {
        if let Some(existing) = slot.as_mut() {
            if unsafe { IsWindow(existing.hwnd).as_bool() } {
                existing.refresh(
                    settings,
                    history,
                    stats,
                    notes,
                    learned_words,
                    status,
                    cleanup_warm,
                    update_status,
                    update_url,
                );
                unsafe {
                    if IsIconic(existing.hwnd).as_bool() {
                        let _ = ShowWindow(existing.hwnd, SW_RESTORE);
                    } else {
                        let _ = ShowWindow(existing.hwnd, SW_SHOW);
                    }
                    let _ = SetForegroundWindow(existing.hwnd);
                }
                return;
            }
            *slot = None;
        }
        if let Ok(win) = Self::create(
            settings,
            history,
            stats,
            notes,
            learned_words,
            status,
            cleanup_warm,
            update_status,
            update_url,
            on_event,
        ) {
            *slot = Some(win);
        }
    }

    pub fn navigate_to_updates(&mut self) {
        if self.state_ptr.is_null() || !unsafe { IsWindow(self.hwnd).as_bool() } {
            return;
        }
        unsafe {
            let st = &mut *self.state_ptr;
            st.page = NavPage::Updates;
            layout_native_edits(st);
            let _ = InvalidateRect(self.hwnd, None, false);
        }
    }

    pub fn navigate_to_microphone(&mut self) {
        if self.state_ptr.is_null() || !unsafe { IsWindow(self.hwnd).as_bool() } {
            return;
        }
        unsafe {
            let st = &mut *self.state_ptr;
            st.page = NavPage::Microphone;
            layout_native_edits(st);
            let _ = InvalidateRect(self.hwnd, None, false);
        }
    }

    pub fn navigate_to_notes(&mut self) {
        if self.state_ptr.is_null() || !unsafe { IsWindow(self.hwnd).as_bool() } {
            return;
        }
        unsafe {
            let st = &mut *self.state_ptr;
            st.page = NavPage::NotesMacros;
            layout_native_edits(st);
            let _ = InvalidateRect(self.hwnd, None, false);
        }
    }

    #[allow(clippy::too_many_arguments)]
    pub fn refresh(
        &mut self,
        settings: &AppSettings,
        history: &[HistoryEntry],
        stats: HistoryStats,
        notes: &[ScratchpadNote],
        learned_words: &[LearnedWord],
        status: &str,
        cleanup_warm: bool,
        update_status: &str,
        update_url: &str,
    ) {
        if self.state_ptr.is_null() || !unsafe { IsWindow(self.hwnd).as_bool() } {
            return;
        }
        unsafe {
            let st = &mut *self.state_ptr;
            st.sync_from_app(
                settings,
                history,
                stats,
                notes,
                learned_words,
                status,
                cleanup_warm,
                update_status,
                update_url,
            );
            layout_native_edits(st);
            let _ = InvalidateRect(self.hwnd, None, false);
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn create(
        settings: &AppSettings,
        history: &[HistoryEntry],
        stats: HistoryStats,
        notes: &[ScratchpadNote],
        learned_words: &[LearnedWord],
        status: &str,
        cleanup_warm: bool,
        update_status: &str,
        update_url: &str,
        on_event: Box<dyn Fn(SettingsUiEvent)>,
    ) -> Result<Self, String> {
        unsafe {
            let hinst: HINSTANCE = GetModuleHandleW(None)
                .map_err(|e| format!("GetModuleHandleW failed: {e}"))?
                .into();
            let class_name = to_wide(WINDOW_CLASS);
            let wc = WNDCLASSW {
                style: CS_HREDRAW | CS_VREDRAW,
                lpfnWndProc: Some(main_wnd_proc),
                hInstance: hinst,
                hIcon: crate::ui::tray::load_app_icon(),
                hCursor: LoadCursorW(None, IDC_ARROW).unwrap_or_default(),
                lpszClassName: pcwstr(&class_name),
                ..Default::default()
            };
            RegisterClassW(&wc);

            let sw = GetSystemMetrics(SM_CXSCREEN).max(1280);
            let sh = GetSystemMetrics(SM_CYSCREEN).max(800);

            let title = to_wide("FlowLocal");
            let hwnd = CreateWindowExW(
                Default::default(),
                pcwstr(&class_name),
                pcwstr(&title),
                WS_OVERLAPPED
                    | WS_CAPTION
                    | WS_SYSMENU
                    | WS_MINIMIZEBOX
                    | WS_MAXIMIZEBOX
                    | WS_THICKFRAME
                    | WS_CLIPCHILDREN,
                0,
                0,
                1140,
                760,
                None,
                None,
                hinst,
                None,
            )
            .map_err(|e| format!("CreateWindowExW main window failed: {e}"))?;

            // Enable Windows 11 dark title bar
            let dark: u32 = 1;
            let _ = DwmSetWindowAttribute(
                hwnd,
                DWMWA_USE_IMMERSIVE_DARK_MODE,
                &dark as *const u32 as *const _,
                std::mem::size_of::<u32>() as u32,
            );

            let dpi_raw = GetDpiForWindow(hwnd);
            let dpi = if dpi_raw == 0 { 1.0 } else { dpi_raw as f32 / 96.0 };

            // Size window in DIPs scaled by actual monitor DPI, clamped cleanly inside screen
            let w = ((1160.0 * dpi).round() as i32).min(sw - (48.0 * dpi).round() as i32);
            let h = ((780.0 * dpi).round() as i32).min(sh - (64.0 * dpi).round() as i32);
            let x = ((sw - w) / 2).max(0);
            let y = ((sh - h) / 2).max(0);
            let _ = SetWindowPos(hwnd, None, x, y, w, h, SWP_NOZORDER | SWP_NOACTIVATE);

            let face = to_wide("Segoe UI");
            let edit_font = CreateFontW(
                (-14.0 * dpi).round() as i32,
                0,
                0,
                0,
                FW_NORMAL.0 as i32,
                0,
                0,
                0,
                0,
                0,
                0,
                CLEARTYPE_QUALITY.0 as u32,
                0,
                pcwstr(&face),
            );
            let edit_brush = CreateSolidBrush(rgb(0x23, 0x23, 0x29));

            let edit_doubletap = create_dark_edit(hwnd, hinst, edit_font, ID_EDIT_DOUBLETAP, false, false);
            let edit_hotwords = create_dark_edit(hwnd, hinst, edit_font, ID_EDIT_HOTWORDS, true, false);
            let edit_search = create_dark_edit(hwnd, hinst, edit_font, ID_EDIT_SEARCH, false, false);
            let search_cue = to_wide("Search transcripts or apps…");
            SendMessageW(edit_search, EM_SETCUEBANNER, WPARAM(1), LPARAM(search_cue.as_ptr() as isize));
            let edit_transcript = create_dark_edit(hwnd, hinst, edit_font, ID_EDIT_TRANSCRIPT, true, true);
            let edit_md_path = create_dark_edit(hwnd, hinst, edit_font, ID_EDIT_MD_PATH, false, false);
            let md_cue = to_wide("Optional: C:\\Users\\you\\Obsidian\\Daily.md");
            SendMessageW(edit_md_path, EM_SETCUEBANNER, WPARAM(1), LPARAM(md_cue.as_ptr() as isize));
            let edit_macros = create_dark_edit(hwnd, hinst, edit_font, ID_EDIT_MACROS, true, false);

            let mut state = Box::new(WindowState {
                hwnd,
                dpi,
                page: NavPage::General,
                settings: settings.clone(),
                draft_mods: mods_to_bools(&settings.shortcut_modifiers),
                draft_hands_free: settings.hands_free_enabled,
                draft_follow_default_mic: settings.microphone.is_none(),
                draft_mic: settings.microphone.clone(),
                draft_model: settings.model_variant,
                draft_cleanup: settings.cleanup_model,
                draft_styling: settings.cleanup_styling,
                draft_structure: settings.cleanup_structure,
                draft_context: settings.cleanup_context,
                draft_cleanup_idle_secs: settings.cleanup_idle_unload_secs,
                draft_retention_days: settings.retention_days,
                draft_voice_isolation: settings.voice_isolation,
                draft_soft_voice_boost: settings.soft_voice_boost,
                draft_whisper_raw_mic: settings.whisper_raw_mic,
                draft_auto_context: settings.auto_context_enabled,
                draft_workspace_hotwords: settings.workspace_hotwords_enabled,
                draft_clipboard_context: settings.clipboard_context_enabled,
                draft_audio_ducking: settings.audio_ducking_enabled,
                draft_live_captions: settings.live_captions_enabled,
                draft_scratchpad_catch: settings.scratchpad_catch_enabled,
                draft_self_learning: settings.self_learning_enabled,
                draft_auto_incognito: settings.auto_incognito_enabled,
                draft_spoken_scratch: settings.spoken_scratch_that_enabled,
                draft_spoken_send: settings.spoken_send_it_enabled,
                draft_macros_enabled: settings.macros_enabled,
                history_failed_only: false,
                mic_names: list_input_devices(),
                history: history.to_vec(),
                stats,
                notes: notes.to_vec(),
                learned_words: learned_words.to_vec(),
                filtered_indices: (0..history.len()).collect(),
                selected_history: if history.is_empty() { None } else { Some(0) },
                history_scroll: 0,
                selected_note: if notes.is_empty() { None } else { Some(0) },
                notes_scroll: 0,
                status_line: status.to_string(),
                cleanup_warm,
                update_status: update_status.to_string(),
                update_url: update_url.to_string(),
                feedback_msg: "Ready to dictate.".into(),
                hover: None,
                hit_boxes: Vec::new(),
                edit_doubletap,
                edit_hotwords,
                edit_search,
                edit_transcript,
                edit_md_path,
                edit_macros,
                edit_font,
                edit_brush,
                on_event,
            });
            state.populate_edit_values();
            layout_native_edits(&mut state);

            let state_ptr = Box::into_raw(state);
            SetWindowLongPtrW(hwnd, GWLP_USERDATA, state_ptr as isize);
            let _ = ShowWindow(hwnd, SW_SHOW);
            let _ = SetForegroundWindow(hwnd);
            let _ = InvalidateRect(hwnd, None, false);

            Ok(Self { hwnd, state_ptr })
        }
    }
}

impl Drop for SettingsWindow {
    fn drop(&mut self) {
        unsafe {
            if IsWindow(self.hwnd).as_bool() {
                SetWindowLongPtrW(self.hwnd, GWLP_USERDATA, 0);
                let _ = DestroyWindow(self.hwnd);
            }
            if !self.state_ptr.is_null() {
                let st = Box::from_raw(self.state_ptr);
                let _ = DeleteObject(st.edit_font);
                let _ = DeleteObject(st.edit_brush);
                self.state_ptr = ptr::null_mut();
            }
        }
    }
}

impl WindowState {
    #[allow(clippy::too_many_arguments)]
    fn sync_from_app(
        &mut self,
        settings: &AppSettings,
        history: &[HistoryEntry],
        stats: HistoryStats,
        notes: &[ScratchpadNote],
        learned_words: &[LearnedWord],
        status: &str,
        cleanup_warm: bool,
        update_status: &str,
        update_url: &str,
    ) {
        self.settings = settings.clone();
        self.draft_mods = mods_to_bools(&settings.shortcut_modifiers);
        self.draft_hands_free = settings.hands_free_enabled;
        self.draft_follow_default_mic = settings.microphone.is_none();
        self.draft_mic = settings.microphone.clone();
        self.draft_model = settings.model_variant;
        self.draft_cleanup = settings.cleanup_model;
        self.draft_styling = settings.cleanup_styling;
        self.draft_structure = settings.cleanup_structure;
        self.draft_context = settings.cleanup_context;
        self.draft_cleanup_idle_secs = settings.cleanup_idle_unload_secs;
        self.draft_retention_days = settings.retention_days;
        self.draft_voice_isolation = settings.voice_isolation;
        self.draft_soft_voice_boost = settings.soft_voice_boost;
        self.draft_whisper_raw_mic = settings.whisper_raw_mic;
        self.draft_auto_context = settings.auto_context_enabled;
        self.draft_workspace_hotwords = settings.workspace_hotwords_enabled;
        self.draft_clipboard_context = settings.clipboard_context_enabled;
        self.draft_audio_ducking = settings.audio_ducking_enabled;
        self.draft_live_captions = settings.live_captions_enabled;
        self.draft_scratchpad_catch = settings.scratchpad_catch_enabled;
        self.draft_self_learning = settings.self_learning_enabled;
        self.draft_auto_incognito = settings.auto_incognito_enabled;
        self.draft_spoken_scratch = settings.spoken_scratch_that_enabled;
        self.draft_spoken_send = settings.spoken_send_it_enabled;
        self.draft_macros_enabled = settings.macros_enabled;
        self.history = history.to_vec();
        self.stats = stats;
        self.notes = notes.to_vec();
        self.learned_words = learned_words.to_vec();
        if let Some(sel) = self.selected_note {
            if sel >= self.notes.len() {
                self.selected_note = if self.notes.is_empty() { None } else { Some(0) };
            }
        } else if !self.notes.is_empty() {
            self.selected_note = Some(0);
        }
        self.notes_scroll = self.notes_scroll.clamp(0, self.notes.len().saturating_sub(1) as i32);
        self.status_line = status.to_string();
        self.cleanup_warm = cleanup_warm;
        self.update_status = update_status.to_string();
        self.update_url = update_url.to_string();
        self.rebuild_history_filter();
        self.populate_edit_values();
    }

    fn populate_edit_values(&self) {
        unsafe {
            set_edit_text(self.edit_doubletap, &self.settings.double_tap_interval_ms.to_string());
            set_edit_text(self.edit_hotwords, &self.settings.hotwords.join(", "));
            set_edit_text(
                self.edit_md_path,
                self.settings.scratchpad_markdown_path.as_deref().unwrap_or(""),
            );
            let macros_text = self
                .settings
                .voice_macros
                .iter()
                .map(|m| format!("{} = {}", m.trigger, m.expansion))
                .collect::<Vec<_>>()
                .join("\r\n");
            set_edit_text(self.edit_macros, &macros_text);
            self.update_transcript_box();
        }
    }

    fn rebuild_history_filter(&mut self) {
        let query = unsafe { get_edit_text(self.edit_search) }
            .trim()
            .to_ascii_lowercase();
        self.filtered_indices = self
            .history
            .iter()
            .enumerate()
            .filter(|(_, e)| {
                let failed_ok = !self.history_failed_only || e.error.is_some();
                let query_ok = query.is_empty()
                    || e.transcript.to_ascii_lowercase().contains(&query)
                    || e.raw_transcript.to_ascii_lowercase().contains(&query)
                    || e.target_app.to_ascii_lowercase().contains(&query);
                failed_ok && query_ok
            })
            .map(|(i, _)| i)
            .collect();
        if let Some(sel) = self.selected_history {
            if !self.filtered_indices.contains(&sel) {
                self.selected_history = self.filtered_indices.first().copied();
            }
        } else {
            self.selected_history = self.filtered_indices.first().copied();
        }
        self.history_scroll = self
            .history_scroll
            .clamp(0, self.filtered_indices.len().saturating_sub(1) as i32);
        unsafe {
            self.update_transcript_box();
        }
    }

    unsafe fn update_transcript_box(&self) {
        let text = self
            .selected_history
            .and_then(|idx| self.history.get(idx))
            .map(|e| {
                if e.transcript.is_empty() {
                    e.error.clone().unwrap_or_else(|| "(No speech detected)".into())
                } else {
                    e.transcript.clone()
                }
            })
            .unwrap_or_default();
        unsafe {
            set_edit_text(self.edit_transcript, &text);
        }
    }

    fn build_updated_settings(&self) -> AppSettings {
        let mut mods = Vec::new();
        let names = ["Ctrl", "Alt", "Shift", "Win"];
        for (i, checked) in self.draft_mods.iter().enumerate() {
            if *checked {
                mods.push(names[i].to_string());
            }
        }
        let dt_ms = unsafe { get_edit_text(self.edit_doubletap) }
            .trim()
            .parse::<u64>()
            .unwrap_or(self.settings.double_tap_interval_ms);
        let hotwords: Vec<String> = unsafe { get_edit_text(self.edit_hotwords) }
            .split([',', '\n', '\r'])
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty())
            .collect();

        let md_path = unsafe { get_edit_text(self.edit_md_path) };
        let macros_raw = unsafe { get_edit_text(self.edit_macros) };
        let voice_macros: Vec<VoiceMacro> = macros_raw
            .lines()
            .filter_map(|line| {
                let (k, v) = line.split_once('=')?;
                let trigger = k.trim().to_string();
                let expansion = v.trim().to_string();
                if trigger.is_empty() || expansion.is_empty() {
                    None
                } else {
                    Some(VoiceMacro { trigger, expansion })
                }
            })
            .collect();

        AppSettings {
            shortcut_modifiers: mods,
            hands_free_enabled: self.draft_hands_free,
            double_tap_interval_ms: dt_ms,
            model_variant: self.draft_model,
            cleanup_model: self.draft_cleanup,
            cleanup_styling: self.draft_styling,
            cleanup_structure: self.draft_structure,
            cleanup_context: self.draft_context,
            cleanup_idle_unload_secs: self.draft_cleanup_idle_secs,
            retention_days: self.draft_retention_days,
            threads: self.settings.threads,
            hotwords,
            microphone: if self.draft_follow_default_mic {
                None
            } else {
                self.draft_mic.clone()
            },
            overlay_left: self.settings.overlay_left,
            overlay_top: self.settings.overlay_top,
            voice_isolation: self.draft_voice_isolation,
            soft_voice_boost: self.draft_soft_voice_boost,
            whisper_mode: self.settings.whisper_mode,
            whisper_raw_mic: self.draft_whisper_raw_mic,
            auto_context_enabled: self.draft_auto_context,
            workspace_hotwords_enabled: self.draft_workspace_hotwords,
            clipboard_context_enabled: self.draft_clipboard_context,
            audio_ducking_enabled: self.draft_audio_ducking,
            audio_duck_percent: self.settings.audio_duck_percent,
            live_captions_enabled: self.draft_live_captions,
            scratchpad_catch_enabled: self.draft_scratchpad_catch,
            scratchpad_markdown_path: if md_path.trim().is_empty() {
                None
            } else {
                Some(md_path.trim().to_string())
            },
            self_learning_enabled: self.draft_self_learning,
            auto_incognito_enabled: self.draft_auto_incognito,
            spoken_scratch_that_enabled: self.draft_spoken_scratch,
            spoken_send_it_enabled: self.draft_spoken_send,
            macros_enabled: self.draft_macros_enabled,
            voice_macros,
        }
        .normalized()
    }

    fn handle_click(&mut self, target: ClickTarget) {
        match target {
            ClickTarget::Nav(p) => {
                self.page = p;
                if p == NavPage::Microphone {
                    self.mic_names = list_input_devices();
                }
                if p == NavPage::History {
                    self.rebuild_history_filter();
                }
                unsafe { layout_native_edits(self) };
            }
            ClickTarget::ToggleHandsFree => {
                self.draft_hands_free = !self.draft_hands_free;
            }
            ClickTarget::SaveGeneral => {
                let updated = self.build_updated_settings();
                self.feedback_msg = "General settings saved.".into();
                (self.on_event)(SettingsUiEvent::Save(updated));
            }
            ClickTarget::ToggleModifier(idx) => {
                if idx < 4 {
                    self.draft_mods[idx] = !self.draft_mods[idx];
                }
            }
            ClickTarget::ApplyShortcut => {
                let updated = self.build_updated_settings();
                self.feedback_msg = format!("Push-to-talk chord set to {}.", updated.shortcut_label());
                (self.on_event)(SettingsUiEvent::Save(updated));
            }
            ClickTarget::ResetShortcut => {
                self.draft_mods = [true, false, false, true];
                let updated = self.build_updated_settings();
                self.feedback_msg = "Reset push-to-talk chord to Ctrl + Win.".into();
                (self.on_event)(SettingsUiEvent::Save(updated));
            }
            ClickTarget::ToggleFollowDefaultMic => {
                self.draft_follow_default_mic = !self.draft_follow_default_mic;
                let updated = self.build_updated_settings();
                self.feedback_msg = if updated.microphone.is_none() {
                    "Following Windows default microphone.".into()
                } else {
                    "Using pinned microphone.".into()
                };
                (self.on_event)(SettingsUiEvent::Save(updated));
            }
            ClickTarget::SelectMic(idx) => {
                if let Some(name) = self.mic_names.get(idx).cloned() {
                    self.draft_follow_default_mic = false;
                    self.draft_mic = Some(name.clone());
                    let updated = self.build_updated_settings();
                    self.feedback_msg = format!("Pinned microphone: {name}");
                    (self.on_event)(SettingsUiEvent::Save(updated));
                }
            }
            ClickTarget::SelectVoiceIsolation(mode) => {
                self.draft_voice_isolation = mode;
                let updated = self.build_updated_settings();
                self.feedback_msg = format!("Voice isolation set to {}.", updated.voice_isolation.label());
                (self.on_event)(SettingsUiEvent::Save(updated));
            }
            ClickTarget::ToggleSoftVoiceBoost => {
                self.draft_soft_voice_boost = !self.draft_soft_voice_boost;
                let updated = self.build_updated_settings();
                self.feedback_msg = if updated.soft_voice_boost {
                    "Soft-voice boost (+24 dB post-isolation AGC) enabled.".into()
                } else {
                    "Soft-voice boost disabled.".into()
                };
                (self.on_event)(SettingsUiEvent::Save(updated));
            }
            ClickTarget::ToggleWhisperRawMic => {
                self.draft_whisper_raw_mic = !self.draft_whisper_raw_mic;
                let updated = self.build_updated_settings();
                self.feedback_msg = if updated.whisper_raw_mic {
                    "WASAPI RAW bypass enabled (disables Windows array beamforming).".into()
                } else {
                    "Using Windows default mic array beamforming (recommended on laptops).".into()
                };
                (self.on_event)(SettingsUiEvent::Save(updated));
            }
            ClickTarget::EnrollVoice => {
                self.feedback_msg = if self.draft_voice_isolation == VoiceIsolationMode::PrivateWhisper {
                    "Whisper now for 6 seconds without voicing."
                } else { "Speak softly for 6 seconds, as you would at your desk." }.into();
                (self.on_event)(SettingsUiEvent::EnrollVoice);
            }
            ClickTarget::ClearVoiceProfile => {
                self.feedback_msg = "Check the profile status above.".into();
                (self.on_event)(SettingsUiEvent::ClearVoiceProfile);
            }
            ClickTarget::RefreshMics => {
                self.mic_names = list_input_devices();
                self.feedback_msg = format!("Found {} active input device(s).", self.mic_names.len());
            }
            ClickTarget::OpenSoundSettings => unsafe {
                let open = to_wide("open");
                let uri = to_wide("ms-settings:sound");
                ShellExecuteW(self.hwnd, pcwstr(&open), pcwstr(&uri), None, None, SW_SHOW);
            },
            ClickTarget::SelectModel(variant) => {
                self.draft_model = variant;
            }
            ClickTarget::SelectCleanup(cleanup) => {
                self.draft_cleanup = cleanup;
                unsafe { layout_native_edits(self) };
            }
            ClickTarget::SelectStyling(styling) => {
                self.draft_styling = styling;
            }
            ClickTarget::SelectStructure(structure) => {
                self.draft_structure = structure;
            }
            ClickTarget::SelectContext(context) => {
                self.draft_context = context;
            }
            ClickTarget::SelectCleanupIdle(secs) => {
                self.draft_cleanup_idle_secs = secs;
            }
            ClickTarget::SaveModel => {
                let updated = self.build_updated_settings();
                self.feedback_msg = format!(
                    "Applied Peel {} + {}.",
                    updated.model_variant.label(),
                    updated.cleanup_model.label()
                );
                (self.on_event)(SettingsUiEvent::Save(updated));
            }
            ClickTarget::SelectRetention(days) => {
                self.draft_retention_days = days;
            }
            ClickTarget::SavePrivacy => {
                let updated = self.build_updated_settings();
                self.feedback_msg = if updated.retention_days == 0 {
                    "Retention set to keep history forever.".into()
                } else {
                    format!("Retention set to {} days.", updated.retention_days)
                };
                (self.on_event)(SettingsUiEvent::Save(updated));
            }
            ClickTarget::ToggleFailedOnly => {
                self.history_failed_only = !self.history_failed_only;
                self.rebuild_history_filter();
            }
            ClickTarget::HistoryRow(entry_idx) => {
                self.selected_history = Some(entry_idx);
                unsafe { self.update_transcript_box() };
            }
            ClickTarget::CopyTranscript => {
                if let Some(idx) = self.selected_history
                    && let Some(entry) = self.history.get(idx)
                    && !entry.transcript.is_empty()
                {
                    self.feedback_msg = "Cleaned transcript copied to clipboard.".into();
                    (self.on_event)(SettingsUiEvent::CopyHistory(entry.transcript.clone()));
                }
            }
            ClickTarget::CopyRawTranscript => {
                if let Some(idx) = self.selected_history
                    && let Some(entry) = self.history.get(idx)
                {
                    let raw = if entry.raw_transcript.is_empty() {
                        &entry.transcript
                    } else {
                        &entry.raw_transcript
                    };
                    if !raw.is_empty() {
                        self.feedback_msg = "Raw Peel transcript copied to clipboard.".into();
                        (self.on_event)(SettingsUiEvent::CopyHistory(raw.clone()));
                    }
                }
            }
            ClickTarget::DeleteTranscript => {
                if let Some(idx) = self.selected_history
                    && let Some(entry) = self.history.get(idx)
                {
                    let id = entry.id;
                    self.feedback_msg = "Deleted history entry.".into();
                    (self.on_event)(SettingsUiEvent::DeleteHistory(id));
                }
            }
            ClickTarget::ClearHistory => {
                self.feedback_msg = "Cleared all history entries.".into();
                (self.on_event)(SettingsUiEvent::ClearHistory);
            }
            ClickTarget::NoteRow(idx) => {
                if idx < self.notes.len() {
                    self.selected_note = Some(idx);
                }
            }
            ClickTarget::CopyNote => {
                if let Some(idx) = self.selected_note
                    && let Some(n) = self.notes.get(idx)
                {
                    self.feedback_msg = "Scratchpad note copied to clipboard.".into();
                    (self.on_event)(SettingsUiEvent::CopyHistory(n.content.clone()));
                }
            }
            ClickTarget::DeleteNote => {
                if let Some(idx) = self.selected_note
                    && let Some(n) = self.notes.get(idx)
                {
                    let id = n.id;
                    self.feedback_msg = "Deleted scratchpad note.".into();
                    (self.on_event)(SettingsUiEvent::DeleteNote(id));
                }
            }
            ClickTarget::ClearNotes => {
                self.feedback_msg = "Cleared all scratchpad notes.".into();
                (self.on_event)(SettingsUiEvent::ClearNotes);
            }
            ClickTarget::SaveNotesMacros => {
                let updated = self.build_updated_settings();
                self.feedback_msg = format!(
                    "Saved {} voice macro(s) & markdown catch path.",
                    updated.voice_macros.len()
                );
                (self.on_event)(SettingsUiEvent::Save(updated));
            }
            ClickTarget::ResetDefaultMacros => {
                let defaults = default_voice_macros();
                let txt = defaults
                    .iter()
                    .map(|m| format!("{} = {}", m.trigger, m.expansion))
                    .collect::<Vec<_>>()
                    .join("\r\n");
                unsafe { set_edit_text(self.edit_macros, &txt) };
                let updated = self.build_updated_settings();
                self.feedback_msg = "Restored default live voice macros.".into();
                (self.on_event)(SettingsUiEvent::Save(updated));
            }
            ClickTarget::ToggleSmart(idx) => match idx {
                0 => self.draft_auto_context = !self.draft_auto_context,
                1 => self.draft_workspace_hotwords = !self.draft_workspace_hotwords,
                2 => self.draft_clipboard_context = !self.draft_clipboard_context,
                3 => self.draft_audio_ducking = !self.draft_audio_ducking,
                4 => self.draft_live_captions = !self.draft_live_captions,
                5 => self.draft_scratchpad_catch = !self.draft_scratchpad_catch,
                6 => self.draft_self_learning = !self.draft_self_learning,
                7 => self.draft_auto_incognito = !self.draft_auto_incognito,
                8 => self.draft_spoken_scratch = !self.draft_spoken_scratch,
                9 => self.draft_spoken_send = !self.draft_spoken_send,
                10 => self.draft_macros_enabled = !self.draft_macros_enabled,
                _ => {}
            },
            ClickTarget::SaveSmart => {
                let updated = self.build_updated_settings();
                self.feedback_msg = "Smart features saved and active.".into();
                (self.on_event)(SettingsUiEvent::Save(updated));
            }
            ClickTarget::ClearLearnedWords => {
                self.feedback_msg = "Cleared auto-learned dictionary.".into();
                (self.on_event)(SettingsUiEvent::ClearLearnedWords);
            }
            ClickTarget::OpenDataFolder => unsafe {
                let dir = app_data_dir();
                let _ = std::fs::create_dir_all(&dir);
                let open = to_wide("open");
                let path_w = to_wide(&dir.to_string_lossy());
                ShellExecuteW(self.hwnd, pcwstr(&open), pcwstr(&path_w), None, None, SW_SHOW);
            },
            ClickTarget::CheckForUpdates => {
                self.feedback_msg = "Checking GitHub Releases…".into();
                (self.on_event)(SettingsUiEvent::CheckForUpdates);
            }
            ClickTarget::OpenReleasePage => unsafe {
                let open = to_wide("open");
                let uri = to_wide(&self.update_url);
                ShellExecuteW(self.hwnd, pcwstr(&open), pcwstr(&uri), None, None, SW_SHOW);
            },
        }
        unsafe {
            let _ = InvalidateRect(self.hwnd, None, false);
        }
    }
}

fn mods_to_bools(mods: &[String]) -> [bool; 4] {
    let has = |k: &str| mods.iter().any(|m| m.eq_ignore_ascii_case(k));
    [has("Ctrl"), has("Alt"), has("Shift"), has("Win")]
}

unsafe fn create_dark_edit(
    parent: HWND,
    hinst: HINSTANCE,
    font: HFONT,
    id: i32,
    multiline: bool,
    readonly: bool,
) -> HWND {
    unsafe {
        let cls = to_wide("EDIT");
        let mut style = (WS_CHILD | WS_TABSTOP).0;
        if multiline {
            style |= (ES_MULTILINE | ES_AUTOVSCROLL) as u32 | WS_VSCROLL.0;
        } else {
            style |= ES_AUTOHSCROLL as u32;
        }
        if readonly {
            style |= ES_READONLY as u32;
        }
        let hwnd = CreateWindowExW(
            Default::default(),
            pcwstr(&cls),
            None,
            windows::Win32::UI::WindowsAndMessaging::WINDOW_STYLE(style),
            0,
            0,
            10,
            10,
            parent,
            HMENU(id as *mut _),
            hinst,
            None,
        )
        .unwrap_or_default();
        SendMessageW(hwnd, WM_SETFONT, WPARAM(font.0 as usize), LPARAM(1));
        hwnd
    }
}

unsafe fn set_edit_text(hwnd: HWND, text: &str) {
    unsafe {
        let w = to_wide(text);
        let _ = SetWindowTextW(hwnd, pcwstr(&w));
    }
}

unsafe fn get_edit_text(hwnd: HWND) -> String {
    unsafe {
        let len = GetWindowTextLengthW(hwnd);
        if len <= 0 {
            return String::new();
        }
        let mut buf = vec![0u16; (len + 1) as usize];
        let n = GetWindowTextW(hwnd, &mut buf);
        String::from_utf16_lossy(&buf[..n as usize])
    }
}

unsafe fn layout_native_edits(st: &mut WindowState) {
    unsafe {
        let mut cr = RECT::default();
        let _ = GetClientRect(st.hwnd, &mut cr);
        let cw = (cr.right - cr.left).max(600);
        let ch = (cr.bottom - cr.top).max(400);
        let s = st.dpi;
        let px = |v: f32| (v * s).round() as i32;

        let rail_w = px(242.0);
        let content_x = rail_w + px(28.0);
        let content_w = (cw - rail_w - px(56.0)).max(px(320.0));
        let card_top = px(106.0);

        // Hide all edits first
        for e in [
            st.edit_doubletap,
            st.edit_hotwords,
            st.edit_search,
            st.edit_transcript,
            st.edit_md_path,
            st.edit_macros,
        ] {
            let _ = ShowWindow(e, SW_HIDE);
        }

        match st.page {
            NavPage::General => {
                let inner_x = content_x + px(24.0);
                let main_y = card_top + px(82.0) + px(14.0);
                let x = inner_x + px(176.0);
                let y = main_y + px(278.0);
                let _ = MoveWindow(st.edit_doubletap, x, y, px(84.0), px(26.0), true);
                let _ = ShowWindow(st.edit_doubletap, SW_SHOW);
            }
            NavPage::NotesMacros => {
                let split_h = (ch - card_top - px(44.0)).max(px(300.0));
                let left_w = ((content_w as f32) * 0.46).round() as i32;
                let right_x = content_x + left_w + px(16.0);
                let right_w = (content_w - left_w - px(16.0)).max(px(220.0));

                // Left card bottom: optional Obsidian/Markdown path input
                let md_y = card_top + split_h - px(90.0);
                let _ = MoveWindow(
                    st.edit_md_path,
                    content_x + px(20.0),
                    md_y + px(24.0),
                    (left_w - px(40.0)).max(px(120.0)),
                    px(24.0),
                    true,
                );
                let _ = ShowWindow(st.edit_md_path, SW_SHOW);

                // Right card: Voice Macros multiline editor
                let macros_h = (split_h - px(188.0)).max(px(120.0));
                let _ = MoveWindow(
                    st.edit_macros,
                    right_x + px(20.0),
                    card_top + px(92.0),
                    (right_w - px(40.0)).max(px(140.0)),
                    macros_h,
                    true,
                );
                let _ = ShowWindow(st.edit_macros, SW_SHOW);
            }
            NavPage::Model => {
                let x = content_x + px(24.0);
                let hw_y = match st.draft_cleanup {
                    CleanupModel::S1Mini => card_top + px(374.0),
                    CleanupModel::Sotto350m => card_top + px(286.0),
                    CleanupModel::Off => card_top + px(252.0),
                };
                let y = hw_y + px(48.0);
                let w = (content_w - px(48.0)).max(px(200.0));
                let _ = MoveWindow(st.edit_hotwords, x, y, w, px(68.0), true);
                let _ = ShowWindow(st.edit_hotwords, SW_SHOW);
            }
            NavPage::History => {
                let fail_w = px(106.0);
                let clear_w = px(118.0);
                let search_w = (content_w - fail_w - clear_w - px(20.0)).max(px(120.0));
                let _ = MoveWindow(st.edit_search, content_x + px(12.0), card_top + px(8.0), (search_w - px(24.0)).max(px(80.0)), px(24.0), true);
                let _ = ShowWindow(st.edit_search, SW_SHOW);

                let split_y = card_top + px(54.0);
                let split_h = (ch - split_y - px(44.0)).max(px(200.0));
                let left_w = ((content_w as f32) * 0.42).round() as i32;
                let right_x = content_x + left_w + px(16.0);
                let right_w = (content_w - left_w - px(16.0)).max(px(220.0));
                let text_h = (split_h - px(198.0)).max(px(90.0));
                let _ = MoveWindow(
                    st.edit_transcript,
                    right_x + px(22.0),
                    split_y + px(70.0),
                    (right_w - px(44.0)).max(px(120.0)),
                    text_h,
                    true,
                );
                let _ = ShowWindow(st.edit_transcript, SW_SHOW);
            }
            _ => {}
        }
    }
}

unsafe fn paint_main_window(st: &mut WindowState, hdc: HDC) {
    unsafe {
        let mut cr = RECT::default();
        let _ = GetClientRect(st.hwnd, &mut cr);
        let w = (cr.right - cr.left).max(1);
        let h = (cr.bottom - cr.top).max(1);

        let mem_dc = CreateCompatibleDC(hdc);
        let bmi = BITMAPINFO {
            bmiHeader: BITMAPINFOHEADER {
                biSize: std::mem::size_of::<BITMAPINFOHEADER>() as u32,
                biWidth: w,
                biHeight: -h,
                biPlanes: 1,
                biBitCount: 32,
                biCompression: BI_RGB.0,
                ..Default::default()
            },
            ..Default::default()
        };
        let mut bits: *mut core::ffi::c_void = ptr::null_mut();
        let Ok(hbmp) = CreateDIBSection(mem_dc, &bmi, DIB_RGB_COLORS, &mut bits, None, 0) else {
            let _ = DeleteDC(mem_dc);
            return;
        };
        let old_bmp = SelectObject(mem_dc, hbmp);
        let pixels = std::slice::from_raw_parts_mut(bits as *mut u32, (w * h) as usize);

        // Obsidian Canvas (#0E0E11)
        let canvas_px = pack_rgb(0x0E, 0x0E, 0x11);
        pixels.fill(canvas_px);
        st.hit_boxes.clear();

        let s = st.dpi;
        let px = |v: f32| (v * s).round() as i32;
        let rail_w = px(242.0);

        // Left Navigation Rail (#101014) + right 1px border (#26262E)
        fill_rect(pixels, w, h, 0, 0, rail_w, h, (0x10, 0x10, 0x14));
        fill_rect(pixels, w, h, rail_w - 1, 0, 1, h, (0x24, 0x24, 0x2B));

        // Brand Logo Box (34x34 rounded #20202A with 5 warm-ember waveform bars)
        let logo_x = px(20.0);
        let logo_y = px(26.0);
        let logo_sz = px(34.0);
        draw_round_card(
            pixels,
            w,
            h,
            logo_x,
            logo_y,
            logo_sz,
            logo_sz,
            9.0 * s,
            (0x20, 0x20, 0x2A),
            (0x36, 0x36, 0x42),
        );
        let bar_specs: [(f32, f32, f32, (u8, u8, u8)); 5] = [
            (9.0, 14.5, 5.0, (0xFF, 0x6B, 0x3D)),
            (12.9, 12.0, 10.0, (0xFF, 0x6B, 0x3D)),
            (16.8, 9.5, 15.0, (0xFF, 0x85, 0x4F)),
            (20.7, 13.0, 8.0, (0xFF, 0x6B, 0x3D)),
            (24.6, 15.0, 4.0, (0xFF, 0x6B, 0x3D)),
        ];
        for (bx, by, bh, col) in bar_specs {
            fill_rect(
                pixels,
                w,
                h,
                logo_x + px(bx),
                logo_y + px(by),
                px(2.4).max(2),
                px(bh),
                col,
            );
        }

        let mut text_ops: Vec<TextOp> = Vec::new();
        text_ops.push(TextOp::new(
            RECT {
                left: logo_x + logo_sz + px(12.0),
                top: logo_y - px(2.0),
                right: rail_w - px(10.0),
                bottom: logo_y + px(20.0),
            },
            "FlowLocal",
            "Segoe UI",
            px(16.0),
            FW_SEMIBOLD.0 as i32,
            rgb(0xF2, 0xF0, 0xEC),
            DT_LEFT | DT_VCENTER | DT_SINGLELINE,
        ));
        text_ops.push(TextOp::new(
            RECT {
                left: logo_x + logo_sz + px(12.0),
                top: logo_y + px(18.0),
                right: rail_w - px(10.0),
                bottom: logo_y + px(34.0),
            },
            "Your voice. Your workspace.",
            "Segoe UI",
            px(11.5),
            FW_NORMAL.0 as i32,
            rgb(0xA8, 0xA4, 0x9C),
            DT_LEFT | DT_VCENTER | DT_SINGLELINE,
        ));

        // Nav items
        let mut nav_y = px(84.0);
        for (page, title, _, glyph) in NAV_ITEMS {
            let item_rect = RECT {
                left: px(12.0),
                top: nav_y,
                right: rail_w - px(12.0),
                bottom: nav_y + px(35.0),
            };
            let selected = st.page == page;
            let hovered = st.hover == Some(ClickTarget::Nav(page));
            if selected {
                draw_round_card(
                    pixels,
                    w,
                    h,
                    item_rect.left,
                    item_rect.top,
                    item_rect.right - item_rect.left,
                    item_rect.bottom - item_rect.top,
                    8.0 * s,
                    (0x23, 0x23, 0x2B),
                    (0x23, 0x23, 0x2B),
                );
                // Warm ember active indicator pill on left edge
                fill_rect(
                    pixels,
                    w,
                    h,
                    item_rect.left,
                    item_rect.top + px(10.0),
                    px(3.0).max(3),
                    px(18.0),
                    (0xFF, 0x6B, 0x3D),
                );
            } else if hovered {
                draw_round_card(
                    pixels,
                    w,
                    h,
                    item_rect.left,
                    item_rect.top,
                    item_rect.right - item_rect.left,
                    item_rect.bottom - item_rect.top,
                    8.0 * s,
                    (0x1A, 0x1A, 0x21),
                    (0x1A, 0x1A, 0x21),
                );
            }

            let fg = if selected || hovered {
                rgb(0xF2, 0xF0, 0xEC)
            } else {
                rgb(0xA8, 0xA4, 0x9C)
            };
            text_ops.push(TextOp::new(
                RECT {
                    left: item_rect.left + px(12.0),
                    top: item_rect.top,
                    right: item_rect.left + px(36.0),
                    bottom: item_rect.bottom,
                },
                glyph,
                "Segoe Fluent Icons",
                px(14.0),
                FW_NORMAL.0 as i32,
                if selected { rgb(0xFF, 0x85, 0x4F) } else { fg },
                DT_LEFT | DT_VCENTER | DT_SINGLELINE,
            ));
            text_ops.push(TextOp::new(
                RECT {
                    left: item_rect.left + px(40.0),
                    top: item_rect.top,
                    right: item_rect.right - px(8.0),
                    bottom: item_rect.bottom,
                },
                title,
                "Segoe UI",
                px(13.5),
                FW_MEDIUM.0 as i32,
                fg,
                DT_LEFT | DT_VCENTER | DT_SINGLELINE,
            ));
            st.hit_boxes.push(HitBox {
                rect: item_rect,
                target: ClickTarget::Nav(page),
            });
            nav_y += px(38.0);
        }

        // Bottom nav version
        let nav_ver = format!("v{CURRENT_VERSION} · Peel + CPU SLM");
        text_ops.push(TextOp::new(
            RECT {
                left: px(24.0),
                top: h - px(34.0),
                right: rail_w - px(16.0),
                bottom: h - px(14.0),
            },
            &nav_ver,
            "Segoe UI",
            px(12.0),
            FW_NORMAL.0 as i32,
            rgb(0x70, 0x6C, 0x66),
            DT_LEFT | DT_VCENTER | DT_SINGLELINE,
        ));

        // Page Header
        let (_, page_title, page_sub, _) = NAV_ITEMS
            .iter()
            .find(|(p, _, _, _)| *p == st.page)
            .copied()
            .unwrap_or(NAV_ITEMS[0]);
        let content_x = rail_w + px(28.0);
        let content_w = (w - rail_w - px(56.0)).max(px(320.0));

        text_ops.push(TextOp::new(
            RECT {
                left: content_x,
                top: px(24.0),
                right: content_x + content_w,
                bottom: px(60.0),
            },
            page_title,
            "Segoe UI",
            px(26.0),
            FW_SEMIBOLD.0 as i32,
            rgb(0xF4, 0xF1, 0xEB),
            DT_LEFT | DT_VCENTER | DT_SINGLELINE,
        ));
        text_ops.push(TextOp::new(
            RECT {
                left: content_x,
                top: px(62.0),
                right: content_x + content_w,
                bottom: px(84.0),
            },
            page_sub,
            "Segoe UI",
            px(13.0),
            FW_NORMAL.0 as i32,
            rgb(0xBE, 0xB9, 0xB0),
            DT_LEFT | DT_VCENTER | DT_SINGLELINE,
        ));

        let card_top = px(106.0);
        match st.page {
            NavPage::General => {
                // Top 4 Insights / Words KPI cards
                let gap = px(12.0);
                let kpi_w = (content_w - gap * 3) / 4;
                let kpi_h = px(82.0);
                let wpm_str = if st.stats.avg_wpm > 0 {
                    format!("{} WPM", st.stats.avg_wpm)
                } else {
                    "—".to_string()
                };
                let lat_str = if st.stats.avg_infer_ms > 0 {
                    format!("{} ms", st.stats.avg_infer_ms)
                } else {
                    "—".to_string()
                };
                let kpis = [
                    (
                        "WORDS DICTATED",
                        st.stats.total_words.to_string(),
                        format!("{} today", st.stats.today_words),
                    ),
                    (
                        "DICTATIONS",
                        st.stats.total_dictations.to_string(),
                        format!("{:.1} min spoken", st.stats.total_audio_ms as f64 / 60_000.0),
                    ),
                    (
                        "SPEAKING PACE",
                        wpm_str,
                        "average across clips".to_string(),
                    ),
                    (
                        "AVG LATENCY",
                        lat_str,
                        format!("Peel + {}", st.settings.cleanup_model.short_label()),
                    ),
                ];
                for (i, (label, val, sub)) in kpis.iter().enumerate() {
                    let kx = content_x + (i as i32) * (kpi_w + gap);
                    draw_round_card(
                        pixels, w, h, kx, card_top, kpi_w, kpi_h, 10.0 * s,
                        (0x19, 0x19, 0x1F), (0x34, 0x34, 0x3D),
                    );
                    text_ops.push(TextOp::new(
                        RECT { left: kx + px(14.0), top: card_top + px(10.0), right: kx + kpi_w - px(10.0), bottom: card_top + px(24.0) },
                        label,
                        "Segoe UI", px(10.0), FW_SEMIBOLD.0 as i32, rgb(0xA8, 0xA4, 0x9C), DT_LEFT | DT_SINGLELINE,
                    ));
                    text_ops.push(TextOp::new(
                        RECT { left: kx + px(14.0), top: card_top + px(27.0), right: kx + kpi_w - px(10.0), bottom: card_top + px(56.0) },
                        val,
                        "Segoe UI", px(21.0), FW_SEMIBOLD.0 as i32,
                        if i == 0 { rgb(0xFF, 0xB1, 0x8C) } else { rgb(0xF4, 0xF1, 0xEB) },
                        DT_LEFT | DT_SINGLELINE | DT_END_ELLIPSIS,
                    ));
                    text_ops.push(TextOp::new(
                        RECT { left: kx + px(14.0), top: card_top + px(58.0), right: kx + kpi_w - px(10.0), bottom: card_top + px(76.0) },
                        sub,
                        "Segoe UI", px(11.0), FW_NORMAL.0 as i32, rgb(0x8E, 0x8A, 0x82), DT_LEFT | DT_SINGLELINE | DT_END_ELLIPSIS,
                    ));
                }

                // Main Get Started card below KPIs
                let main_y = card_top + kpi_h + px(14.0);
                let card_h = px(382.0);
                draw_round_card(
                    pixels, w, h, content_x, main_y, content_w, card_h, 10.0 * s,
                    (0x19, 0x19, 0x1F), (0x34, 0x34, 0x3D),
                );
                let inner_x = content_x + px(24.0);
                let inner_w = content_w - px(48.0);

                text_ops.push(TextOp::new(
                    RECT { left: inner_x, top: main_y + px(20.0), right: inner_x + inner_w, bottom: main_y + px(44.0) },
                    "Speak anywhere. Keep your words here.",
                    "Segoe UI", px(17.0), FW_SEMIBOLD.0 as i32, rgb(0xF4, 0xF1, 0xEB), DT_LEFT | DT_SINGLELINE,
                ));
                text_ops.push(TextOp::new(
                    RECT { left: inner_x, top: main_y + px(46.0), right: inner_x + inner_w, bottom: main_y + px(86.0) },
                    "Focus a text field in any app, hold your shortcut, and speak. Release to insert clean text. Runs 100% locally on your CPU.",
                    "Segoe UI", px(13.0), FW_NORMAL.0 as i32, rgb(0xBE, 0xB9, 0xB0), DT_LEFT | DT_WORDBREAK,
                ));

                // Shortcut Hero Box (#252329)
                let hero_y = main_y + px(96.0);
                draw_round_card(
                    pixels, w, h, inner_x, hero_y, inner_w, px(92.0), 8.0 * s,
                    (0x25, 0x23, 0x29), (0x3A, 0x36, 0x42),
                );
                text_ops.push(TextOp::new(
                    RECT { left: inner_x + px(16.0), top: hero_y + px(12.0), right: inner_x + inner_w - px(16.0), bottom: hero_y + px(28.0) },
                    "YOUR RECORDING SHORTCUT",
                    "Segoe UI", px(11.0), FW_SEMIBOLD.0 as i32, rgb(0xBE, 0xB9, 0xB0), DT_LEFT | DT_SINGLELINE,
                ));
                let chord = st.settings.shortcut_modifiers.join(" + ");
                text_ops.push(TextOp::new(
                    RECT { left: inner_x + px(16.0), top: hero_y + px(30.0), right: inner_x + inner_w - px(16.0), bottom: hero_y + px(62.0) },
                    &chord,
                    "Segoe UI", px(24.0), FW_SEMIBOLD.0 as i32, rgb(0xFF, 0xB1, 0x8C), DT_LEFT | DT_SINGLELINE,
                ));
                let hero_sub = format!(
                    "Hold to talk · release to insert · Escape to cancel · Active: {} + {}",
                    st.settings.model_variant.label(),
                    st.settings.cleanup_model.label()
                );
                text_ops.push(TextOp::new(
                    RECT { left: inner_x + px(16.0), top: hero_y + px(64.0), right: inner_x + inner_w - px(16.0), bottom: hero_y + px(84.0) },
                    &hero_sub,
                    "Segoe UI", px(12.0), FW_NORMAL.0 as i32, rgb(0xA8, 0xA4, 0x9C), DT_LEFT | DT_SINGLELINE | DT_END_ELLIPSIS,
                ));

                // Hands-free section (stacked rows so it never overlaps at any window width)
                text_ops.push(TextOp::new(
                    RECT { left: inner_x, top: main_y + px(208.0), right: inner_x + inner_w, bottom: main_y + px(232.0) },
                    "Hands-free recording",
                    "Segoe UI", px(16.0), FW_SEMIBOLD.0 as i32, rgb(0xF4, 0xF1, 0xEB), DT_LEFT | DT_SINGLELINE,
                ));
                draw_checkbox(
                    pixels, w, h, &mut text_ops, &mut st.hit_boxes, s,
                    inner_x, main_y + px(242.0),
                    "Hands-free double-tap recording",
                    st.draft_hands_free,
                    st.hover == Some(ClickTarget::ToggleHandsFree),
                    ClickTarget::ToggleHandsFree,
                );
                text_ops.push(TextOp::new(
                    RECT { left: inner_x, top: main_y + px(276.0), right: inner_x + px(170.0), bottom: main_y + px(306.0) },
                    "Double-tap window (ms):",
                    "Segoe UI", px(13.0), FW_NORMAL.0 as i32, rgb(0xBE, 0xB9, 0xB0), DT_LEFT | DT_VCENTER | DT_SINGLELINE,
                ));
                draw_round_card(
                    pixels, w, h,
                    inner_x + px(174.0), main_y + px(276.0), px(88.0), px(30.0), 6.0 * s,
                    (0x23, 0x23, 0x29), (0x3D, 0x3D, 0x48),
                );

                // Save button + status
                let btn_r = RECT {
                    left: inner_x,
                    top: main_y + px(324.0),
                    right: inner_x + px(130.0),
                    bottom: main_y + px(360.0),
                };
                draw_button(
                    pixels, w, h, &mut text_ops, &mut st.hit_boxes, s,
                    btn_r, "Save general", true,
                    st.hover == Some(ClickTarget::SaveGeneral),
                    ClickTarget::SaveGeneral,
                );
                text_ops.push(TextOp::new(
                    RECT { left: btn_r.right + px(16.0), top: btn_r.top, right: inner_x + inner_w, bottom: btn_r.bottom },
                    &st.feedback_msg,
                    "Segoe UI", px(12.5), FW_NORMAL.0 as i32, rgb(0xA8, 0xA4, 0x9C), DT_LEFT | DT_VCENTER | DT_SINGLELINE | DT_END_ELLIPSIS,
                ));
            }
            NavPage::Shortcuts => {
                let card_h = px(230.0);
                draw_round_card(
                    pixels, w, h, content_x, card_top, content_w, card_h, 10.0 * s,
                    (0x19, 0x19, 0x1F), (0x34, 0x34, 0x3D),
                );
                let inner_x = content_x + px(24.0);
                let inner_w = content_w - px(48.0);
                text_ops.push(TextOp::new(
                    RECT { left: inner_x, top: card_top + px(22.0), right: inner_x + inner_w, bottom: card_top + px(46.0) },
                    "Push-to-talk chord",
                    "Segoe UI", px(17.0), FW_SEMIBOLD.0 as i32, rgb(0xF4, 0xF1, 0xEB), DT_LEFT | DT_SINGLELINE,
                ));
                text_ops.push(TextOp::new(
                    RECT { left: inner_x, top: card_top + px(50.0), right: inner_x + inner_w, bottom: card_top + px(88.0) },
                    "Hold every checked modifier together to dictate. Left and right variants are equivalent. Escape cancels while recording.",
                    "Segoe UI", px(13.0), FW_NORMAL.0 as i32, rgb(0xBE, 0xB9, 0xB0), DT_LEFT | DT_WORDBREAK,
                ));

                let mod_labels = ["Ctrl", "Alt", "Shift", "Win"];
                for (i, label) in mod_labels.iter().enumerate() {
                    draw_checkbox(
                        pixels, w, h, &mut text_ops, &mut st.hit_boxes, s,
                        inner_x + px(i as f32 * 104.0), card_top + px(104.0),
                        label,
                        st.draft_mods[i],
                        st.hover == Some(ClickTarget::ToggleModifier(i)),
                        ClickTarget::ToggleModifier(i),
                    );
                }

                let apply_r = RECT {
                    left: inner_x,
                    top: card_top + px(152.0),
                    right: inner_x + px(138.0),
                    bottom: card_top + px(188.0),
                };
                draw_button(
                    pixels, w, h, &mut text_ops, &mut st.hit_boxes, s,
                    apply_r, "Apply shortcut", true,
                    st.hover == Some(ClickTarget::ApplyShortcut),
                    ClickTarget::ApplyShortcut,
                );
                let reset_r = RECT {
                    left: apply_r.right + px(10.0),
                    top: apply_r.top,
                    right: apply_r.right + px(164.0),
                    bottom: apply_r.bottom,
                };
                draw_button(
                    pixels, w, h, &mut text_ops, &mut st.hit_boxes, s,
                    reset_r, "Reset to Ctrl + Win", false,
                    st.hover == Some(ClickTarget::ResetShortcut),
                    ClickTarget::ResetShortcut,
                );
                text_ops.push(TextOp::new(
                    RECT { left: inner_x, top: card_top + px(198.0), right: inner_x + inner_w, bottom: card_top + px(218.0) },
                    &st.feedback_msg,
                    "Segoe UI", px(12.5), FW_NORMAL.0 as i32, rgb(0xA8, 0xA4, 0x9C), DT_LEFT | DT_SINGLELINE,
                ));
            }
            NavPage::Microphone => {
                let list_h = (st.mic_names.len().clamp(1, 4) as i32) * px(36.0);
                let card_h = px(158.0) + list_h;
                draw_round_card(
                    pixels, w, h, content_x, card_top, content_w, card_h, 10.0 * s,
                    (0x19, 0x19, 0x1F), (0x34, 0x34, 0x3D),
                );
                let inner_x = content_x + px(24.0);
                let inner_w = content_w - px(48.0);
                text_ops.push(TextOp::new(
                    RECT { left: inner_x, top: card_top + px(16.0), right: inner_x + inner_w, bottom: card_top + px(38.0) },
                    "Recording input",
                    "Segoe UI", px(16.0), FW_SEMIBOLD.0 as i32, rgb(0xF4, 0xF1, 0xEB), DT_LEFT | DT_SINGLELINE,
                ));
                draw_checkbox(
                    pixels, w, h, &mut text_ops, &mut st.hit_boxes, s,
                    inner_x, card_top + px(48.0),
                    "Follow the Windows default input device",
                    st.draft_follow_default_mic,
                    st.hover == Some(ClickTarget::ToggleFollowDefaultMic),
                    ClickTarget::ToggleFollowDefaultMic,
                );

                let mut row_y = card_top + px(82.0);
                if st.mic_names.is_empty() {
                    text_ops.push(TextOp::new(
                        RECT { left: inner_x, top: row_y, right: inner_x + inner_w, bottom: row_y + px(28.0) },
                        "No active recording devices found.",
                        "Segoe UI", px(13.0), FW_NORMAL.0 as i32, rgb(0xA8, 0xA4, 0x9C), DT_LEFT | DT_VCENTER | DT_SINGLELINE,
                    ));
                    row_y += px(36.0);
                } else {
                    for (idx, name) in st.mic_names.iter().take(4).enumerate() {
                        let r = RECT {
                            left: inner_x,
                            top: row_y,
                            right: inner_x + inner_w,
                            bottom: row_y + px(30.0),
                        };
                        let selected = !st.draft_follow_default_mic && st.draft_mic.as_deref() == Some(name.as_str());
                        let hovered = st.hover == Some(ClickTarget::SelectMic(idx));
                        draw_round_card(
                            pixels, w, h, r.left, r.top, r.right - r.left, r.bottom - r.top, 7.0 * s,
                            if selected { (0x29, 0x22, 0x24) } else if hovered { (0x24, 0x24, 0x2C) } else { (0x20, 0x20, 0x26) },
                            if selected { (0xFF, 0x6B, 0x3D) } else { (0x32, 0x32, 0x3B) },
                        );
                        text_ops.push(TextOp::new(
                            RECT { left: r.left + px(14.0), top: r.top, right: r.right - px(14.0), bottom: r.bottom },
                            name,
                            "Segoe UI", px(12.5), FW_NORMAL.0 as i32,
                            if selected { rgb(0xFF, 0xB1, 0x8C) } else { rgb(0xF2, 0xF0, 0xEC) },
                            DT_LEFT | DT_VCENTER | DT_SINGLELINE | DT_END_ELLIPSIS,
                        ));
                        st.hit_boxes.push(HitBox { rect: r, target: ClickTarget::SelectMic(idx) });
                        row_y += px(36.0);
                    }
                }

                let ref_r = RECT { left: inner_x, top: row_y + px(6.0), right: inner_x + px(138.0), bottom: row_y + px(38.0) };
                draw_button(
                    pixels, w, h, &mut text_ops, &mut st.hit_boxes, s,
                    ref_r, "Refresh devices", false,
                    st.hover == Some(ClickTarget::RefreshMics),
                    ClickTarget::RefreshMics,
                );
                let snd_r = RECT { left: ref_r.right + px(10.0), top: ref_r.top, right: ref_r.right + px(216.0), bottom: ref_r.bottom };
                draw_button(
                    pixels, w, h, &mut text_ops, &mut st.hit_boxes, s,
                    snd_r, "Open Windows sound settings", false,
                    st.hover == Some(ClickTarget::OpenSoundSettings),
                    ClickTarget::OpenSoundSettings,
                );

                let private = st.draft_voice_isolation == VoiceIsolationMode::PrivateWhisper;
                // Card 2: Voice isolation
                let w_top = card_top + card_h + px(12.0);
                let w_h = px(286.0);
                draw_round_card(
                    pixels, w, h, content_x, w_top, content_w, w_h, 10.0 * s,
                    (0x19, 0x19, 0x1F), (0x34, 0x34, 0x3D),
                );
                text_ops.push(TextOp::new(
                    RECT { left: inner_x, top: w_top + px(16.0), right: inner_x + inner_w, bottom: w_top + px(38.0) },
                    "Voice isolation",
                    "Segoe UI", px(16.0), FW_SEMIBOLD.0 as i32, rgb(0xF4, 0xF1, 0xEB), DT_LEFT | DT_SINGLELINE,
                ));
                text_ops.push(TextOp::new(
                    RECT { left: inner_x, top: w_top + px(38.0), right: inner_x + inner_w, bottom: w_top + px(72.0) },
                    if private {
                        "English only. Whisper without voicing for six seconds in a quiet room. Avoid competing voices. Live captions and spoken send are off."
                    } else { "Use Office for soft speech or Private Whisper for unvoiced English. Each uses its own recording. Enroll in a quiet room." },
                    "Segoe UI", px(12.0), FW_NORMAL.0 as i32, rgb(0xBE, 0xB9, 0xB0), DT_LEFT | DT_WORDBREAK,
                ));

                let chip_gap = px(10.0);
                let chip_w = (inner_w - chip_gap * 3) / 4;
                let chip_y = w_top + px(78.0);
                for (i, (mode, lbl)) in [
                    (VoiceIsolationMode::DpdfNet2, "Noise only"),
                    (VoiceIsolationMode::VoxLock, "Office"),
                    (VoiceIsolationMode::PrivateWhisper, "Private Whisper"),
                    (VoiceIsolationMode::Off, "Off (Raw mic)"),
                ]
                .into_iter()
                .enumerate()
                {
                    let cx = inner_x + (i as i32) * (chip_w + chip_gap);
                    let r = RECT {
                        left: cx,
                        top: chip_y,
                        right: cx + chip_w,
                        bottom: chip_y + px(32.0),
                    };
                    draw_chip(
                        pixels, w, h, &mut text_ops, &mut st.hit_boxes, s,
                        r, lbl, st.draft_voice_isolation == mode,
                        st.hover == Some(ClickTarget::SelectVoiceIsolation(mode)),
                        ClickTarget::SelectVoiceIsolation(mode),
                    );
                }

                draw_checkbox(
                    pixels, w, h, &mut text_ops, &mut st.hit_boxes, s,
                    inner_x, chip_y + px(42.0),
                    "Boost soft speech in Office and Noise only (Whisper adjusts gain automatically)",
                    st.draft_soft_voice_boost,
                    st.hover == Some(ClickTarget::ToggleSoftVoiceBoost),
                    ClickTarget::ToggleSoftVoiceBoost,
                );
                draw_checkbox(
                    pixels, w, h, &mut text_ops, &mut st.hit_boxes, s,
                    inner_x, chip_y + px(72.0),
                    "Bypass Windows mic processing (WASAPI RAW — leave off for laptop array mics)",
                    st.draft_whisper_raw_mic,
                    st.hover == Some(ClickTarget::ToggleWhisperRawMic),
                    ClickTarget::ToggleWhisperRawMic,
                );

                // The active mode selects an independent enrollment file.
                let enroll_y = chip_y + px(108.0);
                let profile_status = match voice_profile_duration_secs(&st.draft_voice_isolation.profile_path()) {
                    Some(secs) if private => format!("Whisper profile saved ({secs:.1}s). Office enrollment is separate."),
                    None if private => "Enroll a whisper below. Your Office profile will stay unchanged.".to_string(),
                    Some(secs) => format!(
                        "Voice profile saved ({secs:.1}s). Re-enroll if you switch microphones."
                    ),
                    None => "To use Office, enroll with six seconds of soft speech.".to_string(),
                };
                text_ops.push(TextOp::new(
                    RECT { left: inner_x, top: enroll_y, right: inner_x + inner_w, bottom: enroll_y + px(20.0) },
                    &profile_status,
                    "Segoe UI", px(12.0), FW_MEDIUM.0 as i32,
                    if voice_profile_duration_secs(&st.draft_voice_isolation.profile_path()).is_some() {
                        rgb(0x6B, 0xDF, 0xD2)
                    } else {
                        rgb(0xFF, 0xB1, 0x8C)
                    },
                    DT_LEFT | DT_SINGLELINE | DT_END_ELLIPSIS,
                ));

                let enroll_btn = RECT {
                    left: inner_x,
                    top: enroll_y + px(26.0),
                    right: inner_x + px(176.0),
                    bottom: enroll_y + px(60.0),
                };
                draw_button(
                    pixels, w, h, &mut text_ops, &mut st.hit_boxes, s,
                    enroll_btn, if private { "Enroll whisper (6s)" } else { "Enroll my voice (6s)" }, true,
                    st.hover == Some(ClickTarget::EnrollVoice),
                    ClickTarget::EnrollVoice,
                );
                let clear_btn = RECT {
                    left: enroll_btn.right + px(10.0),
                    top: enroll_btn.top,
                    right: enroll_btn.right + px(130.0),
                    bottom: enroll_btn.bottom,
                };
                draw_button(
                    pixels, w, h, &mut text_ops, &mut st.hit_boxes, s,
                    clear_btn, "Clear profile", false,
                    st.hover == Some(ClickTarget::ClearVoiceProfile),
                    ClickTarget::ClearVoiceProfile,
                );

                text_ops.push(TextOp::new(
                    RECT { left: clear_btn.right + px(14.0), top: enroll_btn.top, right: inner_x + inner_w, bottom: enroll_btn.bottom },
                    &st.feedback_msg,
                    "Segoe UI", px(12.0), FW_NORMAL.0 as i32, rgb(0xA8, 0xA4, 0x9C), DT_LEFT | DT_VCENTER | DT_SINGLELINE | DT_END_ELLIPSIS,
                ));
            }
            NavPage::Model => {
                let show_s1_opts = st.draft_cleanup == CleanupModel::S1Mini;
                let hw_y = match st.draft_cleanup {
                    CleanupModel::S1Mini => card_top + px(374.0),
                    CleanupModel::Sotto350m => card_top + px(286.0),
                    CleanupModel::Off => card_top + px(252.0),
                };
                let card_h = (hw_y - card_top) + px(182.0);
                draw_round_card(
                    pixels, w, h, content_x, card_top, content_w, card_h, 10.0 * s,
                    (0x19, 0x19, 0x1F), (0x34, 0x34, 0x3D),
                );
                let inner_x = content_x + px(24.0);
                let inner_w = content_w - px(48.0);

                // Stage 1: Speech Recognition (Peel English + Whisper Multilingual)
                text_ops.push(TextOp::new(
                    RECT { left: inner_x, top: card_top + px(18.0), right: inner_x + inner_w, bottom: card_top + px(40.0) },
                    "1. Speech recognition (100% local CPU)",
                    "Segoe UI", px(15.5), FW_SEMIBOLD.0 as i32, rgb(0xF4, 0xF1, 0xEB), DT_LEFT | DT_SINGLELINE,
                ));

                let asr_gap = px(8.0);
                let asr_q = (inner_w - asr_gap * 3) / 4;
                let asr_opts = [
                    (
                        ModelVariant::ParakeetTdtV3,
                        "Parakeet v3 (640 MB)",
                        "Larger English model",
                        inner_x,
                    ),
                    (
                        ModelVariant::Int8_71Mb,
                        "Peel 71 MB (EN)",
                        "Light · ~0.18s · hotwords",
                        inner_x + (asr_q + asr_gap),
                    ),
                    (
                        ModelVariant::Int4_46Mb,
                        "Peel 46 MB (EN)",
                        "Tiny · 6.83% WER · hotwords",
                        inner_x + (asr_q + asr_gap) * 2,
                    ),
                    (
                        ModelVariant::WhisperBaseMulti,
                        "Whisper Base (99)",
                        "161 MB · Hindi & Hinglish",
                        inner_x + (asr_q + asr_gap) * 3,
                    ),
                ];
                for (variant, title, desc, ox) in asr_opts {
                    let r = RECT {
                        left: ox,
                        top: card_top + px(46.0),
                        right: ox + asr_q,
                        bottom: card_top + px(102.0),
                    };
                    let selected = st.draft_model == variant;
                    let hovered = st.hover == Some(ClickTarget::SelectModel(variant));
                    draw_round_card(
                        pixels, w, h, r.left, r.top, r.right - r.left, r.bottom - r.top, 8.0 * s,
                        if selected { (0x29, 0x22, 0x24) } else if hovered { (0x24, 0x24, 0x2C) } else { (0x20, 0x20, 0x26) },
                        if selected { (0xFF, 0x6B, 0x3D) } else { (0x34, 0x34, 0x3D) },
                    );
                    text_ops.push(TextOp::new(
                        RECT { left: r.left + px(12.0), top: r.top + px(9.0), right: r.right - px(10.0), bottom: r.top + px(29.0) },
                        title,
                        "Segoe UI", px(13.0), FW_SEMIBOLD.0 as i32,
                        if selected { rgb(0xFF, 0xB1, 0x8C) } else { rgb(0xF4, 0xF1, 0xEB) },
                        DT_LEFT | DT_SINGLELINE | DT_END_ELLIPSIS,
                    ));
                    text_ops.push(TextOp::new(
                        RECT { left: r.left + px(12.0), top: r.top + px(31.0), right: r.right - px(10.0), bottom: r.bottom - px(6.0) },
                        desc,
                        "Segoe UI", px(11.5), FW_NORMAL.0 as i32, rgb(0xA8, 0xA4, 0x9C),
                        DT_LEFT | DT_SINGLELINE | DT_END_ELLIPSIS,
                    ));
                    st.hit_boxes.push(HitBox { rect: r, target: ClickTarget::SelectModel(variant) });
                }

                // Stage 2: Neural CPU Speech Cleanup
                text_ops.push(TextOp::new(
                    RECT { left: inner_x, top: card_top + px(118.0), right: inner_x + inner_w, bottom: card_top + px(140.0) },
                    "2. CPU speech cleanup (llama.cpp SLM)",
                    "Segoe UI", px(15.5), FW_SEMIBOLD.0 as i32, rgb(0xF4, 0xF1, 0xEB), DT_LEFT | DT_SINGLELINE,
                ));
                text_ops.push(TextOp::new(
                    RECT { left: inner_x, top: card_top + px(141.0), right: inner_x + inner_w, bottom: card_top + px(161.0) },
                    "Removes fillers, fixes punctuation & self-corrections neurally — no deterministic rules.",
                    "Segoe UI", px(12.0), FW_NORMAL.0 as i32, rgb(0xBE, 0xB9, 0xB0), DT_LEFT | DT_SINGLELINE,
                ));

                let third_w = (inner_w - px(20.0)) / 3;
                let cleanup_opts = [
                    (
                        CleanupModel::S1Mini,
                        "\"S1-mini\" by Superwhisper",
                        "Default · 462 MB · Corrections, lists, tone",
                        inner_x,
                    ),
                    (
                        CleanupModel::Sotto350m,
                        "Sotto LFM2.5-350M",
                        "219 MB · Fastest prose cleanup",
                        inner_x + third_w + px(10.0),
                    ),
                    (
                        CleanupModel::Off,
                        "Off (Raw Peel)",
                        "0 MB · Lowest latency, ASR only",
                        inner_x + (third_w + px(10.0)) * 2,
                    ),
                ];
                for (cm, title, desc, ox) in cleanup_opts {
                    let r = RECT {
                        left: ox,
                        top: card_top + px(166.0),
                        right: ox + third_w,
                        bottom: card_top + px(230.0),
                    };
                    let selected = st.draft_cleanup == cm;
                    let hovered = st.hover == Some(ClickTarget::SelectCleanup(cm));
                    draw_round_card(
                        pixels, w, h, r.left, r.top, r.right - r.left, r.bottom - r.top, 8.0 * s,
                        if selected { (0x29, 0x22, 0x24) } else if hovered { (0x24, 0x24, 0x2C) } else { (0x20, 0x20, 0x26) },
                        if selected { (0xFF, 0x6B, 0x3D) } else { (0x34, 0x34, 0x3D) },
                    );
                    text_ops.push(TextOp::new(
                        RECT { left: r.left + px(11.0), top: r.top + px(10.0), right: r.right - px(8.0), bottom: r.top + px(30.0) },
                        title,
                        "Segoe UI", px(12.5), FW_SEMIBOLD.0 as i32,
                        if selected { rgb(0xFF, 0xB1, 0x8C) } else { rgb(0xF4, 0xF1, 0xEB) },
                        DT_LEFT | DT_SINGLELINE | DT_END_ELLIPSIS,
                    ));
                    text_ops.push(TextOp::new(
                        RECT { left: r.left + px(11.0), top: r.top + px(33.0), right: r.right - px(8.0), bottom: r.bottom - px(8.0) },
                        desc,
                        "Segoe UI", px(11.0), FW_NORMAL.0 as i32, rgb(0xA8, 0xA4, 0x9C),
                        DT_LEFT | DT_SINGLELINE | DT_END_ELLIPSIS,
                    ));
                    st.hit_boxes.push(HitBox { rect: r, target: ClickTarget::SelectCleanup(cm) });
                }

                // S1-mini control axes (Styling, Structure, Context) + required attribution
                if show_s1_opts {
                    let row1_y = card_top + px(244.0);
                    text_ops.push(TextOp::new(
                        RECT { left: inner_x, top: row1_y, right: inner_x + px(72.0), bottom: row1_y + px(26.0) },
                        "Styling:",
                        "Segoe UI", px(12.0), FW_MEDIUM.0 as i32, rgb(0xBE, 0xB9, 0xB0), DT_LEFT | DT_VCENTER | DT_SINGLELINE,
                    ));
                    let mut cx = inner_x + px(74.0);
                    for (st_val, cw) in [
                        (CleanupStyling::Casual, 70.0),
                        (CleanupStyling::SemiCasual, 96.0),
                        (CleanupStyling::SemiFormal, 98.0),
                        (CleanupStyling::Formal, 70.0),
                    ] {
                        let r = RECT { left: cx, top: row1_y, right: cx + px(cw), bottom: row1_y + px(26.0) };
                        draw_chip(
                            pixels, w, h, &mut text_ops, &mut st.hit_boxes, s, r,
                            st_val.label(),
                            st.draft_styling == st_val,
                            st.hover == Some(ClickTarget::SelectStyling(st_val)),
                            ClickTarget::SelectStyling(st_val),
                        );
                        cx = r.right + px(8.0);
                    }

                    let row2_y = card_top + px(278.0);
                    text_ops.push(TextOp::new(
                        RECT { left: inner_x, top: row2_y, right: inner_x + px(72.0), bottom: row2_y + px(26.0) },
                        "Structure:",
                        "Segoe UI", px(12.0), FW_MEDIUM.0 as i32, rgb(0xBE, 0xB9, 0xB0), DT_LEFT | DT_VCENTER | DT_SINGLELINE,
                    ));
                    let mut sx = inner_x + px(74.0);
                    for st_val in [CleanupStructure::Prose, CleanupStructure::Lists] {
                        let r = RECT { left: sx, top: row2_y, right: sx + px(68.0), bottom: row2_y + px(26.0) };
                        draw_chip(
                            pixels, w, h, &mut text_ops, &mut st.hit_boxes, s, r,
                            st_val.label(),
                            st.draft_structure == st_val,
                            st.hover == Some(ClickTarget::SelectStructure(st_val)),
                            ClickTarget::SelectStructure(st_val),
                        );
                        sx = r.right + px(8.0);
                    }

                    let ctx_lbl_x = sx + px(22.0);
                    text_ops.push(TextOp::new(
                        RECT { left: ctx_lbl_x, top: row2_y, right: ctx_lbl_x + px(62.0), bottom: row2_y + px(26.0) },
                        "Context:",
                        "Segoe UI", px(12.0), FW_MEDIUM.0 as i32, rgb(0xBE, 0xB9, 0xB0), DT_LEFT | DT_VCENTER | DT_SINGLELINE,
                    ));
                    let mut kx = ctx_lbl_x + px(64.0);
                    for ct_val in [CleanupContext::General, CleanupContext::Email] {
                        let r = RECT { left: kx, top: row2_y, right: kx + px(74.0), bottom: row2_y + px(26.0) };
                        draw_chip(
                            pixels, w, h, &mut text_ops, &mut st.hit_boxes, s, r,
                            ct_val.label(),
                            st.draft_context == ct_val,
                            st.hover == Some(ClickTarget::SelectContext(ct_val)),
                            ClickTarget::SelectContext(ct_val),
                        );
                        kx = r.right + px(8.0);
                    }

                    text_ops.push(TextOp::new(
                        RECT { left: inner_x, top: card_top + px(346.0), right: inner_x + inner_w, bottom: card_top + px(366.0) },
                        "Model attribution: \"S1-mini\" by \"Superwhisper\" (Apache-2.0)",
                        "Segoe UI", px(11.0), FW_NORMAL.0 as i32, rgb(0x88, 0x84, 0x7D), DT_LEFT | DT_SINGLELINE,
                    ));
                }

                // Auto-idle sleep row (shown whenever neural cleanup is enabled)
                if st.draft_cleanup != CleanupModel::Off {
                    let sleep_y = if show_s1_opts {
                        card_top + px(312.0)
                    } else {
                        card_top + px(244.0)
                    };
                    text_ops.push(TextOp::new(
                        RECT { left: inner_x, top: sleep_y, right: inner_x + px(72.0), bottom: sleep_y + px(26.0) },
                        "Auto-sleep:",
                        "Segoe UI", px(12.0), FW_MEDIUM.0 as i32, rgb(0xBE, 0xB9, 0xB0), DT_LEFT | DT_VCENTER | DT_SINGLELINE,
                    ));
                    let mut ix = inner_x + px(74.0);
                    for (secs, lbl, cw) in [
                        (120u64, "2 min", 62.0),
                        (300u64, "5 min", 62.0),
                        (900u64, "15 min", 68.0),
                        (0u64, "Never", 66.0),
                    ] {
                        let r = RECT { left: ix, top: sleep_y, right: ix + px(cw), bottom: sleep_y + px(26.0) };
                        draw_chip(
                            pixels, w, h, &mut text_ops, &mut st.hit_boxes, s, r,
                            lbl,
                            st.draft_cleanup_idle_secs == secs,
                            st.hover == Some(ClickTarget::SelectCleanupIdle(secs)),
                            ClickTarget::SelectCleanupIdle(secs),
                        );
                        ix = r.right + px(8.0);
                    }
                    text_ops.push(TextOp::new(
                        RECT { left: ix + px(6.0), top: sleep_y, right: inner_x + inner_w, bottom: sleep_y + px(26.0) },
                        "0 MB RAM while idle · wakes on hotkey",
                        "Segoe UI", px(11.5), FW_NORMAL.0 as i32, rgb(0x8E, 0x8A, 0x82), DT_LEFT | DT_VCENTER | DT_SINGLELINE | DT_END_ELLIPSIS,
                    ));
                }

                // Hotwords
                text_ops.push(TextOp::new(
                    RECT { left: inner_x, top: hw_y, right: inner_x + inner_w, bottom: hw_y + px(22.0) },
                    "Boosted hotwords",
                    "Segoe UI", px(15.0), FW_SEMIBOLD.0 as i32, rgb(0xF4, 0xF1, 0xEB), DT_LEFT | DT_SINGLELINE,
                ));
                text_ops.push(TextOp::new(
                    RECT { left: inner_x, top: hw_y + px(23.0), right: inner_x + inner_w, bottom: hw_y + px(42.0) },
                    "Names and technical terms passed to Peel beam search (comma or newline separated).",
                    "Segoe UI", px(12.0), FW_NORMAL.0 as i32, rgb(0xBE, 0xB9, 0xB0), DT_LEFT | DT_SINGLELINE,
                ));
                draw_round_card(
                    pixels, w, h, inner_x - px(2.0), hw_y + px(46.0), inner_w + px(4.0), px(72.0), 6.0 * s,
                    (0x23, 0x23, 0x29), (0x3D, 0x3D, 0x48),
                );

                let save_r = RECT {
                    left: inner_x,
                    top: hw_y + px(132.0),
                    right: inner_x + px(140.0),
                    bottom: hw_y + px(168.0),
                };
                draw_button(
                    pixels, w, h, &mut text_ops, &mut st.hit_boxes, s,
                    save_r, "Save & apply", true,
                    st.hover == Some(ClickTarget::SaveModel),
                    ClickTarget::SaveModel,
                );
                text_ops.push(TextOp::new(
                    RECT { left: save_r.right + px(16.0), top: save_r.top, right: inner_x + inner_w, bottom: save_r.bottom },
                    &st.feedback_msg,
                    "Segoe UI", px(12.5), FW_NORMAL.0 as i32, rgb(0xA8, 0xA4, 0x9C), DT_LEFT | DT_VCENTER | DT_SINGLELINE,
                ));
            }
            NavPage::History => {
                // Search bar + Failed-only chip + Clear button (responsive widths)
                let fail_w = px(106.0);
                let clear_w = px(118.0);
                let search_w = (content_w - fail_w - clear_w - px(20.0)).max(px(120.0));
                draw_round_card(
                    pixels, w, h, content_x, card_top, search_w, px(38.0), 7.0 * s,
                    (0x23, 0x23, 0x29), (0x38, 0x38, 0x44),
                );
                let fail_r = RECT {
                    left: content_x + search_w + px(10.0),
                    top: card_top,
                    right: content_x + search_w + px(10.0) + fail_w,
                    bottom: card_top + px(38.0),
                };
                draw_chip(
                    pixels, w, h, &mut text_ops, &mut st.hit_boxes, s,
                    fail_r, "Failed only", st.history_failed_only,
                    st.hover == Some(ClickTarget::ToggleFailedOnly),
                    ClickTarget::ToggleFailedOnly,
                );
                let clear_r = RECT {
                    left: fail_r.right + px(10.0),
                    top: card_top,
                    right: content_x + content_w,
                    bottom: card_top + px(38.0),
                };
                draw_button(
                    pixels, w, h, &mut text_ops, &mut st.hit_boxes, s,
                    clear_r, "Clear history", false,
                    st.hover == Some(ClickTarget::ClearHistory),
                    ClickTarget::ClearHistory,
                );

                let split_y = card_top + px(54.0);
                let split_h = (h - split_y - px(44.0)).max(px(200.0));
                let left_w = ((content_w as f32) * 0.42).round() as i32;
                let right_x = content_x + left_w + px(16.0);
                let right_w = (content_w - left_w - px(16.0)).max(px(220.0));

                // Left list card
                draw_round_card(
                    pixels, w, h, content_x, split_y, left_w, split_h, 10.0 * s,
                    (0x14, 0x14, 0x19), (0x30, 0x30, 0x3A),
                );
                if st.filtered_indices.is_empty() {
                    text_ops.push(TextOp::new(
                        RECT { left: content_x + px(18.0), top: split_y + px(30.0), right: content_x + left_w - px(18.0), bottom: split_y + split_h - px(30.0) },
                        "No transcripts match.\nHold your shortcut and speak to see dictations here.",
                        "Segoe UI", px(13.0), FW_NORMAL.0 as i32, rgb(0xBE, 0xB9, 0xB0), DT_CENTER | DT_WORDBREAK,
                    ));
                } else {
                    let row_h = px(62.0);
                    let visible = ((split_h - px(16.0)) / row_h).max(1) as usize;
                    let start = (st.history_scroll as usize).min(st.filtered_indices.len().saturating_sub(1));
                    for (slot, &entry_idx) in st.filtered_indices.iter().skip(start).take(visible).enumerate() {
                        let entry = &st.history[entry_idx];
                        let ry = split_y + px(8.0) + (slot as i32) * row_h;
                        let r = RECT {
                            left: content_x + px(8.0),
                            top: ry,
                            right: content_x + left_w - px(8.0),
                            bottom: ry + row_h - px(6.0),
                        };
                        let selected = st.selected_history == Some(entry_idx);
                        let hovered = st.hover == Some(ClickTarget::HistoryRow(entry_idx));
                        if selected || hovered {
                            draw_round_card(
                                pixels, w, h, r.left, r.top, r.right - r.left, r.bottom - r.top, 7.0 * s,
                                if selected { (0x29, 0x22, 0x24) } else { (0x1D, 0x1D, 0x24) },
                                if selected { (0xFF, 0x6B, 0x3D) } else { (0x2A, 0x2A, 0x34) },
                            );
                        }
                        let summary = if entry.transcript.is_empty() {
                            entry.error.as_deref().unwrap_or("(empty)")
                        } else {
                            entry.transcript.as_str()
                        };
                        let wc = count_words(&entry.transcript);
                        let when = format_relative_time(entry.created_unix);
                        let details = format!(
                            "{when} · {wc} words · {:.1}s · {} ms · {}",
                            entry.audio_ms as f64 / 1000.0,
                            entry.infer_ms,
                            entry.target_app
                        );
                        text_ops.push(TextOp::new(
                            RECT { left: r.left + px(12.0), top: r.top + px(8.0), right: r.right - px(10.0), bottom: r.top + px(30.0) },
                            summary,
                            "Segoe UI", px(13.5), FW_MEDIUM.0 as i32, rgb(0xF4, 0xF1, 0xEB),
                            DT_LEFT | DT_SINGLELINE | DT_END_ELLIPSIS,
                        ));
                        text_ops.push(TextOp::new(
                            RECT { left: r.left + px(12.0), top: r.top + px(32.0), right: r.right - px(10.0), bottom: r.bottom - px(4.0) },
                            &details,
                            "Segoe UI", px(11.5), FW_NORMAL.0 as i32, rgb(0xA8, 0xA4, 0x9C),
                            DT_LEFT | DT_SINGLELINE | DT_END_ELLIPSIS,
                        ));
                        st.hit_boxes.push(HitBox { rect: r, target: ClickTarget::HistoryRow(entry_idx) });
                    }
                }

                // Right transcript detail card
                draw_round_card(
                    pixels, w, h, right_x, split_y, right_w, split_h, 10.0 * s,
                    (0x19, 0x19, 0x1F), (0x34, 0x34, 0x3D),
                );
                text_ops.push(TextOp::new(
                    RECT { left: right_x + px(20.0), top: split_y + px(16.0), right: right_x + right_w - px(20.0), bottom: split_y + px(40.0) },
                    "Transcript",
                    "Segoe UI", px(16.5), FW_SEMIBOLD.0 as i32, rgb(0xF4, 0xF1, 0xEB), DT_LEFT | DT_SINGLELINE,
                ));
                text_ops.push(TextOp::new(
                    RECT { left: right_x + px(20.0), top: split_y + px(42.0), right: right_x + right_w - px(20.0), bottom: split_y + px(62.0) },
                    "Review, copy cleaned or raw Peel text, or delete a saved dictation.",
                    "Segoe UI", px(12.0), FW_NORMAL.0 as i32, rgb(0xBE, 0xB9, 0xB0), DT_LEFT | DT_SINGLELINE,
                ));

                let text_h = (split_h - px(198.0)).max(px(90.0));
                draw_round_card(
                    pixels, w, h,
                    right_x + px(20.0), split_y + px(68.0), right_w - px(40.0), text_h + px(4.0), 7.0 * s,
                    (0x23, 0x23, 0x29), (0x38, 0x38, 0x44),
                );

                let act_y = split_y + px(84.0) + text_h;
                let btn_gap = px(8.0);
                let avail_w = (right_w - px(40.0) - btn_gap * 2).max(px(150.0));
                let copy_w = ((avail_w as f32) * 0.37).round() as i32;
                let raw_w = ((avail_w as f32) * 0.38).round() as i32;
                let del_w = (avail_w - copy_w - raw_w).max(px(48.0));

                let copy_r = RECT { left: right_x + px(20.0), top: act_y, right: right_x + px(20.0) + copy_w, bottom: act_y + px(36.0) };
                draw_button(
                    pixels, w, h, &mut text_ops, &mut st.hit_boxes, s,
                    copy_r, "Copy cleaned", true,
                    st.hover == Some(ClickTarget::CopyTranscript),
                    ClickTarget::CopyTranscript,
                );
                let raw_r = RECT { left: copy_r.right + btn_gap, top: act_y, right: copy_r.right + btn_gap + raw_w, bottom: act_y + px(36.0) };
                draw_button(
                    pixels, w, h, &mut text_ops, &mut st.hit_boxes, s,
                    raw_r, "Copy raw Peel", false,
                    st.hover == Some(ClickTarget::CopyRawTranscript),
                    ClickTarget::CopyRawTranscript,
                );
                let del_r = RECT { left: raw_r.right + btn_gap, top: act_y, right: raw_r.right + btn_gap + del_w, bottom: act_y + px(36.0) };
                draw_button(
                    pixels, w, h, &mut text_ops, &mut st.hit_boxes, s,
                    del_r, "Delete", false,
                    st.hover == Some(ClickTarget::DeleteTranscript),
                    ClickTarget::DeleteTranscript,
                );

                if let Some(sel) = st.selected_history.and_then(|i| st.history.get(i)) {
                    let raw_note = if !sel.raw_transcript.is_empty() && sel.raw_transcript != sel.transcript {
                        format!("\nRaw Peel: {}", sel.raw_transcript)
                    } else {
                        String::new()
                    };
                    let meta = format!(
                        "App: {}  ·  {} words  ·  Audio: {:.1}s  ·  Total: {} ms  ·  Method: {}{}",
                        sel.target_app,
                        count_words(&sel.transcript),
                        sel.audio_ms as f64 / 1000.0,
                        sel.infer_ms,
                        sel.method,
                        raw_note
                    );
                    text_ops.push(TextOp::new(
                        RECT { left: right_x + px(20.0), top: copy_r.bottom + px(10.0), right: right_x + right_w - px(20.0), bottom: split_y + split_h - px(8.0) },
                        &meta,
                        "Segoe UI", px(11.5), FW_NORMAL.0 as i32, rgb(0xA8, 0xA4, 0x9C),
                        DT_LEFT | DT_WORDBREAK,
                    ));
                }

                text_ops.push(TextOp::new(
                    RECT { left: content_x, top: split_y + split_h + px(10.0), right: content_x + content_w, bottom: h - px(8.0) },
                    &st.feedback_msg,
                    "Segoe UI", px(12.0), FW_NORMAL.0 as i32, rgb(0xA8, 0xA4, 0x9C), DT_LEFT | DT_SINGLELINE,
                ));
            }
            NavPage::NotesMacros => {
                let split_h = (h - card_top - px(44.0)).max(px(300.0));
                let left_w = ((content_w as f32) * 0.46).round() as i32;
                let right_x = content_x + left_w + px(16.0);
                let right_w = (content_w - left_w - px(16.0)).max(px(220.0));

                // Left Card: Scratchpad Notes
                draw_round_card(
                    pixels, w, h, content_x, card_top, left_w, split_h, 10.0 * s,
                    (0x19, 0x19, 0x1F), (0x34, 0x34, 0x3D),
                );
                text_ops.push(TextOp::new(
                    RECT { left: content_x + px(18.0), top: card_top + px(16.0), right: content_x + left_w - px(18.0), bottom: card_top + px(38.0) },
                    "Scratchpad notes (Zero-Focus Catch)",
                    "Segoe UI", px(15.5), FW_SEMIBOLD.0 as i32, rgb(0xF4, 0xF1, 0xEB), DT_LEFT | DT_SINGLELINE,
                ));
                text_ops.push(TextOp::new(
                    RECT { left: content_x + px(18.0), top: card_top + px(38.0), right: content_x + left_w - px(18.0), bottom: card_top + px(58.0) },
                    "Dictations spoken when no text box was focused land here.",
                    "Segoe UI", px(11.5), FW_NORMAL.0 as i32, rgb(0xBE, 0xB9, 0xB0), DT_LEFT | DT_SINGLELINE | DT_END_ELLIPSIS,
                ));

                let list_top = card_top + px(64.0);
                let list_h = (split_h - px(214.0)).max(px(90.0));
                draw_round_card(
                    pixels, w, h, content_x + px(16.0), list_top, left_w - px(32.0), list_h, 7.0 * s,
                    (0x14, 0x14, 0x19), (0x2D, 0x2D, 0x36),
                );
                if st.notes.is_empty() {
                    text_ops.push(TextOp::new(
                        RECT { left: content_x + px(24.0), top: list_top + px(20.0), right: content_x + left_w - px(24.0), bottom: list_top + list_h - px(16.0) },
                        "No scratchpad notes yet.\nDictate anywhere without focusing a text input to catch a quick note.",
                        "Segoe UI", px(12.5), FW_NORMAL.0 as i32, rgb(0xA8, 0xA4, 0x9C), DT_CENTER | DT_WORDBREAK,
                    ));
                } else {
                    let row_h = px(54.0);
                    let visible = ((list_h - px(12.0)) / row_h).max(1) as usize;
                    let start = (st.notes_scroll as usize).min(st.notes.len().saturating_sub(1));
                    for (slot, note) in st.notes.iter().enumerate().skip(start).take(visible) {
                        let (idx, note) = (slot, note);
                        let ry = list_top + px(6.0) + ((idx - start) as i32) * row_h;
                        let r = RECT {
                            left: content_x + px(22.0),
                            top: ry,
                            right: content_x + left_w - px(22.0),
                            bottom: ry + row_h - px(6.0),
                        };
                        let selected = st.selected_note == Some(idx);
                        let hovered = st.hover == Some(ClickTarget::NoteRow(idx));
                        if selected || hovered {
                            draw_round_card(
                                pixels, w, h, r.left, r.top, r.right - r.left, r.bottom - r.top, 6.0 * s,
                                if selected { (0x29, 0x22, 0x24) } else { (0x1D, 0x1D, 0x24) },
                                if selected { (0xFF, 0x6B, 0x3D) } else { (0x2A, 0x2A, 0x34) },
                            );
                        }
                        let meta = format!("{} · {}", format_relative_time(note.created_unix), note.source_app);
                        text_ops.push(TextOp::new(
                            RECT { left: r.left + px(10.0), top: r.top + px(6.0), right: r.right - px(8.0), bottom: r.top + px(26.0) },
                            &note.content,
                            "Segoe UI", px(12.5), FW_MEDIUM.0 as i32, rgb(0xF4, 0xF1, 0xEB),
                            DT_LEFT | DT_SINGLELINE | DT_END_ELLIPSIS,
                        ));
                        text_ops.push(TextOp::new(
                            RECT { left: r.left + px(10.0), top: r.top + px(26.0), right: r.right - px(8.0), bottom: r.bottom - px(4.0) },
                            &meta,
                            "Segoe UI", px(11.0), FW_NORMAL.0 as i32, rgb(0xA8, 0xA4, 0x9C),
                            DT_LEFT | DT_SINGLELINE | DT_END_ELLIPSIS,
                        ));
                        st.hit_boxes.push(HitBox { rect: r, target: ClickTarget::NoteRow(idx) });
                    }
                }

                // Note buttons row
                let nb_y = list_top + list_h + px(10.0);
                let nb_gap = px(8.0);
                let nb_w = ((left_w - px(32.0) - nb_gap * 2) / 3).max(px(64.0));
                let copy_n = RECT { left: content_x + px(16.0), top: nb_y, right: content_x + px(16.0) + nb_w, bottom: nb_y + px(32.0) };
                draw_button(pixels, w, h, &mut text_ops, &mut st.hit_boxes, s, copy_n, "Copy note", true, st.hover == Some(ClickTarget::CopyNote), ClickTarget::CopyNote);
                let del_n = RECT { left: copy_n.right + nb_gap, top: nb_y, right: copy_n.right + nb_gap + nb_w, bottom: nb_y + px(32.0) };
                draw_button(pixels, w, h, &mut text_ops, &mut st.hit_boxes, s, del_n, "Delete", false, st.hover == Some(ClickTarget::DeleteNote), ClickTarget::DeleteNote);
                let clr_n = RECT { left: del_n.right + nb_gap, top: nb_y, right: content_x + left_w - px(16.0), bottom: nb_y + px(32.0) };
                draw_button(pixels, w, h, &mut text_ops, &mut st.hit_boxes, s, clr_n, "Clear all", false, st.hover == Some(ClickTarget::ClearNotes), ClickTarget::ClearNotes);

                // Markdown auto-append path field
                let md_y = card_top + split_h - px(90.0);
                text_ops.push(TextOp::new(
                    RECT { left: content_x + px(18.0), top: md_y, right: content_x + left_w - px(18.0), bottom: md_y + px(20.0) },
                    "Auto-append caught notes to Obsidian / Markdown file:",
                    "Segoe UI", px(11.5), FW_MEDIUM.0 as i32, rgb(0xBE, 0xB9, 0xB0), DT_LEFT | DT_SINGLELINE | DT_END_ELLIPSIS,
                ));
                draw_round_card(
                    pixels, w, h, content_x + px(16.0), md_y + px(22.0), left_w - px(32.0), px(28.0), 6.0 * s,
                    (0x23, 0x23, 0x29), (0x3D, 0x3D, 0x48),
                );

                // Right Card: Live Voice Macros
                draw_round_card(
                    pixels, w, h, right_x, card_top, right_w, split_h, 10.0 * s,
                    (0x19, 0x19, 0x1F), (0x34, 0x34, 0x3D),
                );
                text_ops.push(TextOp::new(
                    RECT { left: right_x + px(18.0), top: card_top + px(16.0), right: right_x + right_w - px(18.0), bottom: card_top + px(38.0) },
                    "Live voice macros (trigger = expansion)",
                    "Segoe UI", px(15.5), FW_SEMIBOLD.0 as i32, rgb(0xF4, 0xF1, 0xEB), DT_LEFT | DT_SINGLELINE,
                ));
                text_ops.push(TextOp::new(
                    RECT { left: right_x + px(18.0), top: card_top + px(38.0), right: right_x + right_w - px(18.0), bottom: card_top + px(84.0) },
                    "Variables: {{date}}, {{time}}, {{datetime}}, {{clipboard}}, {{clipboard_list}}, {{git_branch}}, {{git_commit}}, {{app}}",
                    "Segoe UI", px(11.5), FW_NORMAL.0 as i32, rgb(0xBE, 0xB9, 0xB0), DT_LEFT | DT_WORDBREAK,
                ));

                let macros_h = (split_h - px(188.0)).max(px(120.0));
                draw_round_card(
                    pixels, w, h, right_x + px(16.0), card_top + px(88.0), right_w - px(32.0), macros_h + px(8.0), 7.0 * s,
                    (0x23, 0x23, 0x29), (0x3D, 0x3D, 0x48),
                );

                let mbtn_y = card_top + px(108.0) + macros_h;
                let save_m = RECT { left: right_x + px(18.0), top: mbtn_y, right: right_x + px(18.0) + px(154.0), bottom: mbtn_y + px(36.0) };
                draw_button(pixels, w, h, &mut text_ops, &mut st.hit_boxes, s, save_m, "Save notes & macros", true, st.hover == Some(ClickTarget::SaveNotesMacros), ClickTarget::SaveNotesMacros);
                let rst_m = RECT { left: save_m.right + px(10.0), top: mbtn_y, right: (save_m.right + px(142.0)).min(right_x + right_w - px(18.0)), bottom: mbtn_y + px(36.0) };
                draw_button(pixels, w, h, &mut text_ops, &mut st.hit_boxes, s, rst_m, "Reset defaults", false, st.hover == Some(ClickTarget::ResetDefaultMacros), ClickTarget::ResetDefaultMacros);

                text_ops.push(TextOp::new(
                    RECT { left: content_x, top: card_top + split_h + px(10.0), right: content_x + content_w, bottom: h - px(8.0) },
                    &st.feedback_msg,
                    "Segoe UI", px(12.0), FW_NORMAL.0 as i32, rgb(0xA8, 0xA4, 0x9C), DT_LEFT | DT_SINGLELINE | DT_END_ELLIPSIS,
                ));
            }
            NavPage::Smart => {
                let card_h = (h - card_top - px(44.0)).max(px(460.0));
                draw_round_card(
                    pixels, w, h, content_x, card_top, content_w, card_h, 10.0 * s,
                    (0x19, 0x19, 0x1F), (0x34, 0x34, 0x3D),
                );
                let inner_x = content_x + px(24.0);
                let inner_w = content_w - px(48.0);

                text_ops.push(TextOp::new(
                    RECT { left: inner_x, top: card_top + px(18.0), right: inner_x + inner_w, bottom: card_top + px(40.0) },
                    "FlowLocal v3.0 local intelligence",
                    "Segoe UI", px(16.5), FW_SEMIBOLD.0 as i32, rgb(0xF4, 0xF1, 0xEB), DT_LEFT | DT_SINGLELINE,
                ));

                let toggles: [(u8, &str, bool); 11] = [
                    (0, "Auto-context routing (Slack/Email/Code tone & search bar period trim)", st.draft_auto_context),
                    (1, "Live workspace & window hotword injection (active repo & chat names)", st.draft_workspace_hotwords),
                    (2, "Clipboard context boost (boost technical terms from clipboard into Peel)", st.draft_clipboard_context),
                    (3, "Auto audio ducking via WASAPI (ducks music/video to 15% while speaking)", st.draft_audio_ducking),
                    (4, "Live caption preview & dead-mic silence warning inside floating pill", st.draft_live_captions),
                    (5, "Zero-focus Scratchpad Catch (save thoughts when no text box is focused)", st.draft_scratchpad_catch),
                    (6, "Zero-effort self-learning (watch post-paste edits to auto-learn hotwords)", st.draft_self_learning),
                    (7, "Auto-Incognito Privacy Vault (skip history in password managers & InPrivate)", st.draft_auto_incognito),
                    (10, "Live voice macros (expand configured phrases & {{date}} / {{git_branch}})", st.draft_macros_enabled),
                    (8, "Opt-in spoken \"scratch that\" (drops preceding clause mid-dictation)", st.draft_spoken_scratch),
                    (9, "Opt-in spoken \"send it\" (presses Enter in chat & terminal apps only)", st.draft_spoken_send),
                ];
                let mut ty = card_top + px(48.0);
                for (idx, label, checked) in toggles {
                    draw_checkbox(
                        pixels, w, h, &mut text_ops, &mut st.hit_boxes, s,
                        inner_x, ty, label, checked,
                        st.hover == Some(ClickTarget::ToggleSmart(idx)),
                        ClickTarget::ToggleSmart(idx),
                    );
                    ty += px(31.0);
                }

                // Learned words summary strip
                let learned_preview = if st.learned_words.is_empty() {
                    "Auto-learned dictionary: 0 terms yet (edit any misheard word within 6s of pasting to teach Peel).".to_string()
                } else {
                    let top: Vec<&str> = st.learned_words.iter().take(8).map(|w| w.term.as_str()).collect();
                    format!("Auto-learned ({}): {}", st.learned_words.len(), top.join(", "))
                };
                text_ops.push(TextOp::new(
                    RECT { left: inner_x, top: ty + px(6.0), right: inner_x + inner_w, bottom: ty + px(28.0) },
                    &learned_preview,
                    "Segoe UI", px(12.0), FW_NORMAL.0 as i32, rgb(0xFF, 0xB1, 0x8C), DT_LEFT | DT_SINGLELINE | DT_END_ELLIPSIS,
                ));

                let save_r = RECT {
                    left: inner_x,
                    top: ty + px(36.0),
                    right: inner_x + px(164.0),
                    bottom: ty + px(72.0),
                };
                draw_button(
                    pixels, w, h, &mut text_ops, &mut st.hit_boxes, s,
                    save_r, "Save smart features", true,
                    st.hover == Some(ClickTarget::SaveSmart),
                    ClickTarget::SaveSmart,
                );
                let clr_l = RECT {
                    left: save_r.right + px(10.0),
                    top: save_r.top,
                    right: save_r.right + px(158.0),
                    bottom: save_r.bottom,
                };
                draw_button(
                    pixels, w, h, &mut text_ops, &mut st.hit_boxes, s,
                    clr_l, "Clear learned words", false,
                    st.hover == Some(ClickTarget::ClearLearnedWords),
                    ClickTarget::ClearLearnedWords,
                );
                text_ops.push(TextOp::new(
                    RECT { left: clr_l.right + px(14.0), top: save_r.top, right: inner_x + inner_w, bottom: save_r.bottom },
                    &st.feedback_msg,
                    "Segoe UI", px(12.5), FW_NORMAL.0 as i32, rgb(0xA8, 0xA4, 0x9C), DT_LEFT | DT_VCENTER | DT_SINGLELINE | DT_END_ELLIPSIS,
                ));
            }
            NavPage::Privacy => {
                let card_h = px(360.0);
                draw_round_card(
                    pixels, w, h, content_x, card_top, content_w, card_h, 10.0 * s,
                    (0x19, 0x19, 0x1F), (0x34, 0x34, 0x3D),
                );
                let inner_x = content_x + px(24.0);
                let inner_w = content_w - px(48.0);
                text_ops.push(TextOp::new(
                    RECT { left: inner_x, top: card_top + px(22.0), right: inner_x + inner_w, bottom: card_top + px(46.0) },
                    "100% local privacy & storage",
                    "Segoe UI", px(17.0), FW_SEMIBOLD.0 as i32, rgb(0xF4, 0xF1, 0xEB), DT_LEFT | DT_SINGLELINE,
                ));
                text_ops.push(TextOp::new(
                    RECT { left: inner_x, top: card_top + px(48.0), right: inner_x + inner_w, bottom: card_top + px(88.0) },
                    "Dictation audio stays in memory. Enrollment saves a voice sample on this PC. Clear it under Microphone. Transcripts stay local.",
                    "Segoe UI", px(13.0), FW_NORMAL.0 as i32, rgb(0xBE, 0xB9, 0xB0), DT_LEFT | DT_WORDBREAK,
                ));

                text_ops.push(TextOp::new(
                    RECT { left: inner_x, top: card_top + px(106.0), right: inner_x + inner_w, bottom: card_top + px(130.0) },
                    "Transcript history retention",
                    "Segoe UI", px(15.0), FW_SEMIBOLD.0 as i32, rgb(0xF4, 0xF1, 0xEB), DT_LEFT | DT_SINGLELINE,
                ));
                let mut rx = inner_x;
                for (days, lbl) in [(7u32, "7 days"), (30, "30 days"), (90, "90 days"), (0, "Forever")] {
                    let r = RECT {
                        left: rx,
                        top: card_top + px(138.0),
                        right: rx + px(92.0),
                        bottom: card_top + px(170.0),
                    };
                    draw_chip(
                        pixels, w, h, &mut text_ops, &mut st.hit_boxes, s,
                        r, lbl, st.draft_retention_days == days,
                        st.hover == Some(ClickTarget::SelectRetention(days)),
                        ClickTarget::SelectRetention(days),
                    );
                    rx = r.right + px(10.0);
                }

                let stats_line = format!(
                    "Currently storing {} dictation(s) ({} words) in {}",
                    st.stats.total_dictations,
                    st.stats.total_words,
                    app_data_dir().join("history.db").display()
                );
                text_ops.push(TextOp::new(
                    RECT { left: inner_x, top: card_top + px(190.0), right: inner_x + inner_w, bottom: card_top + px(230.0) },
                    &stats_line,
                    "Segoe UI", px(12.5), FW_NORMAL.0 as i32, rgb(0xA8, 0xA4, 0x9C), DT_LEFT | DT_WORDBREAK,
                ));

                let p_gap = px(10.0);
                let p_btn_w = ((inner_w - p_gap * 2) / 3).min(px(164.0)).max(px(108.0));
                let save_r = RECT {
                    left: inner_x,
                    top: card_top + px(252.0),
                    right: inner_x + p_btn_w,
                    bottom: card_top + px(288.0),
                };
                draw_button(
                    pixels, w, h, &mut text_ops, &mut st.hit_boxes, s,
                    save_r, "Save retention", true,
                    st.hover == Some(ClickTarget::SavePrivacy),
                    ClickTarget::SavePrivacy,
                );
                let del_all_r = RECT {
                    left: save_r.right + p_gap,
                    top: save_r.top,
                    right: save_r.right + p_gap + p_btn_w,
                    bottom: save_r.bottom,
                };
                draw_button(
                    pixels, w, h, &mut text_ops, &mut st.hit_boxes, s,
                    del_all_r, "Delete all history", false,
                    st.hover == Some(ClickTarget::ClearHistory),
                    ClickTarget::ClearHistory,
                );
                let open_r = RECT {
                    left: del_all_r.right + p_gap,
                    top: save_r.top,
                    right: del_all_r.right + p_gap + p_btn_w,
                    bottom: save_r.bottom,
                };
                draw_button(
                    pixels, w, h, &mut text_ops, &mut st.hit_boxes, s,
                    open_r, "Open data folder", false,
                    st.hover == Some(ClickTarget::OpenDataFolder),
                    ClickTarget::OpenDataFolder,
                );
                text_ops.push(TextOp::new(
                    RECT { left: inner_x, top: save_r.bottom + px(14.0), right: inner_x + inner_w, bottom: save_r.bottom + px(36.0) },
                    &st.feedback_msg,
                    "Segoe UI", px(12.5), FW_NORMAL.0 as i32, rgb(0xA8, 0xA4, 0x9C), DT_LEFT | DT_SINGLELINE,
                ));
            }
            NavPage::Status => {
                let card_h = px(460.0);
                draw_round_card(
                    pixels, w, h, content_x, card_top, content_w, card_h, 10.0 * s,
                    (0x19, 0x19, 0x1F), (0x34, 0x34, 0x3D),
                );
                let inner_x = content_x + px(24.0);
                let inner_w = content_w - px(48.0);
                text_ops.push(TextOp::new(
                    RECT { left: inner_x, top: card_top + px(22.0), right: inner_x + inner_w, bottom: card_top + px(46.0) },
                    "Local runtime & storage",
                    "Segoe UI", px(17.0), FW_SEMIBOLD.0 as i32, rgb(0xF4, 0xF1, 0xEB), DT_LEFT | DT_SINGLELINE,
                ));

                let avg_infer = if st.history.is_empty() {
                    "—".to_string()
                } else {
                    let sum: i64 = st.history.iter().map(|e| e.infer_ms).sum();
                    format!("{} ms avg ({} recent)", sum / st.history.len() as i64, st.history.len())
                };
                let idle_state = if st.settings.cleanup_model == CleanupModel::Off {
                    String::new()
                } else if st.cleanup_warm {
                    if st.settings.cleanup_idle_unload_secs == 0 {
                        " · Warm (always loaded)".to_string()
                    } else {
                        format!(
                            " · Warm (auto-sleeps after {}m)",
                            st.settings.cleanup_idle_unload_secs / 60
                        )
                    }
                } else {
                    " · Sleeping (0 MB, wakes on hotkey)".to_string()
                };
                let cleanup_desc = match st.settings.cleanup_model {
                    CleanupModel::Sotto350m => format!(
                        "Sotto LFM2.5-350M (Q4_K_M) · llama.cpp {LLAMA_CPP_RELEASE}{idle_state}"
                    ),
                    CleanupModel::S1Mini => format!(
                        "\"S1-mini\" by \"Superwhisper\" ({}, {}, {}){idle_state}",
                        st.settings.cleanup_styling.as_control_value(),
                        st.settings.cleanup_structure.as_control_value(),
                        st.settings.cleanup_context.as_control_value(),
                    ),
                    CleanupModel::Off => "Off (Raw Peel output)".to_string(),
                };
                let post_desc = if st.settings.cleanup_model == CleanupModel::Off {
                    "Raw Peel output (no deterministic rules)".to_string()
                } else {
                    "Neural SLM only (no deterministic rules)".to_string()
                };
                let rows = [
                    ("Version", format!("v{CURRENT_VERSION} (Rust x64 native)")),
                    ("Status", st.status_line.clone()),
                    ("ASR Engine", format!("{} · {} CPU threads", st.settings.model_variant.label(), st.settings.threads)),
                    ("Cleanup Engine", cleanup_desc),
                    ("Microphone", st.settings.microphone.clone().unwrap_or_else(|| "Windows default input".into())),
                    ("Hotwords", format!("{} manual + {} auto-learned", st.settings.hotwords.len(), st.learned_words.len())),
                    ("Scratchpad", format!("{} note(s) · {} voice macro(s)", st.notes.len(), st.settings.voice_macros.len())),
                    ("Smart features", format!(
                        "Isolation:{}{} · Context:{} · Ducking:{} · Captions:{}",
                        st.settings.voice_isolation.short_label(),
                        if st.settings.voice_isolation.personalized()
                            && voice_profile_duration_secs(&st.draft_voice_isolation.profile_path()).is_some()
                        {
                            " (Profile saved)"
                        } else {
                            ""
                        },
                        if st.settings.auto_context_enabled { "On" } else { "Off" },
                        if st.settings.audio_ducking_enabled { "On" } else { "Off" },
                        if st.settings.live_captions_enabled { "On" } else { "Off" },
                    )),
                    ("ASR models", models_dir().to_string_lossy().to_string()),
                    ("Cleanup models", cleanup_models_dir().to_string_lossy().to_string()),
                    ("Latency", format!("{avg_infer} · {post_desc}")),
                ];
                let mut ry = card_top + px(56.0);
                for (k, v) in rows {
                    text_ops.push(TextOp::new(
                        RECT { left: inner_x, top: ry, right: inner_x + px(160.0), bottom: ry + px(24.0) },
                        k,
                        "Segoe UI", px(12.5), FW_NORMAL.0 as i32, rgb(0xA8, 0xA4, 0x9C), DT_LEFT | DT_VCENTER | DT_SINGLELINE,
                    ));
                    text_ops.push(TextOp::new(
                        RECT { left: inner_x + px(166.0), top: ry, right: inner_x + inner_w, bottom: ry + px(24.0) },
                        &v,
                        "Segoe UI", px(12.5), FW_NORMAL.0 as i32, rgb(0xF2, 0xF0, 0xEC), DT_LEFT | DT_VCENTER | DT_SINGLELINE | DT_END_ELLIPSIS,
                    ));
                    ry += px(29.0);
                }

                let open_r = RECT {
                    left: inner_x,
                    top: ry + px(14.0),
                    right: inner_x + px(152.0),
                    bottom: ry + px(50.0),
                };
                draw_button(
                    pixels, w, h, &mut text_ops, &mut st.hit_boxes, s,
                    open_r, "Open data folder", false,
                    st.hover == Some(ClickTarget::OpenDataFolder),
                    ClickTarget::OpenDataFolder,
                );
            }
            NavPage::Updates => {
                let card_h = px(270.0);
                draw_round_card(
                    pixels, w, h, content_x, card_top, content_w, card_h, 10.0 * s,
                    (0x19, 0x19, 0x1F), (0x34, 0x34, 0x3D),
                );
                let inner_x = content_x + px(24.0);
                let inner_w = content_w - px(48.0);
                text_ops.push(TextOp::new(
                    RECT { left: inner_x, top: card_top + px(22.0), right: inner_x + inner_w, bottom: card_top + px(46.0) },
                    "Keep FlowLocal up to date",
                    "Segoe UI", px(17.0), FW_SEMIBOLD.0 as i32, rgb(0xF4, 0xF1, 0xEB), DT_LEFT | DT_SINGLELINE,
                ));
                let ver_line = format!("Installed version: v{CURRENT_VERSION}");
                text_ops.push(TextOp::new(
                    RECT { left: inner_x, top: card_top + px(52.0), right: inner_x + inner_w, bottom: card_top + px(74.0) },
                    &ver_line,
                    "Segoe UI", px(13.5), FW_MEDIUM.0 as i32, rgb(0xFF, 0xB1, 0x8C), DT_LEFT | DT_SINGLELINE,
                ));
                text_ops.push(TextOp::new(
                    RECT { left: inner_x, top: card_top + px(80.0), right: inner_x + inner_w, bottom: card_top + px(124.0) },
                    "Checks GitHub Releases (kpsr01/flow_local) for newer builds. Your history, settings, Peel ASR model, and cleanup SLMs are preserved.",
                    "Segoe UI", px(13.0), FW_NORMAL.0 as i32, rgb(0xBE, 0xB9, 0xB0), DT_LEFT | DT_WORDBREAK,
                ));

                let check_r = RECT {
                    left: inner_x,
                    top: card_top + px(138.0),
                    right: inner_x + px(164.0),
                    bottom: card_top + px(174.0),
                };
                draw_button(
                    pixels, w, h, &mut text_ops, &mut st.hit_boxes, s,
                    check_r, "Check for updates", true,
                    st.hover == Some(ClickTarget::CheckForUpdates),
                    ClickTarget::CheckForUpdates,
                );
                let rel_r = RECT {
                    left: check_r.right + px(10.0),
                    top: check_r.top,
                    right: check_r.right + px(188.0),
                    bottom: check_r.bottom,
                };
                draw_button(
                    pixels, w, h, &mut text_ops, &mut st.hit_boxes, s,
                    rel_r, "Open GitHub Releases", false,
                    st.hover == Some(ClickTarget::OpenReleasePage),
                    ClickTarget::OpenReleasePage,
                );

                text_ops.push(TextOp::new(
                    RECT { left: inner_x, top: check_r.bottom + px(18.0), right: inner_x + inner_w, bottom: card_top + card_h - px(16.0) },
                    &st.update_status,
                    "Segoe UI", px(13.0), FW_NORMAL.0 as i32, rgb(0xF2, 0xF0, 0xEC), DT_LEFT | DT_WORDBREAK,
                ));
            }
        }

        // Render all GDI text onto backbuffer
        SetBkMode(mem_dc, TRANSPARENT);
        for op in text_ops {
            let face_w = to_wide(op.face);
            let font = CreateFontW(
                -op.size,
                0,
                0,
                0,
                op.weight,
                0,
                0,
                0,
                0,
                0,
                0,
                CLEARTYPE_QUALITY.0 as u32,
                0,
                pcwstr(&face_w),
            );
            let old = SelectObject(mem_dc, font);
            SetTextColor(mem_dc, op.color);
            let mut wide: Vec<u16> = op.text.encode_utf16().collect();
            let mut rect = op.rect;
            DrawTextW(mem_dc, &mut wide, &mut rect, op.flags | DT_NOPREFIX);
            SelectObject(mem_dc, old);
            let _ = DeleteObject(font);
        }

        let _ = StretchDIBits(
            hdc,
            0,
            0,
            w,
            h,
            0,
            0,
            w,
            h,
            Some(bits),
            &bmi,
            DIB_RGB_COLORS,
            SRCCOPY,
        );

        SelectObject(mem_dc, old_bmp);
        let _ = DeleteObject(hbmp);
        let _ = DeleteDC(mem_dc);
    }
}

struct TextOp {
    rect: RECT,
    text: String,
    face: &'static str,
    size: i32,
    weight: i32,
    color: COLORREF,
    flags: windows::Win32::Graphics::Gdi::DRAW_TEXT_FORMAT,
}

impl TextOp {
    fn new(
        rect: RECT,
        text: &str,
        face: &'static str,
        size: i32,
        weight: i32,
        color: COLORREF,
        flags: windows::Win32::Graphics::Gdi::DRAW_TEXT_FORMAT,
    ) -> Self {
        Self {
            rect,
            text: text.to_string(),
            face,
            size,
            weight,
            color,
            flags,
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn draw_chip(
    pixels: &mut [u32],
    w: i32,
    h: i32,
    text_ops: &mut Vec<TextOp>,
    hit_boxes: &mut Vec<HitBox>,
    s: f32,
    rect: RECT,
    label: &str,
    selected: bool,
    hovered: bool,
    target: ClickTarget,
) {
    let bw = rect.right - rect.left;
    let bh = rect.bottom - rect.top;
    draw_round_card(
        pixels,
        w,
        h,
        rect.left,
        rect.top,
        bw,
        bh,
        6.0 * s,
        if selected {
            (0x2D, 0x22, 0x20)
        } else if hovered {
            (0x28, 0x28, 0x32)
        } else {
            (0x20, 0x20, 0x26)
        },
        if selected {
            (0xFF, 0x6B, 0x3D)
        } else {
            (0x36, 0x36, 0x42)
        },
    );
    text_ops.push(TextOp::new(
        RECT { left: rect.left + (4.0 * s) as i32, top: rect.top, right: rect.right - (4.0 * s) as i32, bottom: rect.bottom },
        label,
        "Segoe UI",
        (11.5 * s).round() as i32,
        if selected { FW_SEMIBOLD.0 as i32 } else { FW_NORMAL.0 as i32 },
        if selected { rgb(0xFF, 0xB1, 0x8C) } else { rgb(0xD8, 0xD4, 0xCC) },
        DT_CENTER | DT_VCENTER | DT_SINGLELINE | DT_END_ELLIPSIS,
    ));
    hit_boxes.push(HitBox { rect, target });
}

#[allow(clippy::too_many_arguments)]
fn draw_button(
    pixels: &mut [u32],
    w: i32,
    h: i32,
    text_ops: &mut Vec<TextOp>,
    hit_boxes: &mut Vec<HitBox>,
    s: f32,
    rect: RECT,
    label: &str,
    accent: bool,
    hovered: bool,
    target: ClickTarget,
) {
    let bw = rect.right - rect.left;
    let bh = rect.bottom - rect.top;
    if accent {
        let top_col = if hovered { (0xFF, 0x8E, 0x5A) } else { (0xFF, 0x7C, 0x48) };
        let bot_col = if hovered { (0xFF, 0x6B, 0x3D) } else { (0xFF, 0x5D, 0x33) };
        draw_gradient_round_rect(pixels, w, h, rect.left, rect.top, bw, bh, 7.0 * s, top_col, bot_col);
    } else {
        draw_round_card(
            pixels, w, h, rect.left, rect.top, bw, bh, 7.0 * s,
            if hovered { (0x2B, 0x2B, 0x34) } else { (0x23, 0x23, 0x29) },
            if hovered { (0x4A, 0x4A, 0x58) } else { (0x36, 0x36, 0x42) },
        );
    }
    text_ops.push(TextOp::new(
        RECT { left: rect.left + (6.0 * s) as i32, top: rect.top, right: rect.right - (6.0 * s) as i32, bottom: rect.bottom },
        label,
        "Segoe UI",
        (13.0 * s).round() as i32,
        if accent { FW_SEMIBOLD.0 as i32 } else { FW_MEDIUM.0 as i32 },
        if accent { rgb(0x23, 0x11, 0x08) } else { rgb(0xF2, 0xF0, 0xEC) },
        DT_CENTER | DT_VCENTER | DT_SINGLELINE | DT_END_ELLIPSIS,
    ));
    hit_boxes.push(HitBox { rect, target });
}

#[allow(clippy::too_many_arguments)]
fn draw_checkbox(
    pixels: &mut [u32],
    w: i32,
    h: i32,
    text_ops: &mut Vec<TextOp>,
    hit_boxes: &mut Vec<HitBox>,
    s: f32,
    x: i32,
    y: i32,
    label: &str,
    checked: bool,
    hovered: bool,
    target: ClickTarget,
) {
    let box_sz = (18.0 * s).round() as i32;
    let fill = if checked {
        (0xFF, 0x6B, 0x3D)
    } else if hovered {
        (0x2C, 0x2C, 0x36)
    } else {
        (0x23, 0x23, 0x29)
    };
    let border = if checked { (0xFF, 0x85, 0x4F) } else { (0x44, 0x44, 0x52) };
    draw_round_card(pixels, w, h, x, y + (2.0 * s) as i32, box_sz, box_sz, 4.0 * s, fill, border);
    if checked {
        text_ops.push(TextOp::new(
            RECT { left: x, top: y + (1.0 * s) as i32, right: x + box_sz, bottom: y + box_sz + (3.0 * s) as i32 },
            "\u{E73E}",
            "Segoe Fluent Icons",
            (11.0 * s).round() as i32,
            FW_SEMIBOLD.0 as i32,
            rgb(0x23, 0x11, 0x08),
            DT_CENTER | DT_VCENTER | DT_SINGLELINE,
        ));
    }
    let label_w = ((label.len() as f32) * 7.6 * s).round() as i32 + (14.0 * s) as i32;
    let full = RECT {
        left: x,
        top: y,
        right: x + box_sz + (10.0 * s) as i32 + label_w,
        bottom: y + box_sz + (6.0 * s) as i32,
    };
    text_ops.push(TextOp::new(
        RECT { left: x + box_sz + (10.0 * s) as i32, top: full.top, right: full.right, bottom: full.bottom },
        label,
        "Segoe UI",
        (13.0 * s).round() as i32,
        FW_NORMAL.0 as i32,
        rgb(0xF2, 0xF0, 0xEC),
        DT_LEFT | DT_VCENTER | DT_SINGLELINE,
    ));
    hit_boxes.push(HitBox { rect: full, target });
}

fn rgb(r: u8, g: u8, b: u8) -> COLORREF {
    COLORREF((r as u32) | ((g as u32) << 8) | ((b as u32) << 16))
}

fn pack_rgb(r: u8, g: u8, b: u8) -> u32 {
    (0xFFu32 << 24) | ((r as u32) << 16) | ((g as u32) << 8) | (b as u32)
}

fn fill_rect(pixels: &mut [u32], w: i32, h: i32, rx: i32, ry: i32, rw: i32, rh: i32, col: (u8, u8, u8)) {
    let p = pack_rgb(col.0, col.1, col.2);
    for y in ry.max(0)..(ry + rh).min(h) {
        for x in rx.max(0)..(rx + rw).min(w) {
            pixels[(y * w + x) as usize] = p;
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn draw_round_card(
    pixels: &mut [u32],
    w: i32,
    h: i32,
    rx: i32,
    ry: i32,
    rw: i32,
    rh: i32,
    radius: f32,
    fill: (u8, u8, u8),
    border: (u8, u8, u8),
) {
    if rw <= 0 || rh <= 0 {
        return;
    }
    let r = radius.min(rw as f32 * 0.5).min(rh as f32 * 0.5);
    let cx = rx as f32 + rw as f32 * 0.5;
    let cy = ry as f32 + rh as f32 * 0.5;
    let hx = (rw as f32 * 0.5 - r).max(0.0);
    let hy = (rh as f32 * 0.5 - r).max(0.0);

    let y0 = ry.max(0);
    let y1 = (ry + rh).min(h);
    let x0 = rx.max(0);
    let x1 = (rx + rw).min(w);

    let fill_px = pack_rgb(fill.0, fill.1, fill.2);
    let border_px = pack_rgb(border.0, border.1, border.2);

    for y in y0..y1 {
        for x in x0..x1 {
            let qx = (x as f32 + 0.5 - cx).abs() - hx;
            let qy = (y as f32 + 0.5 - cy).abs() - hy;
            let d = (qx.max(0.0).powi(2) + qy.max(0.0).powi(2)).sqrt() + qx.max(qy).min(0.0) - r;
            if d <= 0.0 {
                pixels[(y * w + x) as usize] = if d > -1.1 { border_px } else { fill_px };
            }
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn draw_gradient_round_rect(
    pixels: &mut [u32],
    w: i32,
    h: i32,
    rx: i32,
    ry: i32,
    rw: i32,
    rh: i32,
    radius: f32,
    top_col: (u8, u8, u8),
    bot_col: (u8, u8, u8),
) {
    if rw <= 0 || rh <= 0 {
        return;
    }
    let r = radius.min(rw as f32 * 0.5).min(rh as f32 * 0.5);
    let cx = rx as f32 + rw as f32 * 0.5;
    let cy = ry as f32 + rh as f32 * 0.5;
    let hx = (rw as f32 * 0.5 - r).max(0.0);
    let hy = (rh as f32 * 0.5 - r).max(0.0);
    let denom = (rh - 1).max(1) as f32;

    for y in ry.max(0)..(ry + rh).min(h) {
        let t = ((y - ry) as f32 / denom).clamp(0.0, 1.0);
        let cr = (top_col.0 as f32 + (bot_col.0 as f32 - top_col.0 as f32) * t) as u8;
        let cg = (top_col.1 as f32 + (bot_col.1 as f32 - top_col.1 as f32) * t) as u8;
        let cb = (top_col.2 as f32 + (bot_col.2 as f32 - top_col.2 as f32) * t) as u8;
        let px_col = pack_rgb(cr, cg, cb);
        for x in rx.max(0)..(rx + rw).min(w) {
            let qx = (x as f32 + 0.5 - cx).abs() - hx;
            let qy = (y as f32 + 0.5 - cy).abs() - hy;
            let d = (qx.max(0.0).powi(2) + qy.max(0.0).powi(2)).sqrt() + qx.max(qy).min(0.0) - r;
            if d <= 0.0 {
                pixels[(y * w + x) as usize] = px_col;
            }
        }
    }
}

fn find_hit(boxes: &[HitBox], x: i32, y: i32) -> Option<ClickTarget> {
    boxes
        .iter()
        .rev()
        .find(|b| x >= b.rect.left && x <= b.rect.right && y >= b.rect.top && y <= b.rect.bottom)
        .map(|b| b.target)
}

unsafe extern "system" fn main_wnd_proc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    unsafe {
        let ptr = GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *mut WindowState;
        match msg {
            WM_ERASEBKGND => LRESULT(1),
            WM_PAINT => {
                let mut ps = PAINTSTRUCT::default();
                let hdc = BeginPaint(hwnd, &mut ps);
                if !ptr.is_null() {
                    paint_main_window(&mut *ptr, hdc);
                }
                let _ = EndPaint(hwnd, &ps);
                LRESULT(0)
            }
            WM_GETMINMAXINFO => {
                if lparam.0 != 0 {
                    let dpi = if !ptr.is_null() { (*ptr).dpi } else { 1.0 };
                    let mmi = &mut *(lparam.0 as *mut MINMAXINFO);
                    mmi.ptMinTrackSize.x = (920.0 * dpi).round() as i32;
                    mmi.ptMinTrackSize.y = (640.0 * dpi).round() as i32;
                }
                LRESULT(0)
            }
            WM_DPICHANGED => {
                if !ptr.is_null() {
                    let st = &mut *ptr;
                    let new_dpi = (wparam.0 & 0xFFFF) as f32;
                    if new_dpi > 0.0 {
                        st.dpi = new_dpi / 96.0;
                        let face = to_wide("Segoe UI");
                        let new_font = CreateFontW(
                            (-14.0 * st.dpi).round() as i32,
                            0,
                            0,
                            0,
                            FW_NORMAL.0 as i32,
                            0,
                            0,
                            0,
                            0,
                            0,
                            0,
                            CLEARTYPE_QUALITY.0 as u32,
                            0,
                            pcwstr(&face),
                        );
                        if !new_font.is_invalid() {
                            for e in [
                                st.edit_doubletap,
                                st.edit_hotwords,
                                st.edit_search,
                                st.edit_transcript,
                                st.edit_md_path,
                                st.edit_macros,
                            ] {
                                SendMessageW(e, WM_SETFONT, WPARAM(new_font.0 as usize), LPARAM(1));
                            }
                            let _ = DeleteObject(st.edit_font);
                            st.edit_font = new_font;
                        }
                    }
                    if lparam.0 != 0 {
                        let r = &*(lparam.0 as *const RECT);
                        let _ = SetWindowPos(
                            hwnd,
                            None,
                            r.left,
                            r.top,
                            r.right - r.left,
                            r.bottom - r.top,
                            SWP_NOZORDER | SWP_NOACTIVATE,
                        );
                    }
                    layout_native_edits(st);
                    let _ = InvalidateRect(hwnd, None, false);
                }
                LRESULT(0)
            }
            WM_SIZE => {
                if !ptr.is_null() {
                    let st = &mut *ptr;
                    layout_native_edits(st);
                    let _ = InvalidateRect(hwnd, None, false);
                }
                LRESULT(0)
            }
            WM_CTLCOLOREDIT | WM_CTLCOLORSTATIC => {
                if !ptr.is_null() {
                    let st = &*ptr;
                    let hdc = HDC(wparam.0 as *mut _);
                    SetTextColor(hdc, rgb(0xF2, 0xF0, 0xEC));
                    SetBkColor(hdc, rgb(0x23, 0x23, 0x29));
                    return LRESULT(st.edit_brush.0 as isize);
                }
                DefWindowProcW(hwnd, msg, wparam, lparam)
            }
            WM_COMMAND => {
                let id = (wparam.0 & 0xFFFF) as i32;
                let code = ((wparam.0 >> 16) & 0xFFFF) as u32;
                if id == ID_EDIT_SEARCH && code == EN_CHANGE && !ptr.is_null() {
                    let st = &mut *ptr;
                    st.rebuild_history_filter();
                    let _ = InvalidateRect(hwnd, None, false);
                }
                LRESULT(0)
            }
            WM_MOUSEMOVE => {
                if !ptr.is_null() {
                    let st = &mut *ptr;
                    let x = (lparam.0 & 0xFFFF) as i16 as i32;
                    let y = ((lparam.0 >> 16) & 0xFFFF) as i16 as i32;
                    let hit = find_hit(&st.hit_boxes, x, y);
                    if hit.is_some() {
                        if let Ok(c) = LoadCursorW(None, IDC_HAND) {
                            SetCursor(c);
                        }
                    } else if let Ok(c) = LoadCursorW(None, IDC_ARROW) {
                        SetCursor(c);
                    }
                    if hit != st.hover {
                        st.hover = hit;
                        let _ = InvalidateRect(hwnd, None, false);
                    }
                }
                LRESULT(0)
            }
            WM_LBUTTONDOWN => {
                LRESULT(0)
            }
            WM_LBUTTONUP => {
                if !ptr.is_null() {
                    let st = &mut *ptr;
                    let x = (lparam.0 & 0xFFFF) as i16 as i32;
                    let y = ((lparam.0 >> 16) & 0xFFFF) as i16 as i32;
                    if let Some(target) = find_hit(&st.hit_boxes, x, y) {
                        st.handle_click(target);
                    }
                }
                LRESULT(0)
            }
            WM_MOUSEWHEEL => {
                if !ptr.is_null() {
                    let st = &mut *ptr;
                    let delta = ((wparam.0 >> 16) & 0xFFFF) as i16;
                    let step = if delta < 0 { 1 } else { -1 };
                    if st.page == NavPage::History && !st.filtered_indices.is_empty() {
                        let max_scroll = st.filtered_indices.len().saturating_sub(1) as i32;
                        st.history_scroll = (st.history_scroll + step).clamp(0, max_scroll);
                        let _ = InvalidateRect(hwnd, None, false);
                    } else if st.page == NavPage::NotesMacros && !st.notes.is_empty() {
                        let max_scroll = st.notes.len().saturating_sub(1) as i32;
                        st.notes_scroll = (st.notes_scroll + step).clamp(0, max_scroll);
                        let _ = InvalidateRect(hwnd, None, false);
                    }
                }
                LRESULT(0)
            }
            WM_CLOSE => {
                let _ = ShowWindow(hwnd, SW_HIDE);
                LRESULT(0)
            }
            _ => DefWindowProcW(hwnd, msg, wparam, lparam),
        }
    }
}
