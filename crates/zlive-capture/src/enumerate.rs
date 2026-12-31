use std::ffi::c_void;
use std::mem::size_of;

use windows::Win32::Foundation::{CloseHandle, HWND, LPARAM, RECT};
use windows::Win32::Graphics::Dwm::{DWMWA_CLOAKED, DwmGetWindowAttribute};
use windows::Win32::Graphics::Gdi::{
    EnumDisplayMonitors, GetMonitorInfoW, HDC, HMONITOR, MONITORINFOEXW,
};
use windows::Win32::System::Threading::{
    GetCurrentProcessId, OpenProcess, PROCESS_NAME_WIN32, PROCESS_QUERY_LIMITED_INFORMATION,
    QueryFullProcessImageNameW,
};
use windows::Win32::UI::WindowsAndMessaging::{
    EnumWindows, GWL_EXSTYLE, GetForegroundWindow, GetWindowLongW, GetWindowRect,
    GetWindowTextLengthW, GetWindowTextW, GetWindowThreadProcessId, IsIconic, IsWindowVisible,
    MONITORINFOF_PRIMARY, WS_EX_TOOLWINDOW,
};
use windows::core::{BOOL, PWSTR};

#[derive(Debug, Clone)]
pub struct DisplayInfo {
    pub device_name: String,
    pub label: String,
    pub width: u32,
    pub height: u32,
    pub is_primary: bool,
    pub hmonitor: isize,
}

#[derive(Debug, Clone)]
pub struct WindowInfo {
    pub hwnd: u64,
    pub title: String,
    pub exe_name: String,
    pub pid: u32,
    pub width: u32,
    pub height: u32,
    pub minimized: bool,
}

pub fn foreground_window_hwnd() -> u64 {
    // SAFETY: GetForegroundWindow is a thread-safe Win32 query returning the current foreground HWND (or null).
    unsafe { GetForegroundWindow().0 as usize as u64 }
}

impl WindowInfo {
    pub fn display_label(&self) -> String {
        if self.exe_name.is_empty() {
            self.title.clone()
        } else {
            format!("{} [{}]", self.title, self.exe_name)
        }
    }
}

pub fn enumerate_displays() -> Vec<DisplayInfo> {
    let mut displays: Vec<DisplayInfo> = Vec::new();
    // SAFETY: Standard Win32 EnumDisplayMonitors callback writing into our stack-local Vec.
    unsafe {
        let ptr = (&mut displays as *mut Vec<DisplayInfo>).cast::<c_void>();
        let _ = EnumDisplayMonitors(None, None, Some(monitor_enum_proc), LPARAM(ptr as isize));
    }
    // Primary monitor first for ergonomic defaults.
    displays.sort_by_key(|d| !d.is_primary);
    for (idx, d) in displays.iter_mut().enumerate() {
        let primary_tag = if d.is_primary { " · Principal" } else { "" };
        d.label = format!("Monitor {} ({}x{}{})", idx + 1, d.width, d.height, primary_tag);
    }
    displays
}

unsafe extern "system" fn monitor_enum_proc(
    hmonitor: HMONITOR,
    _hdc: HDC,
    _rect: *mut RECT,
    lparam: LPARAM,
) -> BOOL {
    // SAFETY: `lparam` points to the live `Vec<DisplayInfo>` owned by `enumerate_displays`.
    unsafe {
        let list = &mut *(lparam.0 as *mut Vec<DisplayInfo>);
        let mut info = MONITORINFOEXW::default();
        info.monitorInfo.cbSize = size_of::<MONITORINFOEXW>() as u32;
        if GetMonitorInfoW(hmonitor, &mut info.monitorInfo).as_bool() {
            let end = info
                .szDevice
                .iter()
                .position(|&c| c == 0)
                .unwrap_or(info.szDevice.len());
            let device_name = String::from_utf16_lossy(&info.szDevice[..end]);
            let r = info.monitorInfo.rcMonitor;
            let width = (r.right - r.left).max(0) as u32;
            let height = (r.bottom - r.top).max(0) as u32;
            let is_primary = (info.monitorInfo.dwFlags & MONITORINFOF_PRIMARY) != 0;
            list.push(DisplayInfo {
                device_name: device_name.clone(),
                label: device_name,
                width,
                height,
                is_primary,
                hmonitor: hmonitor.0 as isize,
            });
        }
        BOOL(1)
    }
}

