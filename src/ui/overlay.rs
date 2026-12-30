use crate::state::DictationState;
use crate::ui::{pcwstr, to_wide};
use std::ptr;
use windows::Win32::Foundation::{COLORREF, HINSTANCE, HWND, LPARAM, LRESULT, POINT, RECT, SIZE, WPARAM};
use windows::Win32::Graphics::Gdi::{
    AC_SRC_ALPHA, AC_SRC_OVER, BI_RGB, BITMAPINFO, BITMAPINFOHEADER, BLENDFUNCTION,
    CLEARTYPE_QUALITY, CreateCompatibleDC, CreateDIBSection, CreateFontW, DIB_RGB_COLORS,
    DT_CENTER, DT_LEFT, DT_NOPREFIX, DT_SINGLELINE, DT_VCENTER, DeleteDC, DeleteObject, DrawTextW,
    FW_NORMAL, FW_SEMIBOLD, GetDC, ReleaseDC, SelectObject, SetBkMode, SetTextColor, TRANSPARENT,
};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::Controls::WM_MOUSELEAVE;
use windows::Win32::UI::HiDpi::GetDpiForWindow;
use windows::Win32::UI::Input::KeyboardAndMouse::{
    ReleaseCapture, SetCapture, TME_LEAVE, TRACKMOUSEEVENT, TrackMouseEvent,
};
use windows::Win32::UI::WindowsAndMessaging::{
    CS_HREDRAW, CS_VREDRAW, CreateWindowExW, DefWindowProcW, DestroyWindow, GWLP_USERDATA,
    GetCursorPos, GetWindowLongPtrW, GetWindowRect, IDC_HAND, LoadCursorW, MA_NOACTIVATE,
    RegisterClassW, SPI_GETWORKAREA, SW_SHOWNOACTIVATE, SWP_NOACTIVATE, SWP_NOSIZE, SWP_NOZORDER,
    SetWindowLongPtrW, SetWindowPos, ShowWindow, SystemParametersInfoW, ULW_ALPHA,
    UpdateLayeredWindow, WM_LBUTTONDOWN, WM_LBUTTONUP, WM_MOUSEACTIVATE, WM_MOUSEMOVE,
    WM_RBUTTONUP, WNDCLASSW, WS_EX_LAYERED, WS_EX_NOACTIVATE, WS_EX_TOOLWINDOW, WS_EX_TOPMOST,
    WS_POPUP,
};

const OVERLAY_CLASS: &str = "FlowLocalOverlayPill";
const BAR_MULTIPLIERS: [f32; 5] = [0.45, 0.72, 1.0, 0.72, 0.45];
const SHADOW_PAD: i32 = 16;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum OverlayAction {
    StartRecording,
    StopRecording,
    CancelRecording,
    OpenApp,
    ExitApp,
    ShowMenu,
    Moved(i32, i32),
}

#[derive(Clone, Debug)]
pub struct OverlaySnapshot {
    pub state: DictationState,
    pub audio_level: f32,
    pub elapsed_secs: u64,
    pub tick: u32,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum HitRegion {
    None,
    MiniBody,
    MiniExit,
    CancelBtn,
    AcceptBtn,
    OpenAppBtn,
}

struct InteractiveState {
    hovered: bool,
    hover_region: HitRegion,
    tracking_leave: bool,
    mouse_down: bool,
    dragging: bool,
    down_cursor: POINT,
    down_win: POINT,
    down_region: HitRegion,
    // Hit boxes in window-client pixel coordinates updated on each render
    pill_rect: RECT,
    exit_rect: RECT,
    cancel_rect: RECT,
    accept_rect: RECT,
    open_app_rect: RECT,
    is_mini: bool,
    on_action: Box<dyn Fn(OverlayAction)>,
}

pub struct OverlayWindow {
    hwnd: HWND,
    state_ptr: *mut InteractiveState,
    anchor_x: i32,
    anchor_bottom_y: i32,
    bar_heights: [f32; 5],
    last_snap: Option<OverlaySnapshot>,
    dpi_scale: f32,
}

impl OverlayWindow {
    pub fn create(
        initial_pos: Option<(i32, i32)>,
        on_action: Box<dyn Fn(OverlayAction)>,
    ) -> Result<Self, String> {
        unsafe {
            let hinstance: HINSTANCE = GetModuleHandleW(None)
                .map_err(|e| format!("GetModuleHandleW failed: {e}"))?
                .into();
            let class_name = to_wide(OVERLAY_CLASS);
            let wc = WNDCLASSW {
                style: CS_HREDRAW | CS_VREDRAW,
                lpfnWndProc: Some(overlay_wnd_proc),
                hInstance: hinstance,
                hCursor: LoadCursorW(None, IDC_HAND).unwrap_or_default(),
                lpszClassName: pcwstr(&class_name),
                ..Default::default()
            };
            RegisterClassW(&wc);

            let title = to_wide("FlowLocal dictation status");
            let hwnd = CreateWindowExW(
                WS_EX_TOPMOST | WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE | WS_EX_LAYERED,
                pcwstr(&class_name),
                pcwstr(&title),
                WS_POPUP,
                0,
                0,
                100,
                50,
                None,
                None,
                hinstance,
                None,
            )
            .map_err(|e| format!("CreateWindowExW overlay failed: {e}"))?;

            let dpi = GetDpiForWindow(hwnd);
            let dpi_scale = if dpi == 0 { 1.0 } else { dpi as f32 / 96.0 };

            let work = work_area();
            let gap = (6.0 * dpi_scale).round() as i32;
            let (anchor_x, anchor_bottom_y) = initial_pos.unwrap_or_else(|| {
                let cx = work.left + (work.right - work.left) / 2;
                let by = work.bottom - gap;
                (cx, by)
            });

            let state = Box::new(InteractiveState {
                hovered: false,
                hover_region: HitRegion::None,
                tracking_leave: false,
                mouse_down: false,
                dragging: false,
                down_cursor: POINT::default(),
                down_win: POINT::default(),
                down_region: HitRegion::None,
                pill_rect: RECT::default(),
                exit_rect: RECT::default(),
                cancel_rect: RECT::default(),
                accept_rect: RECT::default(),
                open_app_rect: RECT::default(),
                is_mini: true,
                on_action,
            });
            let state_ptr = Box::into_raw(state);
            SetWindowLongPtrW(hwnd, GWLP_USERDATA, state_ptr as isize);

            let _ = ShowWindow(hwnd, SW_SHOWNOACTIVATE);

            Ok(Self {
                hwnd,
                state_ptr,
                anchor_x,
                anchor_bottom_y,
                bar_heights: [4.0; 5],
                last_snap: None,
                dpi_scale,
            })
        }
    }

