use crate::settings::{AppSettings, CleanupModel, ModelVariant, VoiceIsolationMode};
use crate::ui::{pcwstr, to_wide};
use windows::Win32::Foundation::{HWND, POINT};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::Shell::{
    NIF_ICON, NIF_MESSAGE, NIF_TIP, NIM_ADD, NIM_DELETE, NIM_MODIFY, NOTIFYICONDATAW,
    Shell_NotifyIconW,
};
use windows::Win32::UI::WindowsAndMessaging::{
    AppendMenuW, CreatePopupMenu, DestroyMenu, GetCursorPos, HICON, IDI_APPLICATION, LoadIconW,
    MF_CHECKED, MF_GRAYED, MF_SEPARATOR, MF_STRING, MF_UNCHECKED, PostMessageW,
    SetForegroundWindow, TPM_BOTTOMALIGN, TPM_LEFTALIGN, TPM_RETURNCMD, TrackPopupMenu, WM_NULL,
};

pub const WM_TRAY_ICON: u32 = 0x8000 + 1;
const TRAY_UID: u32 = 1;

pub const CMD_OPEN_SETTINGS: u32 = 1001;
pub const CMD_COPY_LAST: u32 = 1002;
pub const CMD_OPEN_NOTES: u32 = 1003;
pub const CMD_CHECK_UPDATES: u32 = 1004;
pub const CMD_TOGGLE_HANDS_FREE: u32 = 1005;
pub const CMD_TOGGLE_DUCKING: u32 = 1006;
pub const CMD_TOGGLE_AUTO_CONTEXT: u32 = 1007;
pub const CMD_ISOLATION_DPDFNET: u32 = 1015;
pub const CMD_ISOLATION_VOXLOCK: u32 = 1016;
pub const CMD_PRIVATE_WHISPER: u32 = 1019;
pub const CMD_ISOLATION_OFF: u32 = 1017;
pub const CMD_MODEL_71MB: u32 = 1008;
pub const CMD_MODEL_46MB: u32 = 1009;
pub const CMD_MODEL_PARAKEET_V3: u32 = 1018;
pub const CMD_MODEL_WHISPER_MULTI: u32 = 1010;
pub const CMD_CLEANUP_S1_MINI: u32 = 1011;
pub const CMD_CLEANUP_SOTTO: u32 = 1012;
pub const CMD_CLEANUP_OFF: u32 = 1013;
pub const CMD_QUIT: u32 = 1014;

pub struct TrayIcon {
    hwnd: HWND,
    added: bool,
}

impl TrayIcon {
    pub fn add(hwnd: HWND, tooltip: &str) -> Result<Self, String> {
        unsafe {
            let icon = load_app_icon();
            let mut data = NOTIFYICONDATAW {
                cbSize: std::mem::size_of::<NOTIFYICONDATAW>() as u32,
                hWnd: hwnd,
                uID: TRAY_UID,
                uFlags: NIF_MESSAGE | NIF_ICON | NIF_TIP,
                uCallbackMessage: WM_TRAY_ICON,
                hIcon: icon,
                ..Default::default()
            };
            write_tip(&mut data.szTip, tooltip);
            if !Shell_NotifyIconW(NIM_ADD, &data).as_bool() {
                return Err("Shell_NotifyIconW(NIM_ADD) failed".into());
            }
            Ok(Self { hwnd, added: true })
        }
    }

    pub fn set_tooltip(&self, tooltip: &str) {
        if !self.added {
            return;
        }
        unsafe {
            let mut data = NOTIFYICONDATAW {
                cbSize: std::mem::size_of::<NOTIFYICONDATAW>() as u32,
                hWnd: self.hwnd,
                uID: TRAY_UID,
                uFlags: NIF_TIP,
                ..Default::default()
            };
            write_tip(&mut data.szTip, tooltip);
            let _ = Shell_NotifyIconW(NIM_MODIFY, &data);
        }
    }

