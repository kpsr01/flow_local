use std::sync::mpsc::{self, Sender};
use std::thread;
use windows::Win32::Media::Audio::{
    AudioSessionStateActive, IAudioSessionControl2, IAudioSessionManager2, IMMDeviceEnumerator,
    ISimpleAudioVolume, MMDeviceEnumerator, eMultimedia, eRender,
};
use windows::Win32::System::Com::{
    CLSCTX_ALL, COINIT_MULTITHREADED, CoCreateInstance, CoInitializeEx, CoUninitialize,
};
use windows::core::Interface;

enum DuckCmd {
    Duck { target_percent: u8 },
    Restore,
    Shutdown,
}

/// Thread-safe WASAPI session ducker that lowers other apps' audio while dictating
/// and guarantees restoring their original volumes on stop, cancel, or drop.
pub struct AudioDucker {
    tx: Sender<DuckCmd>,
}

impl AudioDucker {
    pub fn start() -> Self {
        let (tx, rx) = mpsc::channel::<DuckCmd>();
        let _ = thread::Builder::new()
            .name("flowlocal-wasapi-duck".into())
            .spawn(move || unsafe {
                let hr = CoInitializeEx(None, COINIT_MULTITHREADED);
                let com_init = hr.is_ok();
                let mut saved: Vec<(ISimpleAudioVolume, f32)> = Vec::new();
                let self_pid = std::process::id();

                while let Ok(cmd) = rx.recv() {
                    match cmd {
                        DuckCmd::Duck { target_percent } => {
                            if !saved.is_empty() {
                                restore_all(&mut saved);
                            }
                            let target = (target_percent.min(100) as f32) / 100.0;
                            saved = duck_active_sessions(self_pid, target);
                        }
                        DuckCmd::Restore => {
                            restore_all(&mut saved);
                        }
                        DuckCmd::Shutdown => {
                            restore_all(&mut saved);
                            break;
                        }
                    }
                }
                restore_all(&mut saved);
                if com_init {
                    CoUninitialize();
                }
            });
        Self { tx }
    }

    pub fn duck(&self, target_percent: u8) {
        let _ = self.tx.send(DuckCmd::Duck { target_percent });
    }

    pub fn restore(&self) {
        let _ = self.tx.send(DuckCmd::Restore);
    }
}

impl Drop for AudioDucker {
    fn drop(&mut self) {
        let _ = self.tx.send(DuckCmd::Shutdown);
    }
}

unsafe fn duck_active_sessions(self_pid: u32, target_vol: f32) -> Vec<(ISimpleAudioVolume, f32)> {
    let mut ducked = Vec::new();
    let Ok(enumerator) = (unsafe {
        CoCreateInstance::<_, IMMDeviceEnumerator>(&MMDeviceEnumerator, None, CLSCTX_ALL)
    }) else {
        return ducked;
    };
    let Ok(device) = (unsafe { enumerator.GetDefaultAudioEndpoint(eRender, eMultimedia) }) else {
        return ducked;
    };
    let Ok(mgr) = (unsafe { device.Activate::<IAudioSessionManager2>(CLSCTX_ALL, None) }) else {
        return ducked;
    };
    let Ok(session_enum) = (unsafe { mgr.GetSessionEnumerator() }) else {
        return ducked;
    };
    let Ok(count) = (unsafe { session_enum.GetCount() }) else {
        return ducked;
    };

    for i in 0..count {
        let Ok(ctrl) = (unsafe { session_enum.GetSession(i) }) else {
            continue;
        };
        let Ok(state) = (unsafe { ctrl.GetState() }) else {
            continue;
        };
        if state != AudioSessionStateActive {
            continue;
        }
        let Ok(ctrl2) = ctrl.cast::<IAudioSessionControl2>() else {
            continue;
        };
        // Skip system sounds and our own process
        if unsafe { ctrl2.IsSystemSoundsSession() }.is_ok() {
            continue;
        }
        let pid = unsafe { ctrl2.GetProcessId() }.unwrap_or(0);
        if pid == 0 || pid == self_pid {
            continue;
        }
        let Ok(vol) = ctrl.cast::<ISimpleAudioVolume>() else {
            continue;
        };
        let Ok(orig) = (unsafe { vol.GetMasterVolume() }) else {
            continue;
        };
        if orig > target_vol + 0.01 {
            if unsafe { vol.SetMasterVolume(target_vol, std::ptr::null()) }.is_ok() {
                ducked.push((vol, orig));
            }
        }
    }
    ducked
}

unsafe fn restore_all(saved: &mut Vec<(ISimpleAudioVolume, f32)>) {
    for (vol, orig) in saved.drain(..) {
        let _ = unsafe { vol.SetMasterVolume(orig.clamp(0.0, 1.0), std::ptr::null()) };
    }
}
