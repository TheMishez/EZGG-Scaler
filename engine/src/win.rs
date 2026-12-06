//! Small Win32 helpers: window enumeration, process names, client-area geometry.

use serde::{Deserialize, Serialize};
use std::ffi::c_void;
use windows::core::PWSTR;
use windows::Win32::Foundation::{CloseHandle, BOOL, HWND, LPARAM, POINT, RECT, TRUE};
use windows::Win32::Graphics::Dwm::{
    DwmGetWindowAttribute, DWMWA_CLOAKED, DWMWA_EXTENDED_FRAME_BOUNDS,
};
use windows::Win32::Graphics::Gdi::{
    ClientToScreen, GetMonitorInfoW, MonitorFromWindow, MONITORINFO, MONITOR_DEFAULTTONEAREST,
};
use windows::Win32::System::Threading::{
    GetCurrentProcessId, OpenProcess, QueryFullProcessImageNameW, PROCESS_NAME_WIN32,
    PROCESS_QUERY_LIMITED_INFORMATION,
};
use windows::Win32::UI::WindowsAndMessaging::{
    EnumWindows, GetClientRect, GetForegroundWindow, GetWindowLongW, GetWindowTextLengthW,
    GetWindowTextW, GetWindowThreadProcessId, IsIconic, IsWindow, IsWindowVisible, GWL_EXSTYLE,
    WS_EX_TOOLWINDOW,
};

/// A window the user can pick to scale.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct WindowInfo {
    /// Raw HWND value (fits in a JS number).
    pub hwnd: i64,
    pub title: String,
    pub exe: String,
}

pub fn hwnd_from(raw: i64) -> HWND {
    HWND(raw as isize as *mut c_void)
}

pub fn hwnd_raw(hwnd: HWND) -> i64 {
    hwnd.0 as isize as i64
}

pub fn foreground_window() -> i64 {
    unsafe { hwnd_raw(GetForegroundWindow()) }
}

pub fn is_window(hwnd: HWND) -> bool {
    unsafe { IsWindow(hwnd).as_bool() }
}

pub fn is_minimized(hwnd: HWND) -> bool {
    unsafe { IsIconic(hwnd).as_bool() }
}

pub fn window_title(hwnd: HWND) -> String {
    unsafe {
        let len = GetWindowTextLengthW(hwnd);
        if len <= 0 {
            return String::new();
        }
        let mut buf = vec![0u16; len as usize + 1];
        let n = GetWindowTextW(hwnd, &mut buf);
        String::from_utf16_lossy(&buf[..n.max(0) as usize])
    }
}

fn window_pid(hwnd: HWND) -> u32 {
    let mut pid = 0u32;
    unsafe {
        GetWindowThreadProcessId(hwnd, Some(&mut pid));
    }
    pid
}

/// File name of the process that owns `hwnd`, e.g. `cs2.exe`. Lower-cased.
pub fn window_exe(hwnd: HWND) -> String {
    let pid = window_pid(hwnd);
    if pid == 0 {
        return String::new();
    }
    unsafe {
        let Ok(handle) = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid) else {
            return String::new();
        };
        let mut buf = vec![0u16; 1024];
        let mut size = buf.len() as u32;
        let ok = QueryFullProcessImageNameW(
            handle,
            PROCESS_NAME_WIN32,
            PWSTR(buf.as_mut_ptr()),
            &mut size,
        )
        .is_ok();
        let _ = CloseHandle(handle);
        if !ok {
            return String::new();
        }
        let path = String::from_utf16_lossy(&buf[..size as usize]);
        path.rsplit(['\\', '/'])
            .next()
            .unwrap_or_default()
            .to_lowercase()
    }
}

fn is_cloaked(hwnd: HWND) -> bool {
    let mut cloaked = 0u32;
    unsafe {
        DwmGetWindowAttribute(
            hwnd,
            DWMWA_CLOAKED,
            &mut cloaked as *mut u32 as *mut c_void,
            std::mem::size_of::<u32>() as u32,
        )
        .is_ok()
            && cloaked != 0
    }
}