    pub fn show_menu_for(hwnd: HWND, settings: &AppSettings, status_line: &str) -> Option<u32> {
        unsafe {
            let Ok(menu) = CreatePopupMenu() else {
                return None;
            };
            let header = to_wide(status_line);
            let _ = AppendMenuW(menu, MF_STRING | MF_GRAYED, 0, pcwstr(&header));
            let _ = AppendMenuW(menu, MF_SEPARATOR, 0, None);

            let open_lbl = to_wide("Open FlowLocal");
            let _ = AppendMenuW(menu, MF_STRING, CMD_OPEN_SETTINGS as usize, pcwstr(&open_lbl));

            let notes_lbl = to_wide("Open Scratchpad Notes & Macros");
            let _ = AppendMenuW(menu, MF_STRING, CMD_OPEN_NOTES as usize, pcwstr(&notes_lbl));

            let copy_lbl = to_wide("Copy Last Transcript");
            let _ = AppendMenuW(menu, MF_STRING, CMD_COPY_LAST as usize, pcwstr(&copy_lbl));

            let upd_lbl = to_wide("Check for Updates");
            let _ = AppendMenuW(menu, MF_STRING, CMD_CHECK_UPDATES as usize, pcwstr(&upd_lbl));
            let _ = AppendMenuW(menu, MF_SEPARATOR, 0, None);

            let hf_flag = if settings.hands_free_enabled { MF_CHECKED } else { MF_UNCHECKED };
            let hf_lbl = to_wide("Double-Tap Hands-Free");
            let _ = AppendMenuW(menu, MF_STRING | hf_flag, CMD_TOGGLE_HANDS_FREE as usize, pcwstr(&hf_lbl));

            let duck_flag = if settings.audio_ducking_enabled { MF_CHECKED } else { MF_UNCHECKED };
            let duck_lbl = to_wide("Auto Audio Ducking (WASAPI)");
            let _ = AppendMenuW(menu, MF_STRING | duck_flag, CMD_TOGGLE_DUCKING as usize, pcwstr(&duck_lbl));

            let ctx_flag = if settings.auto_context_enabled { MF_CHECKED } else { MF_UNCHECKED };
            let ctx_lbl = to_wide("Auto-Context Routing & Hotwords");
            let _ = AppendMenuW(menu, MF_STRING | ctx_flag, CMD_TOGGLE_AUTO_CONTEXT as usize, pcwstr(&ctx_lbl));

            let _ = AppendMenuW(menu, MF_SEPARATOR, 0, None);

            let id_flag = if settings.voice_isolation == VoiceIsolationMode::DpdfNet2 { MF_CHECKED } else { MF_UNCHECKED };
            let id_lbl = to_wide("Isolation: DPDFNet-2 (Noise Cancel)");
            let _ = AppendMenuW(menu, MF_STRING | id_flag, CMD_ISOLATION_DPDFNET as usize, pcwstr(&id_lbl));

            let iv_flag = if settings.voice_isolation == VoiceIsolationMode::VoxLock { MF_CHECKED } else { MF_UNCHECKED };
            let iv_lbl = to_wide("Isolation: Office (my voice)");
            let _ = AppendMenuW(menu, MF_STRING | iv_flag, CMD_ISOLATION_VOXLOCK as usize, pcwstr(&iv_lbl));

            let whisper_flag = if settings.voice_isolation == VoiceIsolationMode::PrivateWhisper { MF_CHECKED } else { MF_UNCHECKED };
            let whisper_label = to_wide("Isolation: Private Whisper (English)");
            let _ = AppendMenuW(menu, MF_STRING | whisper_flag, CMD_PRIVATE_WHISPER as usize, pcwstr(&whisper_label));
            let io_flag = if settings.voice_isolation == VoiceIsolationMode::Off { MF_CHECKED } else { MF_UNCHECKED };
            let io_lbl = to_wide("Isolation: Off (Raw mic)");
            let _ = AppendMenuW(menu, MF_STRING | io_flag, CMD_ISOLATION_OFF as usize, pcwstr(&io_lbl));

            let _ = AppendMenuW(menu, MF_SEPARATOR, 0, None);

            let mp_flag = if settings.model_variant == ModelVariant::ParakeetTdtV3 { MF_CHECKED } else { MF_UNCHECKED };
            let mp_lbl = to_wide("ASR: Parakeet TDT v3 (Studio · 640 MB)");
            let _ = AppendMenuW(menu, MF_STRING | mp_flag, CMD_MODEL_PARAKEET_V3 as usize, pcwstr(&mp_lbl));

            let m71_flag = if settings.model_variant == ModelVariant::Int8_71Mb { MF_CHECKED } else { MF_UNCHECKED };
            let m71_lbl = to_wide("ASR: Peel 71 MB (English INT8)");
            let _ = AppendMenuW(menu, MF_STRING | m71_flag, CMD_MODEL_71MB as usize, pcwstr(&m71_lbl));

            let m46_flag = if settings.model_variant == ModelVariant::Int4_46Mb { MF_CHECKED } else { MF_UNCHECKED };
            let m46_lbl = to_wide("ASR: Peel 46 MB (English INT4)");
            let _ = AppendMenuW(menu, MF_STRING | m46_flag, CMD_MODEL_46MB as usize, pcwstr(&m46_lbl));

            let mw_flag = if settings.model_variant == ModelVariant::WhisperBaseMulti { MF_CHECKED } else { MF_UNCHECKED };
            let mw_lbl = to_wide("ASR: Whisper Base (99 langs / Hinglish)");
            let _ = AppendMenuW(menu, MF_STRING | mw_flag, CMD_MODEL_WHISPER_MULTI as usize, pcwstr(&mw_lbl));

            let _ = AppendMenuW(menu, MF_SEPARATOR, 0, None);

            let c1_flag = if settings.cleanup_model == CleanupModel::S1Mini { MF_CHECKED } else { MF_UNCHECKED };
            let c1_lbl = to_wide("Cleanup: \"S1-mini\" by Superwhisper");
            let _ = AppendMenuW(menu, MF_STRING | c1_flag, CMD_CLEANUP_S1_MINI as usize, pcwstr(&c1_lbl));

            let cs_flag = if settings.cleanup_model == CleanupModel::Sotto350m { MF_CHECKED } else { MF_UNCHECKED };
            let cs_lbl = to_wide("Cleanup: Sotto LFM2.5-350M");
            let _ = AppendMenuW(menu, MF_STRING | cs_flag, CMD_CLEANUP_SOTTO as usize, pcwstr(&cs_lbl));

            let co_flag = if settings.cleanup_model == CleanupModel::Off { MF_CHECKED } else { MF_UNCHECKED };
            let co_lbl = to_wide("Cleanup: Off (Raw ASR)");
            let _ = AppendMenuW(menu, MF_STRING | co_flag, CMD_CLEANUP_OFF as usize, pcwstr(&co_lbl));

            let _ = AppendMenuW(menu, MF_SEPARATOR, 0, None);
            let quit_lbl = to_wide("Quit FlowLocal");
            let _ = AppendMenuW(menu, MF_STRING, CMD_QUIT as usize, pcwstr(&quit_lbl));

            let mut pt = POINT::default();
            let _ = GetCursorPos(&mut pt);
            let _ = SetForegroundWindow(hwnd);
            let selected = TrackPopupMenu(
                menu,
                TPM_LEFTALIGN | TPM_BOTTOMALIGN | TPM_RETURNCMD,
                pt.x,
                pt.y,
                0,
                hwnd,
                None,
            );
            let _ = PostMessageW(hwnd, WM_NULL, windows::Win32::Foundation::WPARAM(0), windows::Win32::Foundation::LPARAM(0));
            let _ = DestroyMenu(menu);

            let cmd = selected.0 as u32;
            if cmd != 0 { Some(cmd) } else { None }
        }
    }
}

impl Drop for TrayIcon {
    fn drop(&mut self) {
        if self.added {
            unsafe {
                let data = NOTIFYICONDATAW {
                    cbSize: std::mem::size_of::<NOTIFYICONDATAW>() as u32,
                    hWnd: self.hwnd,
                    uID: TRAY_UID,
                    ..Default::default()
                };
                let _ = Shell_NotifyIconW(NIM_DELETE, &data);
            }
            self.added = false;
        }
    }
}

pub(crate) unsafe fn load_app_icon() -> HICON {
    unsafe {
        if let Ok(hmod) = GetModuleHandleW(None)
            && let Ok(icon) = LoadIconW(hmod, windows::core::PCWSTR(1 as *const u16))
        {
            return icon;
        }
        LoadIconW(None, IDI_APPLICATION).unwrap_or_default()
    }
}

fn write_tip(dest: &mut [u16; 128], text: &str) {
    dest.fill(0);
    for (i, unit) in text.encode_utf16().take(127).enumerate() {
        dest[i] = unit;
    }
}
