use std::sync::OnceLock;
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU8, Ordering};
use std::sync::mpsc::Sender;
use std::thread;
use windows::Win32::Foundation::{LPARAM, LRESULT, WPARAM};
use windows::Win32::System::Threading::GetCurrentThreadId;
use windows::Win32::UI::Input::KeyboardAndMouse::{
    VK_ESCAPE, VK_LCONTROL, VK_LMENU, VK_LSHIFT, VK_LWIN, VK_RCONTROL, VK_RMENU, VK_RSHIFT,
    VK_RWIN,
};
use windows::Win32::UI::WindowsAndMessaging::{
    CallNextHookEx, DispatchMessageW, GetMessageW, HHOOK, KBDLLHOOKSTRUCT, MSG, PostThreadMessageW,
    SetWindowsHookExW, TranslateMessage, UnhookWindowsHookEx, WH_KEYBOARD_LL, WM_KEYDOWN,
    WM_KEYUP, WM_QUIT, WM_SYSKEYDOWN, WM_SYSKEYUP,
};

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum HotkeyEvent {
    Pressed,
    Released,
    Cancelled,
}

const BIT_CTRL: u8 = 1 << 0;
const BIT_ALT: u8 = 1 << 1;
const BIT_SHIFT: u8 = 1 << 2;
const BIT_WIN: u8 = 1 << 3;

struct HookShared {
    tx: Sender<HotkeyEvent>,
    required_mask: AtomicU8,
    pressed: AtomicBool,
    down_slots: AtomicU8,
}

static HOOK_STATE: OnceLock<HookShared> = OnceLock::new();

pub struct GlobalHotkey {
    thread_id: AtomicU32,
}

impl GlobalHotkey {
    pub fn start(modifiers: &[String], tx: Sender<HotkeyEvent>) -> Result<Self, String> {
        let mask = modifiers_to_mask(modifiers);
        let shared = HookShared {
            tx,
            required_mask: AtomicU8::new(mask),
            pressed: AtomicBool::new(false),
            down_slots: AtomicU8::new(0),
        };
        let _ = HOOK_STATE.set(shared);
        if let Some(existing) = HOOK_STATE.get() {
            existing.required_mask.store(mask, Ordering::SeqCst);
        }

        let (ready_tx, ready_rx) = std::sync::mpsc::channel::<Result<u32, String>>();
        thread::Builder::new()
            .name("flowlocal-hotkey".into())
            .spawn(move || unsafe {
                let tid = GetCurrentThreadId();
                let hook = match SetWindowsHookExW(WH_KEYBOARD_LL, Some(hook_proc), None, 0) {
                    Ok(h) => h,
                    Err(e) => {
                        let _ = ready_tx.send(Err(format!("SetWindowsHookExW failed: {e}")));
                        return;
                    }
                };
                let _ = ready_tx.send(Ok(tid));

                let mut msg = MSG::default();
                while GetMessageW(&mut msg, None, 0, 0).as_bool() {
                    let _ = TranslateMessage(&msg);
                    DispatchMessageW(&msg);
                }
                let _ = UnhookWindowsHookEx(hook);
            })
            .map_err(|e| format!("Failed to spawn hotkey thread: {e}"))?;

        let tid = ready_rx
            .recv()
            .map_err(|_| "Hotkey thread exited unexpectedly".to_string())??;

        Ok(Self {
            thread_id: AtomicU32::new(tid),
        })
    }

    pub fn update_modifiers(&self, modifiers: &[String]) {
        if let Some(state) = HOOK_STATE.get() {
            let mask = modifiers_to_mask(modifiers);
            state.required_mask.store(mask, Ordering::SeqCst);
            if state.pressed.load(Ordering::SeqCst)
                && !is_satisfied(state.down_slots.load(Ordering::SeqCst), mask)
            {
                state.pressed.store(false, Ordering::SeqCst);
                let _ = state.tx.send(HotkeyEvent::Released);
            }
        }
    }
}

