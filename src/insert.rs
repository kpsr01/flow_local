use crate::target::ActiveTarget;
use std::ptr;
use std::time::{Duration, Instant};
use windows::Win32::Foundation::{HANDLE, HGLOBAL};
use windows::Win32::System::DataExchange::{
    CloseClipboard, EmptyClipboard, GetClipboardData, GetClipboardSequenceNumber, OpenClipboard,
    SetClipboardData,
};
use windows::Win32::System::Memory::{GMEM_MOVEABLE, GlobalAlloc, GlobalLock, GlobalUnlock};
use windows::Win32::UI::Input::KeyboardAndMouse::{
    GetAsyncKeyState, INPUT, INPUT_0, INPUT_KEYBOARD, KEYBDINPUT, KEYEVENTF_KEYUP,
    KEYEVENTF_UNICODE, SendInput, VIRTUAL_KEY, VK_BACK, VK_CONTROL, VK_INSERT, VK_LCONTROL,
    VK_LMENU, VK_LSHIFT, VK_LWIN, VK_MENU, VK_RCONTROL, VK_RETURN, VK_RMENU, VK_RSHIFT, VK_RWIN,
    VK_SHIFT, VK_V, VK_Z,
};

const CF_UNICODETEXT: u32 = 13;

#[derive(Clone, Debug)]
pub struct InsertionOutcome {
    pub inserted: bool,
    pub method: &'static str,
    pub error: Option<String>,
}

pub fn insert_text(target: Option<&ActiveTarget>, text: &str) -> InsertionOutcome {
    if text.is_empty() {
        return InsertionOutcome {
            inserted: false,
            method: "none",
            error: Some("Empty transcript".into()),
        };
    }

    let Some(target) = target else {
        let _ = set_clipboard_text(text);
        return InsertionOutcome {
            inserted: false,
            method: "clipboard",
            error: Some("No target window; copied to clipboard".into()),
        };
    };

    if !target.restore_and_validate() {
        let _ = set_clipboard_text(text);
        return InsertionOutcome {
            inserted: false,
            method: "clipboard",
            error: Some("Target unavailable or elevated; copied to clipboard".into()),
        };
    }

    wait_for_modifiers_released(Duration::from_millis(350));

    if try_clipboard_paste(text, target.is_terminal).is_ok() {
        return InsertionOutcome {
            inserted: true,
            method: "paste",
            error: None,
        };
    }

    if !target.is_terminal && try_send_unicode(text).is_ok() {
        return InsertionOutcome {
            inserted: true,
            method: "sendinput",
            error: None,
        };
    }

    let _ = set_clipboard_text(text);
    InsertionOutcome {
        inserted: false,
        method: "clipboard",
        error: Some("Could not paste; text copied to clipboard".into()),
    }
}

/// Undo the most recent paste inside the target window (Ctrl+Z for GUI apps,
/// or exact Backspace count for terminals where Ctrl+Z suspends processes).
pub fn undo_last_paste(target: &ActiveTarget, char_count: usize) -> bool {
    if !target.restore_and_validate() {
        return false;
    }
    wait_for_modifiers_released(Duration::from_millis(250));
    if target.is_terminal {
        send_backspaces(char_count.min(400)).is_ok()
    } else {
        send_key_chord(VK_CONTROL, VK_Z).is_ok()
    }
}

/// Replace the most recent paste in-place with a re-rolled variant.
pub fn replace_last_paste(
    target: &ActiveTarget,
    prev_char_count: usize,
    new_text: &str,
) -> InsertionOutcome {
    if !undo_last_paste(target, prev_char_count) {
        let _ = set_clipboard_text(new_text);
        return InsertionOutcome {
            inserted: false,
            method: "clipboard",
            error: Some("Could not refocus target; re-rolled text copied".into()),
        };
    }
    std::thread::sleep(Duration::from_millis(55));
    insert_text(Some(target), new_text)
}

/// Send Enter key after a paste when opt-in spoken "send it" is triggered.
pub fn send_enter_key() -> Result<(), String> {
    std::thread::sleep(Duration::from_millis(45));
    let inputs = [key_input(VK_RETURN, false), key_input(VK_RETURN, true)];
    let sent = unsafe { SendInput(&inputs, std::mem::size_of::<INPUT>() as i32) };
    if sent as usize == inputs.len() {
        Ok(())
    } else {
        Err("SendInput failed for Enter key".into())
    }
}

pub fn copy_to_clipboard(text: &str) -> Result<(), String> {
    set_clipboard_text(text)
}

pub fn get_clipboard_text() -> Option<String> {
    open_clipboard_retry().ok()?;
    let result = unsafe {
        let handle = GetClipboardData(CF_UNICODETEXT).ok();
        let text = handle.and_then(|h| {
            let ptr = GlobalLock(HGLOBAL(h.0)) as *const u16;
            if ptr.is_null() {
                return None;
            }
            let mut len = 0usize;
            while *ptr.add(len) != 0 {
                len += 1;
            }
            let slice = std::slice::from_raw_parts(ptr, len);
            let s = String::from_utf16_lossy(slice);
            let _ = GlobalUnlock(HGLOBAL(h.0));
            Some(s)
        });
        let _ = CloseClipboard();
        text
    };
    result
}