    pub fn update_anchor(&mut self, anchor_x: i32, anchor_bottom_y: i32) {
        self.anchor_x = anchor_x;
        self.anchor_bottom_y = anchor_bottom_y;
    }

    pub fn render(&mut self, snap: &OverlaySnapshot) {
        self.last_snap = Some(snap.clone());
        self.advance_waveform(snap);

        let s = self.dpi_scale;
        let pad = (SHADOW_PAD as f32 * s).round() as i32;

        // Exact warm-ember obsidian pill geometry matching original OverlayWindow.xaml
        let (pill_w, pill_h) = match &snap.state {
            DictationState::Idle => ((68.0 * s).round() as i32, (24.0 * s).round() as i32),
            DictationState::Recording(_) => ((188.0 * s).round() as i32, (42.0 * s).round() as i32),
            DictationState::Transcribing => ((84.0 * s).round() as i32, (42.0 * s).round() as i32),
            DictationState::Initializing(msg) => {
                let w = (120.0 + (msg.len().min(32) as f32) * 6.5).clamp(160.0, 290.0);
                ((w * s).round() as i32, (42.0 * s).round() as i32)
            }
            DictationState::Done(msg) => {
                let w = (74.0 + (msg.len().min(28) as f32) * 6.5).clamp(140.0, 250.0);
                ((w * s).round() as i32, (42.0 * s).round() as i32)
            }
            DictationState::Error(msg) => {
                let w = (96.0 + (msg.len().min(34) as f32) * 6.3).clamp(170.0, 310.0);
                ((w * s).round() as i32, (42.0 * s).round() as i32)
            }
        };

        let win_w = pill_w + pad * 2;
        let win_h = pill_h + pad * 2;

        let work = work_area();
        let margin = (10.0 * s).round() as i32;
        let pill_x = (self.anchor_x - pill_w / 2).clamp(
            work.left + margin,
            (work.right - pill_w - margin).max(work.left + margin),
        );
        let pill_y = (self.anchor_bottom_y - pill_h).clamp(
            work.top + margin,
            (work.bottom - pill_h - margin).max(work.top + margin),
        );
        let win_x = pill_x - pad;
        let win_y = pill_y - pad;

        unsafe {
            let st = &mut *self.state_ptr;
            st.is_mini = matches!(snap.state, DictationState::Idle);
            st.pill_rect = RECT {
                left: pad,
                top: pad,
                right: pad + pill_w,
                bottom: pad + pill_h,
            };

            let btn_sz = (26.0 * s).round() as i32;
            let btn_y = pad + (pill_h - btn_sz) / 2;
            let exit_sz = (16.0 * s).round() as i32;
            st.exit_rect = if st.is_mini && st.hovered {
                RECT {
                    left: pad + pill_w - exit_sz / 2 - (2.0 * s) as i32,
                    top: pad - exit_sz / 2 + (2.0 * s) as i32,
                    right: pad + pill_w + exit_sz / 2 - (2.0 * s) as i32,
                    bottom: pad + exit_sz / 2 + (2.0 * s) as i32,
                }
            } else {
                RECT::default()
            };

            if matches!(snap.state, DictationState::Recording(_)) {
                let inset = (9.0 * s).round() as i32;
                st.cancel_rect = RECT {
                    left: pad + inset,
                    top: btn_y,
                    right: pad + inset + btn_sz,
                    bottom: btn_y + btn_sz,
                };
                st.accept_rect = RECT {
                    left: pad + pill_w - inset - btn_sz,
                    top: btn_y,
                    right: pad + pill_w - inset,
                    bottom: btn_y + btn_sz,
                };
                st.open_app_rect = RECT::default();
            } else if matches!(snap.state, DictationState::Error(_)) {
                let inset = (9.0 * s).round() as i32;
                st.open_app_rect = RECT {
                    left: pad + pill_w - inset - btn_sz,
                    top: btn_y,
                    right: pad + pill_w - inset,
                    bottom: btn_y + btn_sz,
                };
                st.cancel_rect = RECT::default();
                st.accept_rect = RECT::default();
            } else {
                st.cancel_rect = RECT::default();
                st.accept_rect = RECT::default();
                st.open_app_rect = RECT::default();
            }

            paint_overlay(
                self.hwnd,
                win_x,
                win_y,
                win_w,
                win_h,
                pad,
                pill_w,
                pill_h,
                s,
                snap,
                &self.bar_heights,
                st,
            );
        }
    }