impl Drop for GlobalHotkey {
    fn drop(&mut self) {
        let tid = self.thread_id.load(Ordering::SeqCst);
        if tid != 0 {
            unsafe {
                let _ = PostThreadMessageW(tid, WM_QUIT, WPARAM(0), LPARAM(0));
            }
        }
    }
}

pub fn modifiers_to_mask(modifiers: &[String]) -> u8 {
    let mut mask = 0u8;
    for m in modifiers {
        match m.trim().to_ascii_lowercase().as_str() {
            "ctrl" | "control" => mask |= BIT_CTRL,
            "alt" | "menu" => mask |= BIT_ALT,
            "shift" => mask |= BIT_SHIFT,
            "win" | "windows" => mask |= BIT_WIN,
            _ => {}
        }
    }
    if mask == 0 {
        BIT_CTRL | BIT_WIN
    } else {
        mask
    }
}

fn is_satisfied(down_slots: u8, required_mask: u8) -> bool {
    let active_groups = ((down_slots & 0b0000_0011 != 0) as u8 * BIT_CTRL)
        | ((down_slots & 0b0000_1100 != 0) as u8 * BIT_ALT)
        | ((down_slots & 0b0011_0000 != 0) as u8 * BIT_SHIFT)
        | ((down_slots & 0b1100_0000 != 0) as u8 * BIT_WIN);
    (active_groups & required_mask) == required_mask
}

fn modifier_slot(vk: u16) -> Option<u8> {
    if vk == VK_LCONTROL.0 {
        Some(0)
    } else if vk == VK_RCONTROL.0 {
        Some(1)
    } else if vk == VK_LMENU.0 {
        Some(2)
    } else if vk == VK_RMENU.0 {
        Some(3)
    } else if vk == VK_LSHIFT.0 {
        Some(4)
    } else if vk == VK_RSHIFT.0 {
        Some(5)
    } else if vk == VK_LWIN.0 {
        Some(6)
    } else if vk == VK_RWIN.0 {
        Some(7)
    } else {
        None
    }
}

unsafe extern "system" fn hook_proc(code: i32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    if code >= 0
        && let Some(state) = HOOK_STATE.get()
    {
        let msg = wparam.0 as u32;
        let down = msg == WM_KEYDOWN || msg == WM_SYSKEYDOWN;
        let up = msg == WM_KEYUP || msg == WM_SYSKEYUP;
        if down || up {
            let info = unsafe { &*(lparam.0 as *const KBDLLHOOKSTRUCT) };
            let vk = info.vkCode as u16;
            if let Some(slot) = modifier_slot(vk) {
                let bit = 1u8 << slot;
                if down {
                    state.down_slots.fetch_or(bit, Ordering::SeqCst);
                } else {
                    state.down_slots.fetch_and(!bit, Ordering::SeqCst);
                }
            }

            let down_slots = state.down_slots.load(Ordering::SeqCst);
            let req = state.required_mask.load(Ordering::SeqCst);
            let was_pressed = state.pressed.load(Ordering::SeqCst);

            if down && vk == VK_ESCAPE.0 {
                let _ = state.tx.send(HotkeyEvent::Cancelled);
            } else if !was_pressed && is_satisfied(down_slots, req) {
                state.pressed.store(true, Ordering::SeqCst);
                let _ = state.tx.send(HotkeyEvent::Pressed);
            } else if was_pressed && !is_satisfied(down_slots, req) {
                state.pressed.store(false, Ordering::SeqCst);
                let _ = state.tx.send(HotkeyEvent::Released);
            }
        }
    }
    unsafe { CallNextHookEx(HHOOK::default(), code, wparam, lparam) }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn modifier_mask_and_satisfaction() {
        let mask = modifiers_to_mask(&["Ctrl".into(), "Win".into()]);
        assert!(!is_satisfied(0b0000_0001, mask)); // Ctrl only
        assert!(is_satisfied(0b0100_0001, mask)); // LCtrl + LWin
        assert!(is_satisfied(0b1000_0010, mask)); // RCtrl + RWin
    }
}
