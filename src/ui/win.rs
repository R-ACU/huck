//! Win32 helpers for the UI: finding our viewport windows, no-activate
//! topmost notifications, work area of the monitor under the mouse.

use windows::core::HSTRING;
pub use windows::Win32::Foundation::HWND;
use windows::Win32::Foundation::{POINT, RECT};
use windows::Win32::Graphics::Dwm::{
    DwmSetWindowAttribute, DWMWA_USE_IMMERSIVE_DARK_MODE, DWMWA_WINDOW_CORNER_PREFERENCE, DWMWCP_ROUND,
};
use windows::Win32::Graphics::Gdi::{GetMonitorInfoW, MonitorFromPoint, MONITORINFO, MONITOR_DEFAULTTONEAREST};
use windows::Win32::UI::HiDpi::{GetDpiForMonitor, MDT_EFFECTIVE_DPI};
use windows::Win32::UI::WindowsAndMessaging::{
    FindWindowW, GetCursorPos, GetWindowLongPtrW, SetWindowLongPtrW, SetWindowPos, GWL_EXSTYLE, HWND_TOPMOST,
    SWP_NOACTIVATE, SWP_NOSIZE, WS_EX_NOACTIVATE, WS_EX_TOOLWINDOW,
};

pub fn find_window(title: &str) -> Option<HWND> {
    let t = HSTRING::from(title);
    unsafe { FindWindowW(None, &t).ok().filter(|h| !h.0.is_null()) }
}

/// Rounded corners and dark frame for the main window.
pub fn window_attribs(hwnd: HWND) {
    unsafe {
        let dark: i32 = 1;
        let _ = DwmSetWindowAttribute(hwnd, DWMWA_USE_IMMERSIVE_DARK_MODE, &dark as *const _ as _, 4);
        let corner = DWMWCP_ROUND;
        let _ = DwmSetWindowAttribute(hwnd, DWMWA_WINDOW_CORNER_PREFERENCE, &corner as *const _ as _, 4);
    }
}

/// Notification windows: never take focus, stay above other windows.
/// `tool` additionally keeps the window out of Alt+Tab (anchor window).
pub fn make_noactivate_topmost(hwnd: HWND, tool: bool) {
    unsafe {
        let ex = GetWindowLongPtrW(hwnd, GWL_EXSTYLE);
        let mut add = WS_EX_NOACTIVATE.0 as isize;
        if tool {
            add |= WS_EX_TOOLWINDOW.0 as isize;
        }
        SetWindowLongPtrW(hwnd, GWL_EXSTYLE, ex | add);
        let _ = SetWindowPos(hwnd, Some(HWND_TOPMOST), 0, 0, 0, 0, SWP_NOSIZE | SWP_NOACTIVATE | windows::Win32::UI::WindowsAndMessaging::SWP_NOMOVE);
    }
}

/// Window styles (style, extended style) for traces.
pub fn styles(hwnd: HWND) -> (isize, isize) {
    use windows::Win32::UI::WindowsAndMessaging::GWL_STYLE;
    unsafe { (GetWindowLongPtrW(hwnd, GWL_STYLE), GetWindowLongPtrW(hwnd, GWL_EXSTYLE)) }
}