    pub fn repaint_hover(&mut self) {
        if let Some(snap) = self.last_snap.clone() {
            self.render(&snap);
        }
    }

    fn advance_waveform(&mut self, snap: &OverlaySnapshot) {
        if !matches!(snap.state, DictationState::Recording(_)) {
            self.bar_heights = [4.0; 5];
            return;
        }
        let lvl = snap.audio_level.clamp(0.0, 1.0);
        for (i, h) in self.bar_heights.iter_mut().enumerate() {
            let ripple = ((snap.tick as f32 * 0.42) + i as f32 * 0.95).sin().abs();
            let energy = (lvl * 0.85 + 0.12 * ripple).clamp(0.0, 1.0);
            let target = 4.0 + (18.0 - 4.0) * (energy * BAR_MULTIPLIERS[i]);
            *h = *h * 0.55 + target * 0.45;
        }
    }
}

impl Drop for OverlayWindow {
    fn drop(&mut self) {
        unsafe {
            SetWindowLongPtrW(self.hwnd, GWLP_USERDATA, 0);
            let _ = DestroyWindow(self.hwnd);
            if !self.state_ptr.is_null() {
                drop(Box::from_raw(self.state_ptr));
                self.state_ptr = ptr::null_mut();
            }
        }
    }
}

fn work_area() -> RECT {
    unsafe {
        let mut rect = RECT {
            left: 0,
            top: 0,
            right: 1920,
            bottom: 1040,
        };
        let _ = SystemParametersInfoW(
            SPI_GETWORKAREA,
            0,
            Some(&mut rect as *mut RECT as *mut _),
            Default::default(),
        );
        rect
    }
}

#[allow(clippy::too_many_arguments)]
unsafe fn paint_overlay(
    hwnd: HWND,
    win_x: i32,
    win_y: i32,
    win_w: i32,
    win_h: i32,
    pad: i32,
    pill_w: i32,
    pill_h: i32,
    s: f32,
    snap: &OverlaySnapshot,
    bar_heights: &[f32; 5],
    st: &InteractiveState,
) {
    unsafe {
        let screen_dc = GetDC(None);
        let mem_dc = CreateCompatibleDC(screen_dc);

        let bmi = BITMAPINFO {
            bmiHeader: BITMAPINFOHEADER {
                biSize: std::mem::size_of::<BITMAPINFOHEADER>() as u32,
                biWidth: win_w,
                biHeight: -win_h,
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
            let _ = ReleaseDC(None, screen_dc);
            return;
        };
        let old_bmp = SelectObject(mem_dc, hbmp);

        let pixel_count = (win_w * win_h) as usize;
        let pixels = std::slice::from_raw_parts_mut(bits as *mut u32, pixel_count);
        pixels.fill(0);

        let radius = (14.0 * s).min(pill_h as f32 / 2.0);

        // Soft obsidian drop shadow + pill body (#F2151518) + warm ember border (#B3FF6B3D)
        draw_pill_with_shadow(
            pixels,
            win_w,
            win_h,
            pad as f32,
            pad as f32,
            pill_w as f32,
            pill_h as f32,
            radius,
            (0x15, 0x15, 0x18, 0xF2),
            (0xFF, 0x6B, 0x3D, 0xB3),
            s,
        );

        let mut text_draws: Vec<(RECT, String, &'static str, i32, bool, COLORREF, u32)> = Vec::new();

        match &snap.state {
            DictationState::Idle => {
                // Resting Mini pill: clean ember-outlined obsidian capsule + tiny hover X exit
                if st.hovered && st.exit_rect.right > st.exit_rect.left {
                    let cx = (st.exit_rect.left + st.exit_rect.right) as f32 * 0.5;
                    let cy = (st.exit_rect.top + st.exit_rect.bottom) as f32 * 0.5;
                    let r = (st.exit_rect.right - st.exit_rect.left) as f32 * 0.5;
                    let bg = if st.hover_region == HitRegion::MiniExit {
                        (0x38, 0x38, 0x42, 0xF0)
                    } else {
                        (0x22, 0x22, 0x28, 0xE6)
                    };
                    draw_circle_over(pixels, win_w, win_h, cx, cy, r, bg);
                    draw_x_glyph(pixels, win_w, win_h, cx, cy, 3.0 * s, (0xF2, 0xF0, 0xEC, 0xFF));
                }
            }
            DictationState::Recording(_) => {
                // Left Cancel circle button (X)
                draw_round_btn(
                    pixels,
                    win_w,
                    win_h,
                    st.cancel_rect,
                    if st.hover_region == HitRegion::CancelBtn {
                        (0x46, 0x46, 0x52, 0xE0)
                    } else {
                        (0x28, 0x28, 0x30, 0xD8)
                    },
                );
                let cx = (st.cancel_rect.left + st.cancel_rect.right) as f32 * 0.5;
                let cy = (st.cancel_rect.top + st.cancel_rect.bottom) as f32 * 0.5;
                draw_x_glyph(pixels, win_w, win_h, cx, cy, 4.2 * s, (0xC8, 0xC4, 0xBC, 0xFF));

                // Right Accept/Finish circle button (Warm Ember #FF7C48 + dark check)
                draw_round_btn(
                    pixels,
                    win_w,
                    win_h,
                    st.accept_rect,
                    if st.hover_region == HitRegion::AcceptBtn {
                        (0xFF, 0x85, 0x5F, 0xFF)
                    } else {
                        (0xFF, 0x7C, 0x48, 0xFF)
                    },
                );
                let ax = (st.accept_rect.left + st.accept_rect.right) as f32 * 0.5;
                let ay = (st.accept_rect.top + st.accept_rect.bottom) as f32 * 0.5;
                draw_check_glyph(pixels, win_w, win_h, ax, ay, 4.8 * s, (0x23, 0x11, 0x08, 0xFF));

                // Center: 5 ember waveform bars + mono duration
                let bar_w = (3.5 * s).max(2.5);
                let bar_gap = 3.0 * s;
                let total_bars_w = 5.0 * bar_w + 4.0 * bar_gap;
                let content_left = st.cancel_rect.right as f32 + 12.0 * s;
                let mid_y = pad as f32 + pill_h as f32 * 0.5;

                for (i, &bh_dip) in bar_heights.iter().enumerate() {
                    let bh = (bh_dip * s).clamp(3.5 * s, 18.0 * s);
                    let bx = content_left + i as f32 * (bar_w + bar_gap);
                    let by = mid_y - bh * 0.5;
                    let col = if i == 2 {
                        (0xFF, 0x85, 0x5F, 0xFF)
                    } else {
                        (0xFF, 0x6B, 0x3D, 0xFF)
                    };
                    draw_capsule_over(pixels, win_w, win_h, bx, by, bar_w, bh, col);
                }

                let mins = snap.elapsed_secs / 60;
                let secs = snap.elapsed_secs % 60;
                let time_rect = RECT {
                    left: (content_left + total_bars_w + 8.0 * s).round() as i32,
                    top: pad,
                    right: st.accept_rect.left - (6.0 * s).round() as i32,
                    bottom: pad + pill_h,
                };
                text_draws.push((
                    time_rect,
                    format!("{mins}:{secs:02}"),
                    "Cascadia Mono",
                    (-11.5 * s).round() as i32,
                    false,
                    rgb_to_colorref(0xA8, 0xA4, 0x9C),
                    (DT_LEFT | DT_VCENTER | DT_SINGLELINE | DT_NOPREFIX).0,
                ));
            }
            DictationState::Transcribing => {
                // 3 warm-gray staggered pulsing thinking dots (#A8A49C)
                let cx = pad as f32 + pill_w as f32 * 0.5;
                let cy = pad as f32 + pill_h as f32 * 0.5;
                let spacing = 11.0 * s;
                let r = 2.8 * s;
                for idx in 0..3 {
                    let phase = (snap.tick as f32 * 0.24) - (idx as f32 * 0.9);
                    let op = 0.28 + 0.72 * (0.5 + 0.5 * phase.sin());
                    let a = (op * 255.0).round() as u8;
                    let dx = (idx as f32 - 1.0) * spacing;
                    draw_circle_over(pixels, win_w, win_h, cx + dx, cy, r, (0xA8, 0xA4, 0x9C, a));
                }
            }
            DictationState::Initializing(msg) => {
                let rect = RECT {
                    left: pad + (14.0 * s).round() as i32,
                    top: pad,
                    right: pad + pill_w - (14.0 * s).round() as i32,
                    bottom: pad + pill_h,
                };
                text_draws.push((
                    rect,
                    truncate(msg, 34),
                    "Segoe UI",
                    (-12.5 * s).round() as i32,
                    true,
                    rgb_to_colorref(0xF2, 0xF0, 0xEC),
                    (DT_CENTER | DT_VCENTER | DT_SINGLELINE | DT_NOPREFIX).0,
                ));
            }
            DictationState::Done(msg) => {
                let ix = pad as f32 + 20.0 * s;
                let iy = pad as f32 + pill_h as f32 * 0.5;
                draw_check_glyph(pixels, win_w, win_h, ix, iy, 5.0 * s, (0x4C, 0xC3, 0x8A, 0xFF));
                let rect = RECT {
                    left: pad + (34.0 * s).round() as i32,
                    top: pad,
                    right: pad + pill_w - (12.0 * s).round() as i32,
                    bottom: pad + pill_h,
                };
                text_draws.push((
                    rect,
                    truncate(msg, 28),
                    "Segoe UI",
                    (-12.5 * s).round() as i32,
                    true,
                    rgb_to_colorref(0xF2, 0xF0, 0xEC),
                    (DT_LEFT | DT_VCENTER | DT_SINGLELINE | DT_NOPREFIX).0,
                ));
            }
            DictationState::Error(msg) => {
                let ix = pad as f32 + 18.0 * s;
                let iy = pad as f32 + pill_h as f32 * 0.5;
                draw_circle_over(pixels, win_w, win_h, ix, iy, 4.2 * s, (0xFF, 0xB3, 0x5C, 0xFF));
                draw_round_btn(
                    pixels,
                    win_w,
                    win_h,
                    st.open_app_rect,
                    if st.hover_region == HitRegion::OpenAppBtn {
                        (0x46, 0x46, 0x52, 0xE0)
                    } else {
                        (0x28, 0x28, 0x30, 0xD8)
                    },
                );
                let rect = RECT {
                    left: pad + (30.0 * s).round() as i32,
                    top: pad,
                    right: st.open_app_rect.left - (6.0 * s).round() as i32,
                    bottom: pad + pill_h,
                };
                text_draws.push((
                    rect,
                    truncate(msg, 34),
                    "Segoe UI",
                    (-12.0 * s).round() as i32,
                    true,
                    rgb_to_colorref(0xF2, 0xF0, 0xEC),
                    (DT_LEFT | DT_VCENTER | DT_SINGLELINE | DT_NOPREFIX).0,
                ));
                text_draws.push((
                    st.open_app_rect,
                    "\u{E713}".to_string(),
                    "Segoe Fluent Icons",
                    (-11.0 * s).round() as i32,
                    false,
                    rgb_to_colorref(0xC8, 0xC4, 0xBC),
                    (DT_CENTER | DT_VCENTER | DT_SINGLELINE | DT_NOPREFIX).0,
                ));
            }
        }

        if !text_draws.is_empty() {
            let saved_alpha: Vec<u8> = pixels.iter().map(|&p| (p >> 24) as u8).collect();
            let saved_pixels: Vec<u32> = pixels.to_vec();
            SetBkMode(mem_dc, TRANSPARENT);
            for (mut rect, text, face, height, bold, color, flags) in text_draws {
                let face_w = to_wide(face);
                let font = CreateFontW(
                    height,
                    0,
                    0,
                    0,
                    if bold { FW_SEMIBOLD.0 as i32 } else { FW_NORMAL.0 as i32 },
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
                let old_font = SelectObject(mem_dc, font);
                SetTextColor(mem_dc, color);
                let mut wide: Vec<u16> = text.encode_utf16().collect();
                DrawTextW(
                    mem_dc,
                    &mut wide,
                    &mut rect,
                    windows::Win32::Graphics::Gdi::DRAW_TEXT_FORMAT(flags),
                );
                SelectObject(mem_dc, old_font);
                let _ = DeleteObject(font);
            }
            for idx in 0..pixel_count {
                if pixels[idx] != saved_pixels[idx] {
                    let a = saved_alpha[idx].max(242) as u32;
                    let r = ((pixels[idx] >> 16) & 0xFF) * a / 255;
                    let g = ((pixels[idx] >> 8) & 0xFF) * a / 255;
                    let b = (pixels[idx] & 0xFF) * a / 255;
                    pixels[idx] = (a << 24) | (r << 16) | (g << 8) | b;
                }
            }
        }

        let dst_pt = POINT { x: win_x, y: win_y };
        let size = SIZE {
            cx: win_w,
            cy: win_h,
        };
        let src_pt = POINT { x: 0, y: 0 };
        let blend = BLENDFUNCTION {
            BlendOp: AC_SRC_OVER as u8,
            BlendFlags: 0,
            SourceConstantAlpha: 255,
            AlphaFormat: AC_SRC_ALPHA as u8,
        };
        let _ = UpdateLayeredWindow(
            hwnd,
            screen_dc,
            Some(&dst_pt),
            Some(&size),
            mem_dc,
            Some(&src_pt),
            COLORREF(0),
            Some(&blend),
            ULW_ALPHA,
        );

        SelectObject(mem_dc, old_bmp);
        let _ = DeleteObject(hbmp);
        let _ = DeleteDC(mem_dc);
        let _ = ReleaseDC(None, screen_dc);
    }
}

fn rgb_to_colorref(r: u8, g: u8, b: u8) -> COLORREF {
    COLORREF((r as u32) | ((g as u32) << 8) | ((b as u32) << 16))
}

fn blend_over(dst: u32, sr: u8, sg: u8, sb: u8, sa: u8) -> u32 {
    if sa == 0 {
        return dst;
    }
    let sa_f = sa as f32 / 255.0;
    let inv = 1.0 - sa_f;
    let da = ((dst >> 24) & 0xFF) as f32 / 255.0;
    let dr = ((dst >> 16) & 0xFF) as f32;
    let dg = ((dst >> 8) & 0xFF) as f32;
    let db = (dst & 0xFF) as f32;

    let out_a = (sa_f + da * inv).clamp(0.0, 1.0);
    let out_r = (sr as f32 * sa_f + dr * inv).clamp(0.0, 255.0) as u32;
    let out_g = (sg as f32 * sa_f + dg * inv).clamp(0.0, 255.0) as u32;
    let out_b = (sb as f32 * sa_f + db * inv).clamp(0.0, 255.0) as u32;
    (((out_a * 255.0).round() as u32) << 24) | (out_r << 16) | (out_g << 8) | out_b
}

fn sdf_round_rect(px: f32, py: f32, rx: f32, ry: f32, rw: f32, rh: f32, radius: f32) -> f32 {
    let cx = rx + rw * 0.5;
    let cy = ry + rh * 0.5;
    let hx = (rw * 0.5 - radius).max(0.0);
    let hy = (rh * 0.5 - radius).max(0.0);
    let qx = (px - cx).abs() - hx;
    let qy = (py - cy).abs() - hy;
    let ox = qx.max(0.0);
    let oy = qy.max(0.0);
    (ox * ox + oy * oy).sqrt() + qx.max(qy).min(0.0) - radius
}

#[allow(clippy::too_many_arguments)]
fn draw_pill_with_shadow(
    pixels: &mut [u32],
    w: i32,
    h: i32,
    rx: f32,
    ry: f32,
    rw: f32,
    rh: f32,
    radius: f32,
    fill: (u8, u8, u8, u8),
    border: (u8, u8, u8, u8),
    scale: f32,
) {
    let shadow_offset_y = 4.0 * scale;
    let shadow_spread = 11.0 * scale;
    let border_w = 1.2 * scale;

    for y in 0..h {
        for x in 0..w {
            let px = x as f32 + 0.5;
            let py = y as f32 + 0.5;
            let idx = (y * w + x) as usize;

            let sd = sdf_round_rect(px, py - shadow_offset_y, rx, ry, rw, rh, radius);
            if sd > 0.0 && sd < shadow_spread {
                let t = 1.0 - (sd / shadow_spread);
                let sa = (t * t * 110.0) as u8;
                pixels[idx] = blend_over(pixels[idx], 0, 0, 0, sa);
            }

            let d = sdf_round_rect(px, py, rx, ry, rw, rh, radius);
            if d < 0.8 {
                let fill_cov = (0.5 - d).clamp(0.0, 1.0);
                if fill_cov > 0.0 {
                    pixels[idx] = blend_over(
                        pixels[idx],
                        fill.0,
                        fill.1,
                        fill.2,
                        (fill.3 as f32 * fill_cov) as u8,
                    );
                }
                if d > -border_w - 0.5 {
                    let inner = ((d + border_w + 0.5) / 1.0).clamp(0.0, 1.0);
                    let outer = (0.5 - d).clamp(0.0, 1.0);
                    let bcov = inner.min(outer);
                    if bcov > 0.0 {
                        pixels[idx] = blend_over(
                            pixels[idx],
                            border.0,
                            border.1,
                            border.2,
                            (border.3 as f32 * bcov) as u8,
                        );
                    }
                }
            }
        }
    }
}

fn draw_round_btn(pixels: &mut [u32], w: i32, h: i32, rect: RECT, color: (u8, u8, u8, u8)) {
    if rect.right <= rect.left {
        return;
    }
    let cx = (rect.left + rect.right) as f32 * 0.5;
    let cy = (rect.top + rect.bottom) as f32 * 0.5;
    let r = (rect.right - rect.left) as f32 * 0.5;
    draw_circle_over(pixels, w, h, cx, cy, r, color);
}

fn draw_circle_over(
    pixels: &mut [u32],
    w: i32,
    h: i32,
    cx: f32,
    cy: f32,
    r: f32,
    color: (u8, u8, u8, u8),
) {
    let x0 = ((cx - r - 2.0).floor() as i32).max(0);
    let x1 = ((cx + r + 2.0).ceil() as i32).min(w - 1);
    let y0 = ((cy - r - 2.0).floor() as i32).max(0);
    let y1 = ((cy + r + 2.0).ceil() as i32).min(h - 1);
    for y in y0..=y1 {
        for x in x0..=x1 {
            let dx = x as f32 + 0.5 - cx;
            let dy = y as f32 + 0.5 - cy;
            let d = (dx * dx + dy * dy).sqrt() - r;
            let cov = (0.5 - d).clamp(0.0, 1.0);
            if cov > 0.0 {
                let idx = (y * w + x) as usize;
                pixels[idx] = blend_over(
                    pixels[idx],
                    color.0,
                    color.1,
                    color.2,
                    (color.3 as f32 * cov) as u8,
                );
            }
        }
    }
}

fn draw_capsule_over(
    pixels: &mut [u32],
    w: i32,
    h: i32,
    rx: f32,
    ry: f32,
    rw: f32,
    rh: f32,
    color: (u8, u8, u8, u8),
) {
    let radius = rw.min(rh) * 0.5;
    let x0 = ((rx - 1.0).floor() as i32).max(0);
    let x1 = ((rx + rw + 1.0).ceil() as i32).min(w - 1);
    let y0 = ((ry - 1.0).floor() as i32).max(0);
    let y1 = ((ry + rh + 1.0).ceil() as i32).min(h - 1);
    for y in y0..=y1 {
        for x in x0..=x1 {
            let d = sdf_round_rect(x as f32 + 0.5, y as f32 + 0.5, rx, ry, rw, rh, radius);
            let cov = (0.5 - d).clamp(0.0, 1.0);
            if cov > 0.0 {
                let idx = (y * w + x) as usize;
                pixels[idx] = blend_over(
                    pixels[idx],
                    color.0,
                    color.1,
                    color.2,
                    (color.3 as f32 * cov) as u8,
                );
            }
        }
    }
}

fn draw_segment_over(
    pixels: &mut [u32],
    w: i32,
    h: i32,
    x1: f32,
    y1: f32,
    x2: f32,
    y2: f32,
    thickness: f32,
    color: (u8, u8, u8, u8),
) {
    let r = thickness * 0.5;
    let min_x = ((x1.min(x2) - r - 2.0).floor() as i32).max(0);
    let max_x = ((x1.max(x2) + r + 2.0).ceil() as i32).min(w - 1);
    let min_y = ((y1.min(y2) - r - 2.0).floor() as i32).max(0);
    let max_y = ((y1.max(y2) + r + 2.0).ceil() as i32).min(h - 1);
    let vx = x2 - x1;
    let vy = y2 - y1;
    let len_sq = (vx * vx + vy * vy).max(1e-6);

    for y in min_y..=max_y {
        for x in min_x..=max_x {
            let px = x as f32 + 0.5;
            let py = y as f32 + 0.5;
            let t = (((px - x1) * vx + (py - y1) * vy) / len_sq).clamp(0.0, 1.0);
            let dx = px - (x1 + t * vx);
            let dy = py - (y1 + t * vy);
            let d = (dx * dx + dy * dy).sqrt() - r;
            let cov = (0.5 - d).clamp(0.0, 1.0);
            if cov > 0.0 {
                let idx = (y * w + x) as usize;
                pixels[idx] = blend_over(
                    pixels[idx],
                    color.0,
                    color.1,
                    color.2,
                    (color.3 as f32 * cov) as u8,
                );
            }
        }
    }
}

fn draw_x_glyph(pixels: &mut [u32], w: i32, h: i32, cx: f32, cy: f32, half: f32, color: (u8, u8, u8, u8)) {
    draw_segment_over(pixels, w, h, cx - half, cy - half, cx + half, cy + half, 1.6, color);
    draw_segment_over(pixels, w, h, cx + half, cy - half, cx - half, cy + half, 1.6, color);
}

fn draw_check_glyph(pixels: &mut [u32], w: i32, h: i32, cx: f32, cy: f32, half: f32, color: (u8, u8, u8, u8)) {
    draw_segment_over(
        pixels,
        w,
        h,
        cx - half * 0.85,
        cy + half * 0.05,
        cx - half * 0.15,
        cy + half * 0.72,
        1.9,
        color,
    );
    draw_segment_over(
        pixels,
        w,
        h,
        cx - half * 0.15,
        cy + half * 0.72,
        cx + half * 0.92,
        cy - half * 0.62,
        1.9,
        color,
    );
}

fn pt_in_rect(x: i32, y: i32, r: RECT) -> bool {
    r.right > r.left && x >= r.left && x <= r.right && y >= r.top && y <= r.bottom
}

fn hit_test(st: &InteractiveState, x: i32, y: i32) -> HitRegion {
    if pt_in_rect(x, y, st.exit_rect) {
        HitRegion::MiniExit
    } else if pt_in_rect(x, y, st.cancel_rect) {
        HitRegion::CancelBtn
    } else if pt_in_rect(x, y, st.accept_rect) {
        HitRegion::AcceptBtn
    } else if pt_in_rect(x, y, st.open_app_rect) {
        HitRegion::OpenAppBtn
    } else if st.is_mini && pt_in_rect(x, y, st.pill_rect) {
        HitRegion::MiniBody
    } else {
        HitRegion::None
    }
}

fn truncate(s: &str, max_chars: usize) -> String {
    if s.chars().count() <= max_chars {
        s.to_string()
    } else {
        let mut out: String = s.chars().take(max_chars.saturating_sub(1)).collect();
        out.push('…');
        out
    }
}

unsafe extern "system" fn overlay_wnd_proc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    unsafe {
        let ptr = GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *mut InteractiveState;
        match msg {
            WM_MOUSEACTIVATE => LRESULT(MA_NOACTIVATE as isize),
            WM_MOUSEMOVE => {
                if !ptr.is_null() {
                    let st = &mut *ptr;
                    let lx = (lparam.0 & 0xFFFF) as i16 as i32;
                    let ly = ((lparam.0 >> 16) & 0xFFFF) as i16 as i32;

                    if !st.tracking_leave {
                        let mut tme = TRACKMOUSEEVENT {
                            cbSize: std::mem::size_of::<TRACKMOUSEEVENT>() as u32,
                            dwFlags: TME_LEAVE,
                            hwndTrack: hwnd,
                            dwHoverTime: 0,
                        };
                        let _ = TrackMouseEvent(&mut tme);
                        st.tracking_leave = true;
                    }

                    if st.mouse_down {
                        let mut cursor = POINT::default();
                        let _ = GetCursorPos(&mut cursor);
                        let dx = cursor.x - st.down_cursor.x;
                        let dy = cursor.y - st.down_cursor.y;
                        if !st.dragging && (dx.abs() > 5 || dy.abs() > 5) {
                            st.dragging = true;
                        }
                        if st.dragging {
                            let _ = SetWindowPos(
                                hwnd,
                                None,
                                st.down_win.x + dx,
                                st.down_win.y + dy,
                                0,
                                0,
                                SWP_NOSIZE | SWP_NOZORDER | SWP_NOACTIVATE,
                            );
                        }
                    } else {
                        let prev_hovered = st.hovered;
                        let prev_region = st.hover_region;
                        st.hovered = true;
                        st.hover_region = hit_test(st, lx, ly);
                        if !prev_hovered || prev_region != st.hover_region {
                            // Trigger lightweight repaint via Moved/hover notification handled in main timer
                            (st.on_action)(OverlayAction::Moved(i32::MIN, i32::MIN));
                        }
                    }
                }
                LRESULT(0)
            }
            WM_MOUSELEAVE => {
                if !ptr.is_null() {
                    let st = &mut *ptr;
                    st.tracking_leave = false;
                    st.hovered = false;
                    st.hover_region = HitRegion::None;
                    (st.on_action)(OverlayAction::Moved(i32::MIN, i32::MIN));
                }
                LRESULT(0)
            }
            WM_LBUTTONDOWN => {
                if !ptr.is_null() {
                    let st = &mut *ptr;
                    let lx = (lparam.0 & 0xFFFF) as i16 as i32;
                    let ly = ((lparam.0 >> 16) & 0xFFFF) as i16 as i32;
                    let mut cursor = POINT::default();
                    let mut rect = RECT::default();
                    let _ = GetCursorPos(&mut cursor);
                    let _ = GetWindowRect(hwnd, &mut rect);
                    st.mouse_down = true;
                    st.dragging = false;
                    st.down_cursor = cursor;
                    st.down_win = POINT {
                        x: rect.left,
                        y: rect.top,
                    };
                    st.down_region = hit_test(st, lx, ly);
                    SetCapture(hwnd);
                }
                LRESULT(0)
            }
            WM_LBUTTONUP => {
                if !ptr.is_null() {
                    let st = &mut *ptr;
                    if st.mouse_down {
                        st.mouse_down = false;
                        let _ = ReleaseCapture();
                        if st.dragging {
                            st.dragging = false;
                            let mut rect = RECT::default();
                            if GetWindowRect(hwnd, &mut rect).is_ok() {
                                let anchor_x = rect.left + (st.pill_rect.left + st.pill_rect.right) / 2;
                                let anchor_bottom_y = rect.top + st.pill_rect.bottom;
                                (st.on_action)(OverlayAction::Moved(anchor_x, anchor_bottom_y));
                            }
                        } else {
                            let lx = (lparam.0 & 0xFFFF) as i16 as i32;
                            let ly = ((lparam.0 >> 16) & 0xFFFF) as i16 as i32;
                            let up_region = hit_test(st, lx, ly);
                            if up_region == st.down_region {
                                match up_region {
                                    HitRegion::MiniBody => (st.on_action)(OverlayAction::StartRecording),
                                    HitRegion::MiniExit => (st.on_action)(OverlayAction::ExitApp),
                                    HitRegion::CancelBtn => (st.on_action)(OverlayAction::CancelRecording),
                                    HitRegion::AcceptBtn => (st.on_action)(OverlayAction::StopRecording),
                                    HitRegion::OpenAppBtn => (st.on_action)(OverlayAction::OpenApp),
                                    HitRegion::None => {}
                                }
                            }
                        }
                    }
                }
                LRESULT(0)
            }
            WM_RBUTTONUP => {
                if !ptr.is_null() {
                    let st = &*ptr;
                    (st.on_action)(OverlayAction::ShowMenu);
                }
                LRESULT(0)
            }
            _ => DefWindowProcW(hwnd, msg, wparam, lparam),
        }
    }
}