unsafe extern "system" fn enum_proc(hwnd: HWND, lparam: LPARAM) -> BOOL {
    let list = &mut *(lparam.0 as *mut Vec<HWND>);
    list.push(hwnd);
    TRUE
}

/// Visible, titled, top-level application windows (excluding our own process).
pub fn list_windows() -> Vec<WindowInfo> {
    let mut handles: Vec<HWND> = Vec::new();
    unsafe {
        let _ = EnumWindows(
            Some(enum_proc),
            LPARAM(&mut handles as *mut Vec<HWND> as isize),
        );
    }
    let own_pid = unsafe { GetCurrentProcessId() };
    let mut out = Vec::new();
    for hwnd in handles {
        unsafe {
            if !IsWindowVisible(hwnd).as_bool() {
                continue;
            }
            let ex = GetWindowLongW(hwnd, GWL_EXSTYLE) as u32;
            if ex & WS_EX_TOOLWINDOW.0 != 0 {
                continue;
            }
        }
        if is_cloaked(hwnd) || window_pid(hwnd) == own_pid {
            continue;
        }
        let title = window_title(hwnd);
        if title.trim().is_empty() || title == "Program Manager" {
            continue;
        }
        out.push(WindowInfo {
            hwnd: hwnd_raw(hwnd),
            title,
            exe: window_exe(hwnd),
        });
    }
    out
}

/// Pixel rectangle in screen coordinates.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Rect {
    pub x: i32,
    pub y: i32,
    pub w: i32,
    pub h: i32,
}

impl Rect {
    pub fn to_win(self) -> RECT {
        RECT {
            left: self.x,
            top: self.y,
            right: self.x + self.w,
            bottom: self.y + self.h,
        }
    }
}

/// The game's client area (what we actually want to scale) in screen pixels.
pub fn client_rect_screen(hwnd: HWND) -> Option<Rect> {
    unsafe {
        let mut rc = RECT::default();
        GetClientRect(hwnd, &mut rc).ok()?;
        let mut origin = POINT { x: 0, y: 0 };
        if !ClientToScreen(hwnd, &mut origin).as_bool() {
            return None;
        }
        Some(Rect {
            x: origin.x,
            y: origin.y,
            w: rc.right - rc.left,
            h: rc.bottom - rc.top,
        })
    }
}

/// The visible window bounds (no invisible resize borders). Windows Graphics Capture
/// frames for a window start at this rectangle's top-left corner.
pub fn frame_bounds(hwnd: HWND) -> Option<Rect> {
    unsafe {
        let mut rc = RECT::default();
        DwmGetWindowAttribute(
            hwnd,
            DWMWA_EXTENDED_FRAME_BOUNDS,
            &mut rc as *mut RECT as *mut c_void,
            std::mem::size_of::<RECT>() as u32,
        )
        .ok()?;
        Some(Rect {
            x: rc.left,
            y: rc.top,
            w: rc.right - rc.left,
            h: rc.bottom - rc.top,
        })
    }
}

/// Full rectangle of the monitor the window is (mostly) on.
pub fn monitor_rect(hwnd: HWND) -> Rect {
    unsafe {
        let mon = MonitorFromWindow(hwnd, MONITOR_DEFAULTTONEAREST);
        let mut mi = MONITORINFO {
            cbSize: std::mem::size_of::<MONITORINFO>() as u32,
            ..Default::default()
        };
        if GetMonitorInfoW(mon, &mut mi).as_bool() {
            let r = mi.rcMonitor;
            Rect {
                x: r.left,
                y: r.top,
                w: r.right - r.left,
                h: r.bottom - r.top,
            }
        } else {
            Rect {
                x: 0,
                y: 0,
                w: 1920,
                h: 1080,
            }
        }
    }
}

/// A monitor the overlay can be shown on.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DisplayInfo {
    pub index: i32,
    pub name: String,
    pub width: i32,
    pub height: i32,
    pub primary: bool,
    #[serde(skip)]
    pub rect: Rect,
}