/// winit keeps `WS_CAPTION | WS_SYSMENU` (and a sizing border) on undecorated
/// windows and only hides them through `WM_NCCALCSIZE`. DWM still renders that
/// frame, and where the client area is transparent it shows: a 1 px border and,
/// for a tool window, a small close button. Strip those styles, turn off DWM's
/// non-client rendering and the Windows 11 border. Returns true when it had to
/// change something (winit may put the styles back; callers check every pass).
pub fn make_frameless(hwnd: HWND) -> bool {
    use windows::Win32::Graphics::Dwm::{DWMNCRP_DISABLED, DWMWA_BORDER_COLOR, DWMWA_NCRENDERING_POLICY};
    use windows::Win32::UI::WindowsAndMessaging::{
        GWL_STYLE, SWP_FRAMECHANGED, SWP_NOMOVE, SWP_NOZORDER, WS_BORDER, WS_CAPTION, WS_DLGFRAME, WS_MAXIMIZEBOX, WS_MINIMIZEBOX, WS_POPUP,
        WS_SYSMENU, WS_THICKFRAME,
    };
    unsafe {
        let style = GetWindowLongPtrW(hwnd, GWL_STYLE);
        let strip = (WS_CAPTION | WS_SYSMENU | WS_THICKFRAME | WS_MINIMIZEBOX | WS_MAXIMIZEBOX | WS_BORDER | WS_DLGFRAME).0 as isize;
        let want = (style & !strip) | WS_POPUP.0 as isize;
        if want == style {
            return false;
        }
        SetWindowLongPtrW(hwnd, GWL_STYLE, want);
        full_client(hwnd);
        let policy = DWMNCRP_DISABLED;
        let _ = DwmSetWindowAttribute(hwnd, DWMWA_NCRENDERING_POLICY, &policy as *const _ as _, 4);
        // DWMWA_COLOR_NONE: no Windows 11 border around the window
        let none: u32 = 0xFFFF_FFFE;
        let _ = DwmSetWindowAttribute(hwnd, DWMWA_BORDER_COLOR, &none as *const _ as _, 4);
        let _ = SetWindowPos(hwnd, None, 0, 0, 0, 0, SWP_FRAMECHANGED | SWP_NOMOVE | SWP_NOSIZE | SWP_NOZORDER | SWP_NOACTIVATE);
        true
    }
}

/// egui-winit turns on winit's "undecorated shadow" for every undecorated
/// window, and winit then moves the client area 1 px down in `WM_NCCALCSIZE`.
/// DWM paints that 1 px strip at the top white (the line over the popup and
/// notifications). Our own `WM_NCCALCSIZE` makes the client area the whole
/// window. Installing it twice only replaces the same subclass.
fn full_client(hwnd: HWND) {
    use windows::Win32::Foundation::{LPARAM, LRESULT, WPARAM};
    use windows::Win32::UI::Shell::{DefSubclassProc, SetWindowSubclass};
    use windows::Win32::UI::WindowsAndMessaging::WM_NCCALCSIZE;
    unsafe extern "system" fn proc(h: HWND, msg: u32, w: WPARAM, l: LPARAM, _id: usize, _data: usize) -> LRESULT {
        if msg == WM_NCCALCSIZE && w.0 != 0 {
            // rgrc[0] is the proposed window rectangle: keep it as the client area
            return LRESULT(0);
        }
        unsafe { DefSubclassProc(h, msg, w, l) }
    }
    unsafe {
        let _ = SetWindowSubclass(hwnd, Some(proc), 0x4855_434B, 0);
    }
}

/// Clip a window to a rectangle (window coordinates, physical px), or remove
/// the clip. Outside the region clicks reach the windows below.
pub fn set_region(hwnd: HWND, r: Option<RECT>) {
    use windows::Win32::Graphics::Gdi::{CreateRectRgn, SetWindowRgn, HRGN};
    unsafe {
        match r {
            Some(r) => {
                let rgn = CreateRectRgn(r.left, r.top, r.right, r.bottom);
                // the window owns the region from here on
                let _ = SetWindowRgn(hwnd, Some(rgn), true);
            }
            None => {
                let _ = SetWindowRgn(hwnd, None::<HRGN>, true);
            }
        }
    }
}

/// Move a window (physical pixels), keep it topmost, never activate.
pub fn set_topmost_pos(hwnd: HWND, x: i32, y: i32) {
    unsafe {
        let _ = SetWindowPos(hwnd, Some(HWND_TOPMOST), x, y, 0, 0, SWP_NOSIZE | SWP_NOACTIVATE);
    }
}