fn try_clipboard_paste(text: &str, is_terminal: bool) -> Result<(), String> {
    let previous = get_clipboard_text();
    set_clipboard_text(text)?;
    let seq_after_set = unsafe { GetClipboardSequenceNumber() };

    if is_terminal {
        send_key_chord(VK_SHIFT, VK_INSERT)?;
    } else {
        send_key_chord(VK_CONTROL, VK_V)?;
    }

    // Give target app a brief window to read clipboard before restoring previous text.
    std::thread::sleep(Duration::from_millis(90));
    if let Some(prev) = previous {
        let seq_now = unsafe { GetClipboardSequenceNumber() };
        if seq_now == seq_after_set {
            let _ = set_clipboard_text(&prev);
        }
    }
    Ok(())
}

fn wait_for_modifiers_released(timeout: Duration) {
    let deadline = Instant::now() + timeout;
    let keys = [
        VK_LCONTROL,
        VK_RCONTROL,
        VK_LMENU,
        VK_RMENU,
        VK_LSHIFT,
        VK_RSHIFT,
        VK_LWIN,
        VK_RWIN,
        VK_MENU,
    ];
    while Instant::now() < deadline {
        let any_down = keys
            .iter()
            .any(|vk| unsafe { (GetAsyncKeyState(vk.0 as i32) as u16 & 0x8000) != 0 });
        if !any_down {
            return;
        }
        std::thread::sleep(Duration::from_millis(12));
    }
}

fn send_key_chord(modifier: VIRTUAL_KEY, key: VIRTUAL_KEY) -> Result<(), String> {
    let inputs = [
        key_input(modifier, false),
        key_input(key, false),
        key_input(key, true),
        key_input(modifier, true),
    ];
    let sent = unsafe { SendInput(&inputs, std::mem::size_of::<INPUT>() as i32) };
    if sent as usize == inputs.len() {
        Ok(())
    } else {
        Err("SendInput failed for key chord".into())
    }
}

fn send_backspaces(count: usize) -> Result<(), String> {
    if count == 0 {
        return Ok(());
    }
    let mut inputs = Vec::with_capacity(count * 2);
    for _ in 0..count {
        inputs.push(key_input(VK_BACK, false));
        inputs.push(key_input(VK_BACK, true));
    }
    let sent = unsafe { SendInput(&inputs, std::mem::size_of::<INPUT>() as i32) };
    if sent as usize == inputs.len() {
        Ok(())
    } else {
        Err("SendInput failed for backspaces".into())
    }
}

fn key_input(vk: VIRTUAL_KEY, up: bool) -> INPUT {
    INPUT {
        r#type: INPUT_KEYBOARD,
        Anonymous: INPUT_0 {
            ki: KEYBDINPUT {
                wVk: vk,
                wScan: 0,
                dwFlags: if up {
                    KEYEVENTF_KEYUP
                } else {
                    Default::default()
                },
                time: 0,
                dwExtraInfo: 0,
            },
        },
    }
}

fn try_send_unicode(text: &str) -> Result<(), String> {
    let mut inputs = Vec::with_capacity(text.len() * 2);
    for unit in text.encode_utf16() {
        inputs.push(INPUT {
            r#type: INPUT_KEYBOARD,
            Anonymous: INPUT_0 {
                ki: KEYBDINPUT {
                    wVk: VIRTUAL_KEY(0),
                    wScan: unit,
                    dwFlags: KEYEVENTF_UNICODE,
                    time: 0,
                    dwExtraInfo: 0,
                },
            },
        });
        inputs.push(INPUT {
            r#type: INPUT_KEYBOARD,
            Anonymous: INPUT_0 {
                ki: KEYBDINPUT {
                    wVk: VIRTUAL_KEY(0),
                    wScan: unit,
                    dwFlags: KEYEVENTF_UNICODE | KEYEVENTF_KEYUP,
                    time: 0,
                    dwExtraInfo: 0,
                },
            },
        });
    }
    let sent = unsafe { SendInput(&inputs, std::mem::size_of::<INPUT>() as i32) };
    if sent as usize == inputs.len() {
        Ok(())
    } else {
        Err("SendInput failed for Unicode text".into())
    }
}

fn open_clipboard_retry() -> Result<(), String> {
    for _ in 0..10 {
        if unsafe { OpenClipboard(None) }.is_ok() {
            return Ok(());
        }
        std::thread::sleep(Duration::from_millis(12));
    }
    Err("OpenClipboard timed out".into())
}

fn set_clipboard_text(text: &str) -> Result<(), String> {
    let wide: Vec<u16> = text.encode_utf16().chain(std::iter::once(0)).collect();
    let bytes = wide.len() * std::mem::size_of::<u16>();

    open_clipboard_retry()?;
    unsafe {
        if EmptyClipboard().is_err() {
            let _ = CloseClipboard();
            return Err("EmptyClipboard failed".into());
        }
        let Ok(hmem) = GlobalAlloc(GMEM_MOVEABLE, bytes) else {
            let _ = CloseClipboard();
            return Err("GlobalAlloc failed".into());
        };
        let dst = GlobalLock(hmem) as *mut u16;
        if dst.is_null() {
            let _ = CloseClipboard();
            return Err("GlobalLock failed".into());
        }
        ptr::copy_nonoverlapping(wide.as_ptr(), dst, wide.len());
        let _ = GlobalUnlock(hmem);
        if SetClipboardData(CF_UNICODETEXT, HANDLE(hmem.0)).is_err() {
            let _ = CloseClipboard();
            return Err("SetClipboardData failed".into());
        }
        let _ = CloseClipboard();
    }
    Ok(())
}