pub fn enumerate_windows() -> Vec<WindowInfo> {
    let mut windows: Vec<WindowInfo> = Vec::new();
    // SAFETY: Standard Win32 EnumWindows callback populating our stack-local Vec.
    unsafe {
        let ptr = (&mut windows as *mut Vec<WindowInfo>).cast::<c_void>();
        let _ = EnumWindows(Some(window_enum_proc), LPARAM(ptr as isize));
    }
    windows.sort_by_key(|a| a.title.to_lowercase());
    windows
}

unsafe extern "system" fn window_enum_proc(hwnd: HWND, lparam: LPARAM) -> BOOL {
    // SAFETY: `lparam` points to the live `Vec<WindowInfo>` owned by `enumerate_windows`.
    unsafe {
        if !IsWindowVisible(hwnd).as_bool() {
            return BOOL(1);
        }
        let minimized = IsIconic(hwnd).as_bool();

        let ex_style = GetWindowLongW(hwnd, GWL_EXSTYLE) as u32;
        if (ex_style & WS_EX_TOOLWINDOW.0) != 0 {
            return BOOL(1);
        }

        let mut cloaked: u32 = 0;
        let _ = DwmGetWindowAttribute(
            hwnd,
            DWMWA_CLOAKED,
            (&mut cloaked as *mut u32).cast::<c_void>(),
            size_of::<u32>() as u32,
        );
        if cloaked != 0 {
            return BOOL(1);
        }

        let title_len = GetWindowTextLengthW(hwnd);
        if title_len <= 0 {
            return BOOL(1);
        }
        let mut buf = vec![0u16; (title_len + 1) as usize];
        let copied = GetWindowTextW(hwnd, &mut buf);
        if copied <= 0 {
            return BOOL(1);
        }
        let title = String::from_utf16_lossy(&buf[..copied as usize]).trim().to_string();
        if title.is_empty() || title == "Program Manager" {
            return BOOL(1);
        }

        let mut rect = RECT::default();
        let (width, height) = if minimized {
            (1920, 1080)
        } else {
            if GetWindowRect(hwnd, &mut rect).is_err() {
                return BOOL(1);
            }
            let w = (rect.right - rect.left).max(0) as u32;
            let h = (rect.bottom - rect.top).max(0) as u32;
            if w < 100 || h < 60 {
                return BOOL(1);
            }
            (w, h)
        };

        let mut pid = 0u32;
        let _ = GetWindowThreadProcessId(hwnd, Some(&mut pid));
        if pid == 0 || pid == GetCurrentProcessId() {
            return BOOL(1);
        }

        let exe_name = query_process_basename(pid).unwrap_or_default();
        let list = &mut *(lparam.0 as *mut Vec<WindowInfo>);
        list.push(WindowInfo {
            hwnd: hwnd.0 as usize as u64,
            title,
            exe_name,
            pid,
            width,
            height,
            minimized,
        });
        BOOL(1)
    }
}

fn query_process_basename(pid: u32) -> Option<String> {
    // SAFETY: Opens limited read-only query handle to extract process image name, then closes handle.
    unsafe {
        let handle = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid).ok()?;
        let mut buf = vec![0u16; 512];
        let mut len = buf.len() as u32;
        let ok = QueryFullProcessImageNameW(
            handle,
            PROCESS_NAME_WIN32,
            PWSTR(buf.as_mut_ptr()),
            &mut len,
        )
        .is_ok();
        let _ = CloseHandle(handle);
        if !ok || len == 0 {
            return None;
        }
        let full = String::from_utf16_lossy(&buf[..len as usize]);
        std::path::Path::new(&full)
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn enumerates_at_least_one_display() {
        let displays = enumerate_displays();
        assert!(!displays.is_empty());
        assert!(displays[0].width > 0 && displays[0].height > 0);
    }
}