unsafe extern "system" fn monitor_proc(
    mon: windows::Win32::Graphics::Gdi::HMONITOR,
    _hdc: windows::Win32::Graphics::Gdi::HDC,
    _rc: *mut RECT,
    lparam: LPARAM,
) -> BOOL {
    use windows::Win32::Graphics::Gdi::MONITORINFOEXW;
    let list = &mut *(lparam.0 as *mut Vec<DisplayInfo>);
    let mut mi = MONITORINFOEXW::default();
    mi.monitorInfo.cbSize = std::mem::size_of::<MONITORINFOEXW>() as u32;
    if GetMonitorInfoW(mon, &mut mi as *mut MONITORINFOEXW as *mut MONITORINFO).as_bool() {
        let r = mi.monitorInfo.rcMonitor;
        let dev_len = mi
            .szDevice
            .iter()
            .position(|&c| c == 0)
            .unwrap_or(mi.szDevice.len());
        let device = String::from_utf16_lossy(&mi.szDevice[..dev_len]);
        let rect = Rect {
            x: r.left,
            y: r.top,
            w: r.right - r.left,
            h: r.bottom - r.top,
        };
        let index = list.len() as i32;
        list.push(DisplayInfo {
            index,
            name: format!(
                "Display {} ({})",
                index + 1,
                device.trim_start_matches("\\\\.\\")
            ),
            width: rect.w,
            height: rect.h,
            primary: mi.monitorInfo.dwFlags & 1 != 0,
            rect,
        });
    }
    TRUE
}

/// All connected monitors, in Windows enumeration order.
pub fn list_displays() -> Vec<DisplayInfo> {
    let mut list: Vec<DisplayInfo> = Vec::new();
    unsafe {
        let _ = windows::Win32::Graphics::Gdi::EnumDisplayMonitors(
            windows::Win32::Graphics::Gdi::HDC::default(),
            None,
            Some(monitor_proc),
            LPARAM(&mut list as *mut Vec<DisplayInfo> as isize),
        );
    }
    list
}

/// Monitor handle for the display a window is (mostly) on.
pub fn hmonitor(hwnd: HWND) -> windows::Win32::Graphics::Gdi::HMONITOR {
    unsafe { MonitorFromWindow(hwnd, MONITOR_DEFAULTTONEAREST) }
}

/// Monitor handle for a screen rectangle (used for a chosen output display).
pub fn hmonitor_for_rect(r: Rect) -> windows::Win32::Graphics::Gdi::HMONITOR {
    let rc = r.to_win();
    unsafe { windows::Win32::Graphics::Gdi::MonitorFromRect(&rc, MONITOR_DEFAULTTONEAREST) }
}

/// Refresh rate (Hz) of a monitor, or 60 if it can't be read.
pub fn monitor_refresh(mon: windows::Win32::Graphics::Gdi::HMONITOR) -> u32 {
    use windows::Win32::Graphics::Gdi::{
        EnumDisplaySettingsW, DEVMODEW, ENUM_CURRENT_SETTINGS, MONITORINFOEXW,
    };
    unsafe {
        let mut mi = MONITORINFOEXW::default();
        mi.monitorInfo.cbSize = std::mem::size_of::<MONITORINFOEXW>() as u32;
        if !GetMonitorInfoW(mon, &mut mi as *mut MONITORINFOEXW as *mut MONITORINFO).as_bool() {
            return 60;
        }
        let mut dm = DEVMODEW {
            dmSize: std::mem::size_of::<DEVMODEW>() as u16,
            ..Default::default()
        };
        if EnumDisplaySettingsW(
            windows::core::PCWSTR(mi.szDevice.as_ptr()),
            ENUM_CURRENT_SETTINGS,
            &mut dm,
        )
        .as_bool()
            && dm.dmDisplayFrequency > 1
        {
            dm.dmDisplayFrequency
        } else {
            60
        }
    }
}
