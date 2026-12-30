use std::path::Path;
use windows::Win32::Foundation::{CloseHandle, HANDLE, HWND};
use windows::Win32::Security::{
    GetSidSubAuthority, GetSidSubAuthorityCount, GetTokenInformation, TOKEN_MANDATORY_LABEL,
    TOKEN_QUERY, TokenIntegrityLevel,
};
use windows::Win32::System::Threading::{
    AttachThreadInput, GetCurrentProcess, GetCurrentThreadId, OpenProcess, OpenProcessToken,
    PROCESS_NAME_WIN32, PROCESS_QUERY_LIMITED_INFORMATION, QueryFullProcessImageNameW,
};
use windows::Win32::UI::Input::KeyboardAndMouse::SetFocus;
use windows::Win32::UI::WindowsAndMessaging::{
    GUITHREADINFO, GetForegroundWindow, GetGUIThreadInfo, GetWindowThreadProcessId, IsWindow,
    SetForegroundWindow,
};

#[derive(Clone, Debug)]
pub struct ActiveTarget {
    pub hwnd: isize,
    pub focus_hwnd: isize,
    pub process_id: u32,
    pub process_name: String,
    pub is_terminal: bool,
    pub is_injection_safe: bool,
}

impl ActiveTarget {
    pub fn capture() -> Option<Self> {
        unsafe {
            let hwnd = GetForegroundWindow();
            if hwnd.0.is_null() {
                return None;
            }
            let mut pid = 0u32;
            let tid = GetWindowThreadProcessId(hwnd, Some(&mut pid));
            if pid == 0 {
                return None;
            }

            let mut gui = GUITHREADINFO {
                cbSize: std::mem::size_of::<GUITHREADINFO>() as u32,
                ..Default::default()
            };
            let focus_hwnd = if GetGUIThreadInfo(tid, &mut gui).is_ok() && !gui.hwndFocus.0.is_null()
            {
                gui.hwndFocus.0 as isize
            } else {
                hwnd.0 as isize
            };

            let process_name = query_process_name(pid).unwrap_or_else(|| "unknown".into());
            let is_terminal = is_terminal_process(&process_name);
            let self_rid = current_process_integrity_rid();
            let target_rid = process_integrity_rid(pid);
            let is_injection_safe = match (self_rid, target_rid) {
                (Some(me), Some(target)) => target <= me,
                _ => false,
            };

            Some(Self {
                hwnd: hwnd.0 as isize,
                focus_hwnd,
                process_id: pid,
                process_name,
                is_terminal,
                is_injection_safe,
            })
        }
    }

    pub fn restore_and_validate(&self) -> bool {
        if !self.is_injection_safe || self.hwnd == 0 || self.process_id == 0 {
            return false;
        }
        unsafe {
            let hwnd = HWND(self.hwnd as *mut _);
            if !IsWindow(hwnd).as_bool() {
                return false;
            }
            let mut pid = 0u32;
            let target_tid = GetWindowThreadProcessId(hwnd, Some(&mut pid));
            if pid != self.process_id {
                return false;
            }
            if GetForegroundWindow() != hwnd {
                let current_tid = GetCurrentThreadId();
                let attached = target_tid != 0
                    && target_tid != current_tid
                    && AttachThreadInput(current_tid, target_tid, true).as_bool();
                let _ = SetForegroundWindow(hwnd);
                if self.focus_hwnd != 0 {
                    let focus = HWND(self.focus_hwnd as *mut _);
                    if IsWindow(focus).as_bool() {
                        let _ = SetFocus(focus);
                    }
                }
                if attached {
                    let _ = AttachThreadInput(current_tid, target_tid, false);
                }
                std::thread::sleep(std::time::Duration::from_millis(25));
            }
            let fg = GetForegroundWindow();
            let mut fg_pid = 0u32;
            GetWindowThreadProcessId(fg, Some(&mut fg_pid));
            fg_pid == self.process_id
        }
    }
}

fn is_terminal_process(name: &str) -> bool {
    matches!(
        name.to_ascii_lowercase().as_str(),
        "windowsterminal.exe"
            | "wt.exe"
            | "cmd.exe"
            | "powershell.exe"
            | "pwsh.exe"
            | "conhost.exe"
            | "mintty.exe"
            | "wezterm-gui.exe"
            | "alacritty.exe"
            | "kitty.exe"
            | "hyper.exe"
            | "tabby.exe"
    )
}

fn query_process_name(pid: u32) -> Option<String> {
    unsafe {
        let handle = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid).ok()?;
        let mut buf = vec![0u16; 1024];
        let mut len = buf.len() as u32;
        let ok = QueryFullProcessImageNameW(
            handle,
            PROCESS_NAME_WIN32,
            windows::core::PWSTR(buf.as_mut_ptr()),
            &mut len,
        )
        .is_ok();
        let _ = CloseHandle(handle);
        if !ok || len == 0 {
            return None;
        }
        let full = String::from_utf16_lossy(&buf[..len as usize]);
        Path::new(&full)
            .file_name()
            .map(|n| n.to_string_lossy().to_string())
    }
}

fn current_process_integrity_rid() -> Option<u32> {
    unsafe { token_integrity_rid(GetCurrentProcess()) }
}

fn process_integrity_rid(pid: u32) -> Option<u32> {
    unsafe {
        let handle = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid).ok()?;
        let rid = token_integrity_rid(handle);
        let _ = CloseHandle(handle);
        rid
    }
}

unsafe fn token_integrity_rid(process: HANDLE) -> Option<u32> {
    let mut token = HANDLE::default();
    if unsafe { OpenProcessToken(process, TOKEN_QUERY, &mut token) }.is_err() {
        return None;
    }
    let mut needed = 0u32;
    let _ = unsafe { GetTokenInformation(token, TokenIntegrityLevel, None, 0, &mut needed) };
    if needed == 0 {
        let _ = unsafe { CloseHandle(token) };
        return None;
    }
    let mut buf = vec![0u8; needed as usize];
    let ok = unsafe {
        GetTokenInformation(
            token,
            TokenIntegrityLevel,
            Some(buf.as_mut_ptr() as *mut _),
            needed,
            &mut needed,
        )
    }
    .is_ok();
    let _ = unsafe { CloseHandle(token) };
    if !ok {
        return None;
    }
    let label = unsafe { &*(buf.as_ptr() as *const TOKEN_MANDATORY_LABEL) };
    let sid = label.Label.Sid;
    let count = unsafe { *GetSidSubAuthorityCount(sid) };
    if count == 0 {
        return None;
    }
    Some(unsafe { *GetSidSubAuthority(sid, (count - 1) as u32) })
}