/// Work area (taskbar excluded) of the monitor under the mouse pointer, in
/// physical pixels, plus that monitor's scale factor.
pub fn work_area_at_cursor() -> (RECT, f32) {
    unsafe {
        let mut pt = POINT::default();
        let _ = GetCursorPos(&mut pt);
        let mon = MonitorFromPoint(pt, MONITOR_DEFAULTTONEAREST);
        let mut mi = MONITORINFO {
            cbSize: std::mem::size_of::<MONITORINFO>() as u32,
            ..Default::default()
        };
        let rect = if GetMonitorInfoW(mon, &mut mi).as_bool() {
            mi.rcWork
        } else {
            RECT {
                left: 0,
                top: 0,
                right: 1920,
                bottom: 1040,
            }
        };
        let (mut dx, mut dy) = (96u32, 96u32);
        let _ = GetDpiForMonitor(mon, MDT_EFFECTIVE_DPI, &mut dx, &mut dy);
        (rect, dx as f32 / 96.0)
    }
}

/// Visible top-level window of this process with exactly this title.
pub fn find_own_window(title: &str) -> Option<HWND> {
    use windows::core::BOOL;
    use windows::Win32::Foundation::LPARAM;
    use windows::Win32::UI::WindowsAndMessaging::{EnumWindows, GetWindowTextW, GetWindowThreadProcessId};
    struct Ctx {
        pid: u32,
        title: Vec<u16>,
        found: Option<HWND>,
    }
    unsafe extern "system" fn cb(h: HWND, l: LPARAM) -> BOOL {
        let ctx = &mut *(l.0 as *mut Ctx);
        let mut pid = 0u32;
        GetWindowThreadProcessId(h, Some(&mut pid));
        if pid == ctx.pid {
            let mut buf = [0u16; 256];
            let n = GetWindowTextW(h, &mut buf) as usize;
            if buf[..n] == ctx.title[..] {
                ctx.found = Some(h);
                return BOOL(0);
            }
        }
        BOOL(1)
    }
    let mut ctx = Ctx {
        pid: std::process::id(),
        title: title.encode_utf16().collect(),
        found: None,
    };
    unsafe {
        let _ = EnumWindows(Some(cb), LPARAM(&mut ctx as *mut Ctx as isize));
    }
    ctx.found
}

/// Work area and monitor rectangle (physical px: left, top, right, bottom)
/// and scale of the monitor at `pt` (the mouse pointer for `None`).
pub fn monitor_at(pt: Option<(i32, i32)>) -> ([i32; 4], [i32; 4], f32) {
    unsafe {
        let mut p = POINT::default();
        match pt {
            Some((x, y)) => p = POINT { x, y },
            None => {
                let _ = GetCursorPos(&mut p);
            }
        }
        let mon = MonitorFromPoint(p, MONITOR_DEFAULTTONEAREST);
        let mut mi = MONITORINFO {
            cbSize: std::mem::size_of::<MONITORINFO>() as u32,
            ..Default::default()
        };
        let r = |r: RECT| [r.left, r.top, r.right, r.bottom];
        let (work, full) = if GetMonitorInfoW(mon, &mut mi).as_bool() {
            (r(mi.rcWork), r(mi.rcMonitor))
        } else {
            ([0, 0, 1920, 1040], [0, 0, 1920, 1080])
        };
        let (mut dx, mut dy) = (96u32, 96u32);
        let _ = GetDpiForMonitor(mon, MDT_EFFECTIVE_DPI, &mut dx, &mut dy);
        (work, full, dx as f32 / 96.0)
    }
}

/// Window rectangle (physical px: left, top, right, bottom).
pub fn window_rect(hwnd: HWND) -> Option<[i32; 4]> {
    use windows::Win32::UI::WindowsAndMessaging::GetWindowRect;
    let mut r = RECT::default();
    unsafe { GetWindowRect(hwnd, &mut r) }.ok()?;
    Some([r.left, r.top, r.right, r.bottom])
}

/// Move and size a window (physical px), keep it topmost, never activate.
pub fn set_topmost_rect(hwnd: HWND, r: [i32; 4]) {
    unsafe {
        let _ = SetWindowPos(hwnd, Some(HWND_TOPMOST), r[0], r[1], r[2] - r[0], r[3] - r[1], SWP_NOACTIVATE);
    }
}

/// Show a hidden window without taking the focus.
pub fn show_noactivate(hwnd: HWND) {
    use windows::Win32::UI::WindowsAndMessaging::{ShowWindow, SW_SHOWNOACTIVATE};
    unsafe {
        let _ = ShowWindow(hwnd, SW_SHOWNOACTIVATE);
    }
}

/// The tray popup: topmost, out of Alt+Tab and the taskbar, but it may take
/// focus (it was opened on purpose; unlike notifications).
pub fn make_popup(hwnd: HWND) {
    unsafe {
        let ex = GetWindowLongPtrW(hwnd, GWL_EXSTYLE);
        SetWindowLongPtrW(hwnd, GWL_EXSTYLE, (ex | WS_EX_TOOLWINDOW.0 as isize) & !(WS_EX_NOACTIVATE.0 as isize));
    }
}

/// Bring our own window to the front and give it the keyboard focus. Works
/// when the service allowed us the foreground (tray click) or we have it.
pub fn activate(hwnd: HWND) -> bool {
    use windows::Win32::UI::WindowsAndMessaging::{BringWindowToTop, SetForegroundWindow};
    unsafe {
        let _ = BringWindowToTop(hwnd);
        SetForegroundWindow(hwnd).as_bool()
    }
}

/// Is our window the foreground window?
pub fn is_foreground(hwnd: HWND) -> bool {
    use windows::Win32::UI::WindowsAndMessaging::GetForegroundWindow;
    unsafe { GetForegroundWindow() == hwnd }
}

/// The window Ctrl+V was last pressed in (0: none).
static PASTE: std::sync::atomic::AtomicIsize = std::sync::atomic::AtomicIsize::new(0);

/// Watch a window for Ctrl+V (and Shift+Insert). egui-winit turns that key
/// into a text paste only and drops it when the clipboard holds no text, so
/// files copied in Explorer would never arrive. The key still goes on to
/// winit. Installing it twice only replaces the same subclass.
pub fn watch_paste(hwnd: HWND) {
    use windows::Win32::Foundation::{LPARAM, LRESULT, WPARAM};
    use windows::Win32::UI::Input::KeyboardAndMouse::{GetKeyState, VK_CONTROL, VK_INSERT, VK_MENU, VK_SHIFT, VK_V};
    use windows::Win32::UI::Shell::{DefSubclassProc, SetWindowSubclass};
    use windows::Win32::UI::WindowsAndMessaging::WM_KEYDOWN;
    unsafe extern "system" fn proc(h: HWND, msg: u32, w: WPARAM, l: LPARAM, _id: usize, _data: usize) -> LRESULT {
        if msg == WM_KEYDOWN && (l.0 >> 30) & 1 == 0 {
            let down = |k: u16| unsafe { GetKeyState(k as i32) } < 0;
            let key = w.0 as u16;
            let ctrl_v = key == VK_V.0 && down(VK_CONTROL.0) && !down(VK_MENU.0) && !down(VK_SHIFT.0);
            let shift_ins = key == VK_INSERT.0 && down(VK_SHIFT.0) && !down(VK_CONTROL.0);
            if ctrl_v || shift_ins {
                PASTE.store(h.0 as isize, std::sync::atomic::Ordering::Relaxed);
            }
        }
        unsafe { DefSubclassProc(h, msg, w, l) }
    }
    unsafe {
        let _ = SetWindowSubclass(hwnd, Some(proc), 0x4855_5056, 0);
    }
}

/// Was Ctrl+V pressed in this window since the last call?
pub fn take_paste(hwnd: HWND) -> bool {
    use std::sync::atomic::Ordering::Relaxed;
    PASTE.compare_exchange(hwnd.0 as isize, 0, Relaxed, Relaxed).is_ok()
}
